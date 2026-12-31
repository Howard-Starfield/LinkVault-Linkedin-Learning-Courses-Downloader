//! Desktop-owned provider operations. Responses never include source URLs,
//! credentials, filesystem paths, workflow payloads or raw provider errors.
use super::{json, NewspaperState, Reply, BAD, ERROR, MISSING};
use crate::{
    coursera, newspaper,
    providers::linkedin::commands as linkedin,
    workflow::WorkflowRuntime,
    youtube::{
        commands as yt, live::YouTubeLiveHandle, models::*, resume::ContinueYouTubeRunRequest,
    },
};
use bytes::Bytes;
use hyper::{Method, StatusCode};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime};

const STALE: StatusCode = StatusCode::CONFLICT;
const SETUP: StatusCode = StatusCode::PRECONDITION_FAILED;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum Action {
    Add {
        url: String,
    },
    Change {
        provider: String,
        id: String,
        state: String,
        command: String,
        revision: i64,
    },
}

#[derive(Serialize)]
struct Job {
    provider: String,
    id: String,
    title: String,
    state: String,
    revision: i64,
    progress: Option<f64>,
    commands: Vec<&'static str>,
    #[serde(skip)]
    batch: Option<String>,
}

fn queue<R: Runtime>(app: &AppHandle<R>, db: &Connection) -> rusqlite::Result<Vec<Job>> {
    // Only operational fields leave this projection. New papers can be queued
    // before the supervisor has materialized a workflow (and vice versa).
    let mut stmt = db.prepare("SELECT provider,id,title,state,revision,progress,batch,retryable FROM (
        SELECT w.provider, w.id,
            CASE w.provider WHEN 'linkedin' THEN json_extract(request_json,'$.courseSlug')
                WHEN 'coursera' THEN json_extract(request_json,'$.className')
                WHEN 'youtube' THEN json_extract(request_json,'$.workItems[0].title')
                ELSE json_extract(request_json,'$.editionName') || ' · ' || json_extract(request_json,'$.publicationDate') END AS title,
            CASE WHEN r.state='needs_user' THEN 'interrupted' ELSE w.state END AS state,
            COALESCE(r.generation,w.updated_at) AS revision,NULL AS progress,
            json_extract(request_json,'$.batchId') AS batch,w.created_at AS added,
            w.provider!='youtube' OR COALESCE(json_array_length(request_json,'$.workItems')=1 AND
                json_extract(request_json,'$.start.mode')='video_only',0) AS retryable
        FROM workflow_runs w LEFT JOIN workflow_run_resume r ON w.id=r.run_id
        WHERE w.provider IN ('linkedin','coursera','youtube','newspaper') AND w.workflow_type=w.provider||'_download'
            AND json_valid(w.request_json)
            AND (w.provider!='newspaper' OR NOT EXISTS(SELECT 1 FROM newspaper_jobs j WHERE j.id=w.id))
        UNION ALL
        SELECT 'newspaper',id,edition_code||' · '||publication_date,
            CASE WHEN paused=1 AND status IN ('queued','active','optimizing') THEN 'paused' ELSE status END,
            updated_at, CAST(completed_count AS REAL)/NULLIF(page_count,0),batch_id,created_at,
            paused=0 AND EXISTS(SELECT 1 FROM newspaper_batches b WHERE b.id=batch_id AND b.status NOT IN ('paused','cancelled'))
        FROM newspaper_jobs WHERE dismissed=0
    ) ORDER BY state IN ('completed','succeeded','succeeded_with_warnings','failed','partial','cancelled'),added DESC,id LIMIT 200")?;
    let active = app
        .try_state::<Arc<YouTubeLiveHandle>>()
        .and_then(|live| live.snapshot(None).ok().flatten());
    let li_paused = app
        .try_state::<linkedin::LinkVaultState>()
        .is_some_and(|s| s.is_download_paused());
    let rows = stmt.query_map([], |row| {
        let mut job = Job {
            provider: row.get(0)?,
            id: row.get(1)?,
            title: row
                .get::<_, Option<String>>(2)?
                .unwrap_or_default()
                .chars()
                .take(180)
                .collect(),
            state: row.get(3)?,
            revision: row.get(4)?,
            progress: row.get(5)?,
            batch: row.get(6)?,
            commands: vec![],
        };
        if job.provider == "linkedin" && job.state == "running" && li_paused {
            job.state = "suspended".into()
        }
        if let Some(live) = active.as_ref().filter(|s| {
            s.run_id == job.id
                && job.provider == "youtube"
                && !s.state.is_terminal()
                && job.state != "interrupted"
        }) {
            use crate::managed_process::TransientRunState as S;
            job.revision = live.revision as i64;
            job.progress = live.progress.fraction;
            job.state = match live.state {
                S::Paused => "suspended",
                S::Running => "running",
                S::PauseRequested => "pausing",
                _ => "cancelling",
            }
            .into();
        }
        let paper = job.provider == "newspaper";
        job.commands = match job.state.as_str() {
            "interrupted" => vec!["continue", "cancel"],
            "running" if job.provider == "coursera" => vec!["cancel"],
            "queued" | "running" | "retry_wait" | "active" | "optimizing" => {
                vec!["pause", "cancel"]
            }
            "suspended" | "paused" => vec!["resume", "cancel"],
            "failed" | "partial" | "cancelled" | "unavailable" if row.get::<_, bool>(7)? => {
                vec!["retry"]
            }
            _ => vec![],
        };
        if paper {
            for cmd in &mut job.commands {
                if *cmd == "cancel" {
                    *cmd = "cancelBatch"
                }
            }
        }
        Ok(job)
    })?;
    rows.collect()
}

