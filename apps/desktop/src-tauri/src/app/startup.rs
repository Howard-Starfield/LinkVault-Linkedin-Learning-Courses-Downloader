//! Tauri setup for the database writer, provider executors and shared runtime.
use super::{cooperative_exit::CooperativeExit, updates as app_updates};
use crate::providers::linkedin::{commands, executor};
use crate::{app, cache, coursera, newspaper, providers, storage, workflow, youtube};
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use tauri::Manager;

pub(crate) fn initialize_services(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let db_path = storage::resolve_db_path()?;
    if let Some(data_dir) = db_path.parent() {
        let legacy_app_data = app.path().app_data_dir()?;
        storage::migrate_legacy_app_data(&legacy_app_data, data_dir)?;
    }
    let diagnostics = app::database_diagnostics::DatabaseDiagnostics::default();
    let (connection, _initialization) =
        cache::initialize_database_with_diagnostics(&db_path, &diagnostics)?;
    cache::reconcile_active_jobs_after_restart(&connection, commands::now_unix_timestamp())?;
    newspaper::storage::reconcile_after_restart(&connection, commands::now_unix_timestamp())?;
    coursera::job::reconcile_after_restart(&connection, commands::now_unix_timestamp())?;
    // Self-heal the built-in newspaper catalog on every startup.
    // Fresh databases and intact v0.2.7 installs hit the no-op path
    // (one COUNT(*)); v0.2.7 installs whose users clicked Reset
    // World Journal database get the 13 built-in editions
    // restored here without any user action.
    let reseeded =
        newspaper::storage::ensure_catalog_populated(&connection, commands::now_unix_timestamp())?;
    if reseeded {
        diagnostics.record(app::database_diagnostics::DatabaseDiagnosticInput {
            kind: app::database_diagnostics::DatabaseDiagnosticKind::Initialization,
            operation: "ensure_newspaper_catalog_populated",
            provider: app::database_diagnostics::DatabaseProvider::Newspaper,
            workflow_id: None,
            elapsed: std::time::Duration::ZERO,
            queue_depth: 0,
            outcome: app::database_diagnostics::DatabaseDiagnosticOutcome::Ok,
            error_class: None,
        });
    }
    drop(connection);
    let writer = app::database_writer::DatabaseWriter::start(db_path.clone(), diagnostics.clone())?;
    let workflow_runtime = workflow::WorkflowRuntime::new(writer.clone());
    let coursera_cancellation = Arc::new(AtomicBool::new(false));
    let coursera_data_dir = db_path
        .parent()
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "database path has no parent directory",
            )
        })?;
    workflow_runtime.register_executor(Arc::new(coursera::executor::CourseraDownloadExecutor {
        data_dir: coursera_data_dir,
        cancellation: Arc::clone(&coursera_cancellation),
    }));
    let youtube_live = Arc::new(youtube::live::YouTubeLiveHandle::default());
    youtube_live.bind_app(app.handle().clone());
    workflow_runtime.register_executor(Arc::new(youtube::kernel::YoutubeDownloadExecutor {
        live: Arc::clone(&youtube_live),
        resume: Some(Arc::new(workflow_runtime.clone())),
        notify_resume_changed: {
            let handle = app.handle().clone();
            Some(Arc::new(move || {
                let _ = tauri::Emitter::emit(&handle, youtube::resume::RESUME_EVENT_NAME, ());
            }))
        },
    }));
    let linkedin_cancellation = Arc::new(AtomicBool::new(false));
    let linkedin_paused = Arc::new(AtomicBool::new(false));
    let linkedin_session_token = Arc::new(Mutex::new(None));
    let linkedin_token_path = db_path.with_file_name("linkvault.li_at.dpapi");
    workflow_runtime.register_executor(Arc::new(executor::LinkedInDownloadExecutor {
        path_library: providers::linkedin::path_library::PathLibrary::new(writer.clone()),
        db_path: db_path.clone(),
        token_path: linkedin_token_path,
        cancellation: Arc::clone(&linkedin_cancellation),
        paused: Arc::clone(&linkedin_paused),
        session_token: Arc::clone(&linkedin_session_token),
    }));
    let newspaper_cancellation = Arc::new(AtomicBool::new(false));
    let newspaper_app = app.handle().clone();
    workflow_runtime.register_executor(Arc::new(newspaper::executor::NewspaperDownloadExecutor {
        db_path: db_path.clone(),
        writer: writer.clone(),
        cancellation: Arc::clone(&newspaper_cancellation),
        on_changed: Arc::new(move |job_id| {
            newspaper::supervisor::download_changed(&newspaper_app, job_id);
        }),
    }));
    workflow_runtime.reconcile_coursera_after_restart(commands::now_unix_timestamp())?;
    workflow_runtime.reconcile_youtube_after_restart(commands::now_unix_timestamp())?;
    workflow_runtime.reconcile_linkedin_after_restart(commands::now_unix_timestamp())?;
    workflow_runtime.reconcile_newspaper_after_restart(commands::now_unix_timestamp())?;
    let clipping_layout = newspaper::clipping_assets::ClippingAssetLayout::new(
        storage::resolve_newspaper_clippings_root()?,
    );
    let clipping_service = newspaper::clipping_service::ClippingService::new(
        db_path.clone(),
        writer.clone(),
        clipping_layout,
        diagnostics.clone(),
    );
    let _recovery_summary = newspaper::clipping_startup::recover_and_schedule_reconciliation(
        &clipping_service,
        &diagnostics,
        commands::now_unix_timestamp(),
    );
    app.manage(diagnostics);
    app.manage(writer);
    app.manage(workflow_runtime);
    app.manage(clipping_service);
    app.manage(commands::LinkVaultState::with_shared_flags(
        db_path.clone(),
        linkedin_cancellation,
        linkedin_paused,
        linkedin_session_token,
    ));
    app.manage(coursera::commands::CourseraState::with_cancellation(
        db_path.clone(),
        coursera_cancellation,
    ));
    app.manage(youtube::commands::YouTubeState::new(db_path.clone()));
    app.manage(youtube::commands::YouTubePlanStore::default());
    app.manage(youtube_live);
    app.manage(newspaper::thumbnails::ThumbnailCoordinator::new(
        db_path.clone(),
    ));
    app.manage(newspaper::commands::NewspaperState::with_cancellation(
        db_path,
        newspaper_cancellation,
    ));
    let runtime = app.state::<workflow::WorkflowRuntime>();
    runtime.register_supervisor_hook(Arc::new(newspaper::supervisor::NewspaperSupervisor::new(
        app.handle().clone(),
    )));
    runtime.register_supervisor_hook(Arc::new(youtube::resume::YoutubeResumeSupervisor::new(
        Arc::clone(&*app.state::<Arc<youtube::live::YouTubeLiveHandle>>()),
        Some({
            let handle = app.handle().clone();
            Arc::new(move || {
                let _ = tauri::Emitter::emit(&handle, youtube::resume::RESUME_EVENT_NAME, ());
            })
        }),
    )));
    runtime.start_supervisor()?;
    // Abandoned staging (no resumable run, older than 7 days) is
    // removed off the async executor once reconcile has run.
    let sweep_runtime = (*runtime).clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = youtube::resume::sweep_orphans(&sweep_runtime, &[]);
    });
    newspaper::commands::schedule_page_dimension_backfill(app.handle());
    app.manage(app_updates::PendingUpdate::default());
    app.manage(CooperativeExit::default());
    Ok(())
}
