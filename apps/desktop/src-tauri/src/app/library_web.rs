//! Shared reader endpoints. Desktop loopback sessions and HTTPS devices never
//! accept each other's credentials.
mod downloads;
mod identity;
pub(crate) mod network;
pub(super) mod playback;
use std::{convert::Infallible, io::Read, sync::Arc, time::Duration};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::Incoming, header, server::conn::http1, service::service_fn, Method, Request, Response,
    StatusCode,
};
use hyper_util::rt::TokioIo;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_opener::OpenerExt;
use tokio::{
    net::TcpListener,
    sync::Mutex,
    task::{JoinHandle, JoinSet},
};

use super::{database_writer::DatabaseWriter, library};
use crate::newspaper::{
    clipping_models::{CreateNewspaperClippingFailure, CreateNewspaperClippingRequest},
    clipping_service::ClippingService,
    commands::NewspaperState,
    media_protocol, reader_service,
    thumbnails::ThumbnailCoordinator,
};

#[derive(Default)]
pub(crate) struct Browser {
    local: Mutex<Option<Session>>,
    network: std::sync::Mutex<network::Network>,
}

enum Access {
    Local(String),
    Network(network::Transport),
}

struct Session {
    url: String,
    task: JoinHandle<()>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Action {
    Status,
    Open,
    Stop,
}

#[tauri::command]
pub(crate) async fn library_browser(
    app: AppHandle,
    browser: tauri::State<'_, Browser>,
    action: Action,
    bookmark: Option<String>,
) -> Result<bool, String> {
    let mut current = browser.local.lock().await;
    if current.as_ref().is_some_and(|s| s.task.is_finished()) {
        *current = None;
    }
    match action {
        Action::Status => (),
        Action::Stop => {
            if let Some(session) = current.take() {
                session.task.abort();
                let _ = session.task.await;
            }
        }
        Action::Open => {
            // Only an opaque bookmark ID may accompany the session fragment.
            if bookmark.as_deref().is_some_and(|key| {
                !key.strip_prefix("library.moment.").is_some_and(|hash| {
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
            }) {
                return Err("Invalid bookmark.".into());
            }
            let fresh = current.is_none();
            if fresh {
                *current = Some(start(app.clone()).await?);
            }
            if let Some(session) = current.as_ref() {
                let mut url = session.url.clone();
                if let Some(key) = bookmark {
                    url.push_str("&bookmark=");
                    url.push_str(&key);
                }
                let opened = tokio::task::spawn_blocking(move || {
                    app.opener().open_url(url, None::<String>).is_ok()
                })
                .await
                .unwrap_or(false);
                if !opened {
                    if fresh {
                        session.task.abort();
                        *current = None;
                    }
                    return Err("Could not open the default browser.".into());
                }
            }
        }
    }
    Ok(current.is_some())
}

async fn start<R: Runtime>(app: AppHandle<R>) -> Result<Session, String> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "Could not open a local port.")?;
    let host = listener
        .local_addr()
        .map_err(|_| "Local port unavailable.")?
        .to_string();
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(|_| "Could not create a browser session.")?;
    let token = URL_SAFE_NO_PAD.encode(secret);
    let url = format!("http://{host}/#session={token}");
    let task = serve(
        app,
        listener,
        host,
        Access::Local(format!("Bearer {token}")),
    );
    Ok(Session { url, task })
}

fn serve<R: Runtime>(
    app: AppHandle<R>,
    listener: TcpListener,
    host: String,
    access: Access,
) -> JoinHandle<()> {
    let server = Arc::new((host, access));
    tokio::spawn(async move {
        // Aborting the listener also drops its bounded connection tasks.
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                _ = clients.join_next(), if !clients.is_empty() => (),
                accepted = listener.accept(), if clients.len() < 12 => {
                    let Ok((socket, peer)) = accepted else { break };
                    let app=app.clone();
                    let server=Arc::clone(&server);
                    clients.spawn(async move {
                        let setup_app=app.clone();
                        let request_server=Arc::clone(&server);
                        let service=service_fn(move |request| {
                            let app=app.clone();
                            let server=Arc::clone(&request_server);
                            async move {
                                let response=route(app,request,&server.0,&server.1).await.unwrap_or_else(|code|{
                                    let mut empty=Response::new(Full::default());
                                    *empty.status_mut()=code;
                                    empty
                                });
                                Ok::<_,Infallible>(response)
                            }
                        });
                        let connection=async {
                            let mut http=http1::Builder::new();
                            http.keep_alive(false);
                            match &server.1 {
                                Access::Local(_) => {let _=http.serve_connection(TokioIo::new(socket),service).await;}
                                Access::Network(net) if net.accepts(peer) => {
                                    // A browser without our CA can fetch only the public setup
                                    // attachment. Never send a plaintext request to route().
                                    let mut first=[0];
                                    if matches!(socket.peek(&mut first).await, Ok(1)) && first[0]==b'G' {
                                        let setup=service_fn(|req| std::future::ready(
                                            network::setup_download(&setup_app,net.epoch,&server.0,req)
                                        ));
                                        let _=http.serve_connection(TokioIo::new(socket),setup).await;
                                    } else if let Ok(tls)=net.tls.accept(socket).await {
                                        let _=http.serve_connection(TokioIo::new(tls),service).await;
                                    }
                                }
                                _=>{}
                            }
                        };
                        let _=tokio::time::timeout(Duration::from_secs(30),connection).await;
                    });
                }
            }
        }
    })
}