enum Work {
    Paper(newspaper::models::CreateNewspaperBatchRequest),
    Video(String, String),
    Control(Job, String),
    Done,
}

fn prepare<R: Runtime>(app: &AppHandle<R>, db: &Connection, url: &str) -> Result<Work, StatusCode> {
    let link = url::Url::parse(url.trim()).map_err(|_| BAD)?;
    if link.scheme() != "https"
        || !link.username().is_empty()
        || link.password().is_some()
        || link.port().is_some()
    {
        return Err(BAD);
    }
    let parts = link.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let slug = |s: &str| {
        !s.is_empty()
            && s.len() <= 200
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    };
    match (link.host_str().ok_or(BAD)?, parts.as_slice()) {
        ("www.linkedin.com" | "linkedin.com", ["learning", course, ..])
            if slug(course) && !matches!(*course, "paths" | "topics" | "collections") =>
        {
            linkedin::queue_web_course(
                &app.state::<WorkflowRuntime>(),
                db,
                &format!("https://www.linkedin.com/learning/{course}"),
            )
            .map_err(|_| SETUP)?;
        }
        ("www.coursera.org" | "coursera.org", ["learn", course, ..]) if slug(course) => {
            let prefs =
                coursera::commands::load_coursera_preferences(app.state()).map_err(|_| SETUP)?;
            if !std::path::Path::new(&prefs.output_dir).is_absolute() {
                return Err(SETUP);
            }
            let mut value = serde_json::to_value(prefs).map_err(|_| ERROR)?;
            value["classes"] = serde_json::json!([course]);
            value["overwrite"] = false.into();
            let req = serde_json::from_value(value).map_err(|_| ERROR)?;
            // Queue directly on this blocking worker. No login, downloads or
            // preference changes take place in the request handler.
            coursera::commands::queue_coursera_download_jobs(
                &app.state::<WorkflowRuntime>(),
                db,
                req,
                jiff::Timestamp::now().as_second(),
            )
            .map_err(|_| SETUP)?;
        }
        ("ep.worldjournal.com", [code, date]) => {
            if !newspaper::commands::list_newspaper_catalog(app.state())
                .map_err(|_| ERROR)?
                .iter()
                .any(|e| e.code == *code)
            {
                return Err(BAD);
            }
            let day = date.parse::<jiff::civil::Date>().map_err(|_| BAD)?;
            let request=db.query_row("SELECT destination,delay_seconds,optimize_images,optimization_profile,optimization_quality,keep_original_jpg
                FROM newspaper_batches WHERE destination!='' ORDER BY created_at DESC,id DESC LIMIT 1",[],|r|Ok(newspaper::models::CreateNewspaperBatchRequest{
                    edition_codes:vec![code.to_string()],date_mode:newspaper::models::DateMode::Single,start_date:day.to_string(),
                    end_date:None,destination:r.get(0)?,scheduled_at:None,delay_seconds:r.get(1)?,optimize_images:r.get(2)?,
                    optimization_profile:r.get(3)?,optimization_quality:r.get(4)?,keep_original_jpg:r.get(5)?,
                })).map_err(|_|SETUP)?;
            if !std::path::Path::new(&request.destination).is_absolute() {
                return Err(SETUP);
            }
            return Ok(Work::Paper(request));
        }
        ("www.youtube.com" | "youtube.com" | "m.youtube.com" | "youtu.be", _) => {
            let prefs = yt::get_youtube_preferences(app.state()).map_err(|_| SETUP)?;
            if !std::path::Path::new(&prefs.output_dir).is_absolute() {
                return Err(SETUP);
            }
            return Ok(Work::Video(link.to_string(), prefs.output_dir));
        }
        _ => return Err(BAD),
    }
    Ok(Work::Done)
}