type Reply = Result<Response<Full<Bytes>>, StatusCode>;
const MISSING: StatusCode = StatusCode::NOT_FOUND;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const ERROR: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;

fn reply(mime: &str, bytes: Vec<u8>) -> Reply {
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header("Cross-Origin-Resource-Policy", "same-origin")
        .header("Content-Security-Policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'")
        .body(Full::new(bytes.into())).map_err(|_| ERROR)
}

fn json(value: impl Serialize) -> Reply {
    reply(
        "application/json",
        serde_json::to_vec(&value).map_err(|_| ERROR)?,
    )
}

fn asset(path: &str) -> Option<&str> {
    if path == "/" {
        return Some("index.html");
    }
    if path == "/offline-worker.js" {
        return Some("offline-worker.js");
    }
    let name = path.strip_prefix("/assets/")?;
    if matches!(name, "eng.traineddata.gz" | "chi_tra.traineddata.gz" | "chi_sim.traineddata.gz"
        | "tesseract-core-simd-lstm.wasm") {
        return path.strip_prefix('/');
    }
    let pdf_worker = name.starts_with("pdf.worker.min-") && name.ends_with(".mjs");
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || name.contains("..")
        || !pdf_worker && !matches!(
            name.rsplit_once('.')?.1,
            "js" | "css" | "woff2" | "png" | "svg"
        )
    {
        return None;
    }
    path.strip_prefix('/')
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Layout {
    sections: Vec<library::Section>,
    newspaper_days: Option<u8>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Progress {
    page_id: String,
}

async fn route<R: Runtime>(
    app: AppHandle<R>,
    request: Request<Incoming>,
    host: &str,
    access: &Access,
) -> Reply {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let scheme = match access {
        Access::Local(_) => "http",
        Access::Network(_) => "https",
    };
    let origin = format!("{scheme}://{host}");
    if headers.get(header::HOST).is_none_or(|h| h != host)
        || headers
            .get(header::ORIGIN)
            .is_some_and(|h| h != origin.as_str())
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = parts.uri.path();
    if parts.method == Method::GET {
        if let Some(key) = asset(path) {
            let key = key.to_owned();
            return tokio::task::spawn_blocking(move || {
                let worker = key == "assets/ocr-worker.js";
                let file = app.asset_resolver().get(key).ok_or(MISSING)?;
                let mut response = reply(&file.mime_type, file.bytes)?;
                // Only the dedicated same-origin recognition worker needs WASM.
                if worker {
                    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY,
                        header::HeaderValue::from_static("default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'"));
                }
                Ok(response)
            })
            .await
            .map_err(|_| ERROR)?;
        }
    }
    let api = path.strip_prefix("/api/library/").ok_or(MISSING)?;
    let pairing = parts.method == Method::POST && api == "pair";
    let managing = api == "downloads" && parts.method == Method::POST;
    let clipping =
        parts.method == Method::POST && api.starts_with("editions/") && api.ends_with("/clippings");
    let searching = parts.method == Method::POST && matches!(api, "search" | "ocr");
    let data = if parts.method == Method::PUT || pairing || managing || clipping || searching {
        if headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|h| h != "application/json")
            || headers
                .get(header::ORIGIN)
                .is_none_or(|h| h != origin.as_str())
        {
            return Err(StatusCode::FORBIDDEN);
        }
        let limit = if clipping || matches!(api, "collections" | "ocr" | "notebook")
            || api.starts_with("editions/") && api.ends_with("/sync")
            || api.starts_with("books/") && (api.ends_with("/places") || api.ends_with("/annotations"))
        {
            128 * 1024
        } else {
            4096
        };
        Limited::new(body, limit)
            .collect()
            .await
            .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?
            .to_bytes()
    } else {
        Bytes::new()
    };
    let (permissions, offline) = match access {
        Access::Local(auth) => {
            if !(parts.method == Method::GET && playback::ticket_valid(auth, &parts.uri))
                && headers
                    .get(header::AUTHORIZATION)
                    .is_none_or(|h| h != auth.as_str())
            {
                return Err(StatusCode::UNAUTHORIZED);
            }
            (None, None)
        }
        Access::Network(net) => {
            match network::authorize(
                app.clone(),
                net.epoch,
                parts.headers.clone(),
                pairing.then(|| data.clone()),
            )
            .await?
            {
                network::Grant::Paired(response) => return Ok(response),
                network::Grant::Access(p, offline) => (Some(p), offline),
            }
        }
    };
    if let Some(p) = permissions {
        if (api.starts_with("editions/")
            && (!p.newspapers
                || ((parts.method == Method::PUT || api.ends_with("/sync")) && !p.progress)))
            || (clipping && !p.create_clippings)
            || (api == "collections" && (!p.collections || (parts.method == Method::PUT && !p.manage_collections)))
            || (api == "sections" && !p.layout)
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    if api == "downloads" {
        if permissions.is_some_and(|p| !p.downloads) {
            return Err(StatusCode::FORBIDDEN);
        }
        return downloads::handle(app, parts.method, data).await;
    }
    let db_path = app.state::<NewspaperState>().db_path().to_owned();
    let writer = app.state::<DatabaseWriter>().inner().clone();
    let pieces = api.split('/').collect::<Vec<_>>();
    if matches!(pieces.first(), Some(&"play" | &"stream")) {
        let local = if let Access::Local(token) = access {
            Some(token.clone())
        } else {
            None
        };
        return tokio::task::spawn_blocking(move || {
            playback::handle(
                &db_path,
                &writer,
                hyper::Request::from_parts(parts, data),
                permissions,
                local.as_deref(),
            )
        })
        .await
        .map_err(|_| ERROR)?;
    }
    if let ["books",id,tail @ ..]=pieces.as_slice(){
        use library::discovery::books;
        if tail==["annotations"] {
            if permissions.is_some_and(|p| !library::annotations::allowed(id,p)) {
                return Err(StatusCode::FORBIDDEN);
            }
            let edit=match parts.method {
                Method::GET => None,
                Method::PUT => Some(serde_json::from_slice(&data).map_err(|_|BAD)?),
                _ => return Err(MISSING),
            };
            let id=id.to_string();
            let access=permissions.unwrap_or_else(network::Permissions::all);
            return tokio::task::spawn_blocking(move|| {
                json(library::annotations::run(&db_path,&writer,id,Some(access),edit).map_err(|_|BAD)?)
            }).await.map_err(|_|ERROR)?;
        }
        if permissions.is_some_and(|p|!p.files || !p.books || !tail.is_empty() && !p.progress){
            return Err(StatusCode::FORBIDDEN);
        }
        let id=id.to_string();
        if tail.is_empty() && parts.method==Method::GET{
            return reply("application/octet-stream",books::load(db_path,id,true).await.ok_or(MISSING)?);
        }
        if tail!=["places"]{return Err(MISSING);}
        let edit=match parts.method{
            Method::GET=>None,
            Method::PUT=>Some(serde_json::from_slice(&data).map_err(|_|BAD)?),
            _=>return Err(MISSING),
        };
        return tokio::task::spawn_blocking(move||{
            json(books::places(&db_path,&writer,id,true,edit).map_err(|_|BAD)?)
        }).await.map_err(|_|ERROR)?;
    }
    let catalog_access=Some(permissions.unwrap_or_else(network::Permissions::all));
    match (parts.method, pieces.as_slice()) {
        (method @ (Method::GET | Method::PUT), ["notebook"]) => {
            let edit: Option<library::notebook::Change> = if method == Method::PUT {
                let edit: library::notebook::Change = serde_json::from_slice(&data).map_err(|_| BAD)?;
                if permissions.is_some_and(|p| !edit.allowed(p)) { return Err(StatusCode::FORBIDDEN); }
                Some(edit)
            } else { None };
            json(library::notebook::run(db_path, writer, catalog_access, edit).await.map_err(|_| BAD)?)
        }
        (Method::POST, ["ocr"]) => {
            let request: library::ocr::Request = serde_json::from_slice(&data).map_err(|_| BAD)?;
            if permissions.is_some_and(|p| !request.allowed(p)) {
                return Err(StatusCode::FORBIDDEN);
            }
            json(library::ocr::run(db_path,writer,request,true).await.map_err(|_| BAD)?)
        }
        (Method::GET, ["files"]) => {
            if permissions.is_some_and(|p|!p.files){return Err(StatusCode::FORBIDDEN);}
            tokio::task::spawn_blocking(move||{
                let db=rusqlite::Connection::open_with_flags(db_path,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_|ERROR)?;
                library::discovery::shared(&db,permissions.is_none_or(|p|p.progress)).map_err(|_|ERROR).and_then(json)
            }).await.map_err(|_|ERROR)?
        }
        (Method::GET, ["files",id]) => {
            if permissions.is_some_and(|p|!p.files || !p.search_content){return Err(StatusCode::FORBIDDEN);}
            let id=id.to_string();
            tokio::task::spawn_blocking(move||{
                let db=rusqlite::Connection::open_with_flags(db_path,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_|ERROR)?;
                if let Some(image)=library::discovery::image(&db,&id){return json(serde_json::json!({"image":image}));}
                let text=library::discovery::text(&db,&id,true).filter(|s|!s.is_empty()).ok_or(MISSING)?;
                json(text)
            }).await.map_err(|_|ERROR)?
        }
        (Method::POST, ["search"]) => {
            let request = serde_json::from_slice(&data).map_err(|_| BAD)?;
            match library::search::run(db_path, request, catalog_access).await {
                Ok(page) => json(page),
                Err(library::search::SearchError::Query) => Err(BAD),
                Err(library::search::SearchError::Busy) => Err(StatusCode::TOO_MANY_REQUESTS),
                Err(_) => Err(ERROR),
            }
        }
        (method @ (Method::GET | Method::PUT), ["collections"]) => tokio::task::spawn_blocking(move || {
            if method == Method::PUT {
                let change = serde_json::from_slice(&data).map_err(|_| BAD)?;
                if let Err(message) = library::collections::save(&writer, change, catalog_access) {
                    let mut result = json(serde_json::json!({"error":message}))?;
                    *result.status_mut() = StatusCode::CONFLICT;
                    return Ok(result);
                }
            }
            json(library::collections::load(&db_path, catalog_access).map_err(|_| ERROR)?)
        }).await.map_err(|_| ERROR)?,
        (Method::GET, ["home"]) => tokio::task::spawn_blocking(move || {
            let mut home = library::read_home(&db_path,true).map_err(|_| ERROR)?;
            if let Some(p) = permissions {
                home.restrict(p);
            }
            let mut result = serde_json::to_value(home).map_err(|_| ERROR)?;
            if let Some(grant) = offline {
                result["offline"] = serde_json::to_value(grant).map_err(|_| ERROR)?;
            }
            json(result)
        })
        .await
        .map_err(|_| ERROR)?,
        (Method::PUT, ["sections"]) => {
            let layout: Layout = serde_json::from_slice(&data).map_err(|_| BAD)?;
            library::save_sections(writer, layout.sections, layout.newspaper_days)
                .await
                .map_err(|_| BAD)?;
            Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Full::default())
                .map_err(|_| ERROR)
        }
        (Method::GET, ["editions", job, "cover"]) if media_protocol::valid_id(job) => {
            let bytes = app
                .state::<ThumbnailCoordinator>()
                .cover_bytes((*job).to_owned(), true)
                .await
                .map_err(|_| MISSING)?;
            reply("image/webp", bytes)
        }
        (method, ["editions", job, rest @ ..]) if media_protocol::valid_id(job) => {
            let id = (*job).to_owned();
            let requested_at = jiff::Timestamp::now().as_second();
            let action = match (method, rest) {
                (Method::GET, ["pages"]) => Edition::Pages,
                (Method::GET, ["pages", page]) if media_protocol::valid_id(page) => {
                    let version = parts
                        .uri
                        .query()
                        .and_then(|q| q.strip_prefix("v="))
                        .ok_or(BAD)?;
                    Edition::Image((*page).to_owned(), version.to_owned())
                }
                (Method::POST, ["clippings"]) => {
                    Edition::Clip(serde_json::from_slice(&data).map_err(|_| BAD)?)
                }
                (Method::GET, ["sync"]) => Edition::State,
                (Method::PUT, ["sync"]) => {
                    Edition::Update(serde_json::from_slice(&data).map_err(|_| BAD)?)
                }
                (Method::PUT, ["progress"]) => {
                    Edition::Save(serde_json::from_slice(&data).map_err(|_| BAD)?)
                }
                _ => return Err(MISSING),
            };
            tokio::task::spawn_blocking(move || {
                let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .map_err(|_| ERROR)?;
                reader_service::require_visible(&db, &id).map_err(|_| MISSING)?;
                match action {
                    Edition::Clip(request) => {
                        db.query_row("SELECT 1 FROM newspaper_pages WHERE job_id=?1 AND id=?2 AND status='completed'",
                            rusqlite::params![id, request.page_id], |_| Ok(())).map_err(|_| MISSING)?;
                        drop(db);
                        let operation = request.operation_id.clone();
                        match app.state::<ClippingService>().create_newspaper_clipping(request, requested_at) {
                            Ok(saved) => {
                                let _ = app.emit("newspaper://clipping-invalidated",
                                    serde_json::json!({"clippingId":saved.clipping_id, "revision":saved.revision}));
                                // Create access never grants a read of existing clipping metadata.
                                json(serde_json::json!({"saved":true}))
                            }
                            Err(error) => {
                                let mut failure = json(CreateNewspaperClippingFailure::from_code(operation, error.code))?;
                                *failure.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
                                Ok(failure)
                            }
                        }
                    }
                    Edition::State => {
                        json(reader_service::reading_state(&db, &id).map_err(|_| ERROR)?)
                    }
                    Edition::Update(change) => json(
                        reader_service::update_reading(
                            &writer,
                            id,
                            change,
                            offline.map(|d| d.name).unwrap_or_else(|| "Browser".into()),
                        )
                        .map_err(|_| BAD)?,
                    ),
                    Edition::Pages => pages(&db, &id, permissions.is_none_or(|p| p.search_content)),
                    Edition::Image(page, version) => page_image(&db, &id, &page, &version),
                    Edition::Save(progress) => json(
                        reader_service::save_progress(
                            &writer,
                            &id,
                            &progress.page_id,
                            requested_at,
                        )
                        .map_err(|_| BAD)?,
                    ),
                }
            })
            .await
            .map_err(|_| ERROR)?
        }
        _ => Err(MISSING),
    }
}