fn change<R: Runtime>(
    app: &AppHandle<R>,
    db: &Connection,
    job: Job,
    command: String,
) -> Result<Work, StatusCode> {
    let runtime = app.state::<WorkflowRuntime>();
    let pause = command == "pause";
    let now = jiff::Timestamp::now().as_second();
    match (job.provider.as_str(), command.as_str()) {
        ("newspaper", _) | ("youtube", "continue" | "cancel") => {
            return Ok(Work::Control(job, command))
        }
        ("youtube", "retry") => {
            let run = runtime.get_run(job.id).map_err(|_| ERROR)?.ok_or(STALE)?;
            let request: serde_json::Value =
                serde_json::from_str(&run.request_json).map_err(|_| BAD)?;
            let video = request["workItems"][0]["videoId"].as_str().ok_or(BAD)?;
            return prepare(app, db, &format!("https://www.youtube.com/watch?v={video}"));
        }
        ("youtube", _) => {
            let live = app.try_state::<Arc<YouTubeLiveHandle>>().ok_or(SETUP)?;
            if pause {
                live.pause(&job.id, job.revision as u64)
            } else {
                live.resume(&job.id, job.revision as u64)
            }
            .map_err(|_| STALE)?;
        }
        ("linkedin", "retry") => {
            return prepare(
                app,
                db,
                &format!("https://www.linkedin.com/learning/{}", job.title),
            );
        }
        ("coursera", "retry") => {
            coursera::commands::retry_failed_coursera_job(app.state(), runtime, job.id)
                .map_err(|_| STALE)?;
        }
        (_, "cancel") => {
            runtime.cancel_run(job.id, now).map_err(|_| STALE)?;
            if matches!(job.state.as_str(), "running" | "suspended") {
                if job.provider == "linkedin" {
                    linkedin::cancel_active_download(app.state()).map_err(|_| STALE)?;
                } else {
                    coursera::commands::cancel_active_coursera_download(app.state())
                        .map_err(|_| STALE)?;
                }
            }
        }
        ("linkedin", _) if matches!(job.state.as_str(), "running" | "suspended") => {
            app.state::<linkedin::LinkVaultState>()
                .set_download_paused(pause);
        }
        _ => runtime
            .set_run_paused(job.id, pause, now)
            .map_err(|_| STALE)?,
    }
    Ok(Work::Done)
}

pub(super) async fn handle<R: Runtime>(app: AppHandle<R>, method: Method, body: Bytes) -> Reply {
    let owner = app.clone();
    if method == Method::GET {
        return tokio::task::spawn_blocking(move||{
            let db=Connection::open_with_flags(owner.state::<NewspaperState>().db_path(),OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_|ERROR)?;
            let editions=newspaper::commands::list_newspaper_catalog(owner.state()).map_err(|_|ERROR)?.into_iter()
                .map(|e|serde_json::json!({"code":e.code,"name":e.name_en})).collect::<Vec<_>>();
            json(serde_json::json!({"jobs":queue(&owner,&db).map_err(|_|ERROR)?,"editions":editions}))
        }).await.map_err(|_|ERROR)?;
    }
    if method != Method::POST {
        return Err(MISSING);
    }
    let action: Action = serde_json::from_slice(&body).map_err(|_| BAD)?;
    let work = tokio::task::spawn_blocking(move || {
        let db = Connection::open_with_flags(
            owner.state::<NewspaperState>().db_path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|_| ERROR)?;
        match action {
            Action::Add { url } => prepare(&owner, &db, &url),
            Action::Change {
                provider,
                id,
                state,
                command,
                revision,
            } => {
                let mut job = queue(&owner, &db)
                    .map_err(|_| ERROR)?
                    .into_iter()
                    .find(|j| {
                        j.id == id
                            && j.provider == provider
                            && j.state == state
                            && (j.revision == revision
                                || (provider == "youtube"
                                    && matches!(state.as_str(), "running" | "suspended")
                                    && revision >= 0
                                    && revision <= j.revision))
                            && j.commands.contains(&command.as_str())
                    })
                    .ok_or(STALE)?;
                // YouTube validates the revision seen by the user, allowing intervening byte counters only.
                job.revision = revision;
                change(&owner, &db, job, command)
            }
        }
    })
    .await
    .map_err(|_| ERROR)??;
    use newspaper::commands as paper;
    match work {
        Work::Paper(request) => {
            paper::create_newspaper_batch(app.clone(), app.state(), app.state(), request)
                .await
                .map_err(|_| STALE)?;
        }
        Work::Video(url, output_dir) => {
            let submission = format!("web-{:016x}", getrandom::u64().map_err(|_| ERROR)?);
            let scan = yt::scan_youtube_source(
                app.clone(),
                ScanYouTubeSourceRequest {
                    client_operation_id: submission.clone(),
                    url,
                    playlist_mode: Some(YouTubePlaylistMode::Video),
                },
            )
            .await
            .map_err(|_| SETUP)?;
            if scan.items.len() != 1 {
                return Err(BAD);
            }
            yt::start_youtube_download(
                app,
                StartYouTubeDownloadRequest {
                    client_submission_id: submission,
                    scan_plan_id: scan.scan_plan_id,
                    selected_occurrence_ids: scan
                        .items
                        .into_iter()
                        .map(|v| v.occurrence_id)
                        .collect(),
                    output_dir,
                    mode: YouTubeDownloadMode::VideoOnly,
                    max_height: None,
                    preferred_language: None,
                    fallback_languages: vec![],
                    allow_automatic_captions: false,
                    continue_without_transcript: true,
                },
            )
            .await
            .map_err(|_| STALE)?;
        }
        Work::Control(job, cmd) => match (job.provider.as_str(), cmd.as_str()) {
            ("newspaper", "retry") => {
                paper::retry_newspaper_job(app, job.id)
                    .await
                    .map_err(|_| STALE)?;
            }
            ("newspaper", "cancelBatch") => {
                paper::cancel_newspaper_batch(app, job.batch.ok_or(STALE)?)
                    .await
                    .map_err(|_| STALE)?
            }
            ("newspaper", _) => paper::set_newspaper_job_pause(app, job.id, cmd == "pause")
                .await
                .map_err(|_| STALE)?,
            ("youtube", "continue") => {
                let result = yt::continue_youtube_run(
                    app,
                    ContinueYouTubeRunRequest {
                        run_id: job.id,
                        generation: job.revision,
                    },
                )
                .await
                .map_err(|_| STALE)?;
                if !result.started {
                    return Err(STALE);
                }
            }
            ("youtube", "cancel") => {
                yt::cancel_youtube_download(app, CancelYouTubeRunRequest { run_id: job.id })
                    .await
                    .map_err(|_| STALE)?;
            }
            _ => return Err(BAD),
        },
        Work::Done => {}
    }
    json(true)
}