enum Edition {
    Clip(CreateNewspaperClippingRequest),
    State,
    Update(reader_service::Change),
    Pages,
    Image(String, String),
    Save(Progress),
}

// Never serialize the native manifest. It includes paths, source URLs and errors.
fn pages(db: &Connection, job: &str, include_sections: bool) -> Reply {
    let pages = reader_service::manifest_on(db, job).map_err(|_| MISSING)?;
    json(pages.into_iter().map(|p| serde_json::json!({
        "id": p.id, "pageNumber": p.page_number, "status": p.status,
        "sectionName": if include_sections { p.section_name } else { None },
        "mediaVersion": p.media_version, "pixelWidth": p.pixel_width, "pixelHeight": p.pixel_height
    })).collect::<Vec<_>>())
}

fn page_image(db: &Connection, job: &str, page: &str, version: &str) -> Reply {
    const MAX_PAGE: u64 = 32 * 1024 * 1024;
    let (path, mime) = media_protocol::browser_page(db, job, page, version).ok_or(MISSING)?;
    let file = std::fs::File::open(path).map_err(|_| MISSING)?;
    let mut bytes = Vec::new();
    file.take(MAX_PAGE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| MISSING)?;
    if bytes.len() as u64 > MAX_PAGE || bytes.is_empty() {
        return Err(MISSING);
    }
    reply(&mime, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        database_diagnostics::DatabaseProvider, database_writer::DatabaseWriteContext,
    };

    pub(super) fn fixture() -> (
        tempfile::TempDir,
        tauri::App<tauri::test::MockRuntime>,
        Vec<u8>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        drop(crate::cache::initialize_database(&path).unwrap());
        let writer = DatabaseWriter::start(path.clone(), Default::default()).unwrap();
        let root = dir.path().to_path_buf();
        let image = root.join("page.png");
        image::RgbImage::from_pixel(480, 750, image::Rgb([245, 242, 229]))
            .save(&image)
            .unwrap();
        let original = std::fs::read(&image).unwrap();
        let context = DatabaseWriteContext {
            operation: "fixture",
            provider: DatabaseProvider::App,
            workflow_id: None,
        };
        writer.execute(context, move |db| {
            db.execute("INSERT OR IGNORE INTO newspaper_editions
                (code,publication_date,name_zh,name_en,kind,schedule,source_url,active,discovered,updated_at)
                VALUES ('NY','','','New York','daily','daily','test://fixture',1,0,1)", [])?;
            db.execute("INSERT INTO newspaper_batches
                (id,status,destination,delay_minutes,optimize_images,optimization_profile,keep_original_jpg,created_at,updated_at)
                VALUES ('batch','completed',?1,0,0,'webp_high',1,1,1)",[root.to_str()])?;
            for (id, date, hidden) in [
                ("issue", "2026-07-25", 0), ("other", "2026-07-24", 0), ("hidden", "2026-07-23", 1),
            ] {
                db.execute("INSERT INTO newspaper_jobs
                    (id,batch_id,edition_code,publication_date,status,output_dir,page_count,completed_count,dismissed,created_at,updated_at)
                    VALUES (?1,'batch','NY',?2,'completed',?3,2,2,?4,1,1)",rusqlite::params![id,date,root.to_str(),hidden])?;
                for number in ["A01", "A02"] {
                    db.execute("INSERT INTO newspaper_pages(id,job_id,page_number,source_url,original_path,status,created_at,updated_at,section_name)
                        VALUES (?1,?2,?3,'private-url',?4,'completed',1,1,'City desk')",rusqlite::params![format!("{id}-{number}"),id,number,image.to_str()])?;
                }
            }
            Ok(())
        }).unwrap();
        let app = tauri::test::mock_builder()
            .build(tauri::generate_context!())
            .unwrap();
        app.manage(NewspaperState::new(path.clone()));
        app.manage(ClippingService::new(
            path.clone(),
            writer.clone(),
            crate::newspaper::clipping_assets::ClippingAssetLayout::new(dir.path().join("clips")),
            Default::default(),
        ));
        app.manage(ThumbnailCoordinator::new(path.clone(), writer.clone()));
        app.manage(crate::workflow::WorkflowRuntime::new(writer.clone()));
        app.manage(crate::providers::linkedin::commands::LinkVaultState::new(
            path.clone(),
        ));
        app.manage(crate::coursera::commands::CourseraState::new(path.clone()));
        app.manage(crate::youtube::commands::YouTubeState::new(path.clone()));
        app.manage(writer.clone());
        app.manage(Browser::default());
        (dir, app, original)
    }

    #[test]
    fn offline_reader_keeps_pc_resume_merges_coverage_and_resolves_once() {
        use serde_json::json;
        let (_dir, app, _) = fixture();
        let writer = app.state::<DatabaseWriter>();
        writer.execute(DatabaseWriteContext {
            operation: "fixture", provider: DatabaseProvider::App, workflow_id: None,
        }, |db| {
            for i in 3..=30 {
                db.execute("INSERT INTO newspaper_pages(id,job_id,page_number,source_url,status,created_at,updated_at)
                    VALUES (?1,'issue',?2,'private','completed',1,1)",rusqlite::params![format!("issue-A{i:02}"),format!("A{i:02}")])?;
            }
            Ok(())
        }).unwrap();
        let update = |value| {
            reader_service::update_reading(
                &writer,
                "issue".into(),
                serde_json::from_value(value).unwrap(),
                "Phone".into(),
            )
        };
        let first = reader_service::save_progress(&writer, "issue", "issue-A01", 1).unwrap();
        reader_service::save_progress(&writer, "issue", "issue-A25", 2).unwrap();
        let pending = json!({"action":"merge","eventId":"trip","base":first,
            "visited":["issue-A30","issue-A08"],"bookmark":"issue-A02"});
        let state = update(pending.clone()).unwrap();
        assert_eq!(state["progress"]["lastPageIndex"], 24);
        assert_eq!(state["progress"]["furthestPageIndex"], 29);
        assert_eq!(state["progress"]["readPageCount"], 4);
        assert_eq!(state["bookmark"], "issue-A02");
        assert_eq!(state["offer"]["pageId"], "issue-A08");
        assert_eq!(state["offer"]["device"], "Phone");
        let choose = json!({"action":"resolve","eventId":"trip","accept":true});
        let accepted = update(choose.clone()).unwrap();
        assert_eq!(accepted["progress"]["lastPageIndex"], 7);
        assert_eq!(accepted["progress"]["furthestPageIndex"], 29);
        assert!(accepted["offer"].is_null());
        assert_eq!(update(pending).unwrap(), accepted);
        assert!(update(
            json!({"action":"merge","eventId":"bad","visited":["issue-A04","other-A01"]})
        )
        .is_err());
        assert_eq!(update(choose).unwrap(), accepted);
        let earlier = update(
            json!({"action":"merge","eventId":"next","base":accepted["progress"],
            "visited":["issue-A03","issue-A02"]}),
        )
        .unwrap();
        assert_eq!(earlier["progress"]["lastPageIndex"], 1);
        assert_eq!(earlier["progress"]["readPageCount"], 6);
        assert!(earlier["offer"].is_null());
        update(json!({"action":"merge","eventId":"again","visited":["issue-A05"]})).unwrap();
        let kept = update(json!({"action":"resolve","eventId":"again","accept":false})).unwrap();
        assert_eq!(kept["progress"]["lastPageIndex"], 1);
        assert!(kept["offer"].is_null());
    }

    pub(super) fn media_fixture(
        writer: &DatabaseWriter,
        root: &std::path::Path,
    ) -> tempfile::TempDir {
        let dir = root.join("design/01_Introduction/01_Color");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("en.vtt"), b"WEBVTT\n\n00:00.000 --> 00:01.000\nOcean typography\n").unwrap();
        let guide=root.join("Study.md");
        let content="Kerning and spacing";
        std::fs::write(&guide,content).unwrap();
        let file = dir.join("720p.mp4");
        if let Some(clip) = std::env::var_os("LIBRARY_TEST_CLIP") {
            std::fs::copy(clip, &file).unwrap();
        } else {
            std::fs::write(&file, b"12345678").unwrap();
        }
        let root = root.to_owned();
        writer.execute(DatabaseWriteContext{
            operation:"fixture",provider:DatabaseProvider::App,workflow_id:None,
        },move|db|{
            let path=root.to_str().unwrap();
            db.execute("INSERT INTO coursera_jobs(id,class_name,status,options_json,output_dir,created_at,updated_at)
                VALUES('co','design','completed','{}',?1,1,1)",[path])?;
            db.execute("INSERT INTO jobs(id,course_slug,source_url,status,selected_quality,download_videos,download_exercises,
                download_subtitles,download_quizzes,quiz_hints_json,output_dir,paused,created_at,updated_at)
                VALUES('li','typography','private-url','completed','720',1,0,0,0,'[]',?1,0,1,1)",[path])?;
            db.execute("INSERT INTO artifacts(id,job_id,artifact_type,path,status,size_bytes,created_at,updated_at)
                VALUES('welcome','li','video',?1,'completed',8,1,1)",[file.to_str().unwrap()])?;
            db.execute("INSERT INTO artifacts(id,job_id,artifact_type,path,status,size_bytes,created_at,updated_at)
                VALUES('guide','li','study_guide',?1,'completed',?2,1,1)",rusqlite::params![guide.to_str().unwrap(),content.len()])?;
            db.execute("INSERT INTO course_cache(course_slug,source_url,title,payload_json,fetched_at)
                VALUES('typography','private-url','Typography',?1,1)",[serde_json::json!({"chapters":[{"title":"Type","videos":[{"title":"Welcome","slug":"start"}]}]}).to_string()])?;
            let prefs=serde_json::json!({"outputDir":path,"selectedQuality":"720","delaySeconds":10,"browserSource":"saved","downloadVideos":true,
                "downloadExercises":false,"downloadSubtitles":false,"downloadQuizzes":false});
            crate::cache::upsert_setting_json(db,"download.preferences",&prefs.to_string(),1).unwrap();
            db.execute("UPDATE newspaper_batches SET destination=?1 WHERE id='batch'",[path])?;
            let prefs=crate::coursera::config::SavedCourseraPreferences{output_dir:path.into(),..Default::default()};
            db.execute("INSERT INTO coursera_settings(key,value_json) VALUES ('coursera.preferences',?1)",[serde_json::to_string(&prefs).unwrap()])?;
            Ok(crate::youtube::web_test_video(db))
        }).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loopback_reader_shares_only_authorized_library_data() {
        let (_dir, app, original) = fixture();
        let path = app.state::<NewspaperState>().db_path().to_owned();
        let writer = app.state::<DatabaseWriter>();
        let session = start(app.handle().clone()).await.unwrap();
        let (host, token) = session.url.split_once("/#session=").unwrap();
        assert!(host.starts_with("http://127.0.0.1:"));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let api = format!("{host}/api/library");
        let get = |key: &str| client.get(format!("{api}/{key}")).bearer_auth(token);
        let put = |key: &str| {
            client
                .put(format!("{api}/{key}"))
                .bearer_auth(token)
                .header("Origin", host)
        };
        async fn status(request: reqwest::RequestBuilder) -> u16 {
            request.send().await.unwrap().status().as_u16()
        }
        assert_eq!(status(client.get(format!("{api}/home"))).await, 401);
        assert_eq!(status(get("home").header("Host", "example.com")).await, 403);
        assert_eq!(
            status(get("home").header("Origin", "https://example.com")).await,
            403
        );
        assert_eq!(status(put("sections").body("invalid")).await, 403);
        assert_eq!(
            status(
                put("sections")
                    .header("Content-Type", "application/json")
                    .body("x".repeat(4097))
            )
            .await,
            413
        );
        assert_eq!(asset("/assets/../private.txt"), None);
        assert_eq!(asset("/assets/%2e%2e%2fsecret.js"), None);
        assert_eq!(asset("/assets/private.wasm"), None);
        assert_eq!(asset("/assets/private.mjs"), None);
        assert_eq!(asset("/assets/pdf.worker.min-../secrets.mjs"), None);
        assert_eq!(asset("/assets/pdf.worker.min-sample.mjs"), Some("assets/pdf.worker.min-sample.mjs"));
        for key in [
            "editions/hidden/cover",
            "editions/hidden/pages",
            "editions/other/pages/issue-A01?v=1",
            "editions/issue/pages/issue-A01?v=2",
            "settings",
            "downloads/settings",
            "credentials",
        ] {
            assert_eq!(get(key).send().await.unwrap().status(), 404, "{key}");
        }
        assert_eq!(status(client.get(format!("{api}/downloads"))).await, 401);
        let queue = get("downloads")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert!(queue["jobs"].is_array());
        assert!(!queue.to_string().contains("private-"));
        assert_eq!(status(client.post(format!("{api}/downloads")).bearer_auth(token)
            .json(&serde_json::json!({"action":"add","url":"https://www.linkedin.com/learning/design"}))).await,403);
        let manifest = get("editions/issue/pages")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(manifest.contains("issue-A01"));
        assert!(manifest.contains("City desk"));
        for key in [
            "private-url",
            "displayPath",
            "sourceUrl",
            "page.png",
            "mediaUrl",
        ] {
            assert!(!manifest.contains(key));
        }
        assert_eq!(
            get("editions/issue/pages/issue-A01?v=1")
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap(),
            original
        );
        assert_eq!(
            get("editions/issue/cover").send().await.unwrap().headers()["content-type"],
            "image/webp"
        );
        let layout = |names| put("sections").json(&serde_json::json!({"sections": names}));
        assert_eq!(status(layout(["videos", "videos"])).await, 400);
        let days = |n| put("sections").json(&serde_json::json!({
            "sections": ["newspapers"], "newspaperDays": n
        }));
        assert_eq!(status(days(2)).await, 204);
        assert_eq!(status(days(4)).await, 400);
        // A client that only knows about section order keeps the saved day count.
        assert_eq!(status(layout(["continue", "newspapers"])).await, 204);
        let progress =
            |id: &str| put("editions/issue/progress").json(&serde_json::json!({"pageId": id}));
        assert_eq!(status(progress("other-A02")).await, 400);
        assert_eq!(status(progress("issue-A02")).await, 200);
        let desktop = serde_json::to_value(library::read_home(&path,false).unwrap()).unwrap();
        assert_eq!(desktop["items"][0]["position"], 2);
        assert_eq!(desktop["sections"][0], "continue");
        assert_eq!(desktop["newspaperDays"], 2);
        assert_eq!(
            desktop,
            get("home")
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        );
        let _video = media_fixture(&writer, _dir.path());
        let list = get("play/youtube/cnVuLTE")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let src = list["tracks"][0]["src"].as_str().unwrap();
        assert!(!src.contains(token));
        assert_eq!(
            status(
                client
                    .get(format!("{host}{src}"))
                    .header("range", "bytes=2-3")
            )
            .await,
            206
        );
        assert_eq!(
            status(client.get(format!("{host}{}", src.replace("occ-1", "occ-2")))).await,
            401
        );
        if std::env::var_os("LINKVAULT_BROWSER_SMOKE").is_some() {
            let url = session.url.clone();
            assert!(
                tokio::task::spawn_blocking(move || std::process::Command::new("node")
                    .arg("../scripts/verify-library-loopback.mjs")
                    .env("LIBRARY_TEST_URL", url)
                    .status()
                    .unwrap())
                .await
                .unwrap()
                .success()
            );
        }
        session.task.abort();
        let _ = session.task.await;
        assert!(get("home").send().await.is_err());
        writer.shutdown().unwrap();
    }
}
