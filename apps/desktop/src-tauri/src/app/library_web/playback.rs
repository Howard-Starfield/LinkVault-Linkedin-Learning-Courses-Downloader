//! The web player shares desktop media validation, range serving and progress.
use super::{json, network::Permissions, DatabaseWriter, Reply, BAD, ERROR, MISSING};
use crate::app::{
    library::discovery,
    media_range::{serve_file, ServeOptions},
};
use crate::providers::linkedin::{
    media_protocol,
    path_library::{CourseSlug, PathLibrary, PlaybackTick},
};
use crate::youtube::{self, models::SaveYouTubePlaybackProgressRequest};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use bytes::Bytes;
use http_body_util::Full;
use hyper::{header, Method, Request, Response, StatusCode, Uri};
use ring::hmac;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(crate) mod coursera;
const DENIED: StatusCode = StatusCode::FORBIDDEN;

// A native video element cannot set the loopback Authorization header.
// Scope its ticket to one exact resource and the current local session.
// HTTPS continues to check the HttpOnly device cookie on every range.
fn stream_url(path: String, local: Option<&str>) -> String {
    let Some(secret) = local else { return path };
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let ticket = B64.encode(hmac::sign(&key, path.as_bytes()).as_ref());
    format!("{path}?ticket={ticket}")
}

pub(super) fn ticket_valid(secret: &str, uri: &Uri) -> bool {
    if !uri.path().starts_with("/api/library/stream/") {
        return false;
    }
    let Some(sig) = uri
        .query()
        .and_then(|q| q.strip_prefix("ticket="))
        .and_then(|s| B64.decode(s).ok())
    else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::verify(&key, uri.path().as_bytes(), &sig).is_ok()
}

#[derive(Serialize)]
struct Track {
    id: String,
    title: String,
    chapter: String,
    position: f64,
    completed: bool,
    src: String,
    captions: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Tick {
    id: String,
    position: f64,
    duration: f64,
}

// Resolve an actual playable track before saving a bookmark. No URL or
// display title from a device is persisted. Run off the writer thread.
pub(in crate::app) fn track_title(
    db: &Connection,
    writer: &DatabaseWriter,
    kind: &str,
    id: &str,
    track: &str,
) -> Option<String> {
    match kind {
        "youtube" => youtube::playback::list_run_videos(db, id).ok()?.into_iter()
            .find(|v| v.available && v.occurrence_id == track).map(|v| v.title),
        "linkedin" => PathLibrary::new(writer.clone())
            .open_course(db, CourseSlug::parse(id).ok()?).ok()?.chapters.into_iter()
            .flat_map(|c| c.videos)
            .find(|v| v.media_url.is_some() && v.video.as_str() == track).map(|v| v.title),
        "coursera" => coursera::list(db, id, "").ok()?.0.into_iter()
            .find(|v| v.id == track).map(|v| v.title),
        "file" if track == "media" => discovery::media(db, id).map(|_| String::new()),
        _ => None,
    }
}

pub(super) fn handle(
    path: &Path,
    writer: &DatabaseWriter,
    req: Request<Bytes>,
    grants: Option<Permissions>,
    local: Option<&str>,
) -> Reply {
    let parts = req
        .uri()
        .path()
        .trim_start_matches("/api/library/")
        .split('/')
        .collect::<Vec<_>>();
    let [action, kind, encoded, rest @ ..] = parts.as_slice() else {
        return Err(MISSING);
    };
    let kind = *kind;
    if !matches!(kind, "linkedin" | "coursera" | "youtube" | "file") {
        return Err(MISSING);
    }
    let sync = grants.is_none_or(|p| p.progress);
    if grants.is_some_and(|p| {
        !p.playback
            || !(if kind == "file" {
                p.files
            } else if kind == "youtube" {
                p.videos
            } else {
                p.courses
            })
    }) || (req.method() == Method::PUT && !sync)
    {
        return Err(DENIED);
    }
    let id = String::from_utf8(B64.decode(encoded).map_err(|_| BAD)?).map_err(|_| BAD)?;
    if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
        return Err(BAD);
    }
    let db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| ERROR)?;
    if kind=="youtube" && !db.query_row("SELECT EXISTS(SELECT 1 FROM workflow_runs WHERE id=?1 AND workflow_type='youtube_download' AND provider='youtube' AND state IN ('succeeded','succeeded_with_warnings'))",[&id],|r|r.get::<_,bool>(0)).map_err(|_|ERROR)? {
        return Err(MISSING)
    }
    let base = format!("/api/library/stream/{kind}/{encoded}");
    let tick = match (req.method(), *action, rest) {
        (&Method::GET, "stream", [file]) => return stream(&db, path, &req, kind, &id, file),
        (&Method::GET, "play", []) => None,
        (&Method::PUT, "play", []) => {
            let t = serde_json::from_slice::<Tick>(req.body()).map_err(|_| BAD)?;
            if !(0.0..=604800.).contains(&t.duration)
                || t.duration == 0.
                || !(0.0..=t.duration).contains(&t.position)
            {
                return Err(BAD);
            }
            Some(t)
        }
        _ => return Err(MISSING),
    };
    let mut tracks = Vec::new();
    let mut resume = None;
    match kind {
        "file" => {
            let media = discovery::media(&db, &id).ok_or(MISSING)?;
            let key = format!("library.file.{id}");
            if let Some(t) = tick {
                if t.id != "media" {
                    return Err(BAD);
                }
                let value = serde_json::to_string(&t).map_err(|_| BAD)?;
                writer
                    .execute_grouped(
                        crate::app::database_writer::DatabaseWriteContext {
                            operation: "save_file_playback",
                            provider: crate::app::database_diagnostics::DatabaseProvider::App,
                            workflow_id: None,
                        },
                        move |db| {
                            discovery::resolve_id(db, &id, true)?;
                            crate::cache::upsert_setting_json(
                                db,
                                &key,
                                &value,
                                jiff::Timestamp::now().as_second(),
                            )
                            .map_err(|e| {
                                crate::app::database_writer::DatabaseWriteError::Rejected(
                                    e.to_string(),
                                )
                            })
                        },
                    )
                    .map_err(|_| ERROR)?;
                return json(true);
            }
            let saved = crate::cache::get_setting(&db, &key)
                .map_err(|_| ERROR)?
                .and_then(|v| serde_json::from_str::<Tick>(&v.value_json).ok());
            let position = saved.as_ref().map_or(0., |t| t.position);
            tracks.push(Track {
                id: "media".into(),
                title: if media.mime_type.starts_with("audio/") {
                    "Audio"
                } else {
                    "Video"
                }
                .into(),
                chapter: String::new(),
                position,
                completed: saved.is_some_and(|t| position >= t.duration),
                src: format!("{base}/media"),
                captions: None,
            });
        }
        "youtube" => {
            if let Some(t) = tick {
                youtube::playback::save_progress(
                    path,
                    writer,
                    SaveYouTubePlaybackProgressRequest {
                        run_id: id,
                        occurrence_id: t.id,
                        position_seconds: t.position,
                        duration_seconds: t.duration,
                    },
                )
                .map_err(|_| BAD)?;
                return json(true);
            }
            for v in youtube::playback::list_run_videos(&db, &id).map_err(|_| MISSING)? {
                if !v.available {
                    continue;
                }
                let file = v.occurrence_id;
                tracks.push(Track {
                    title: v.title,
                    chapter: String::new(),
                    position: v.position_seconds.unwrap_or_default(),
                    completed: v.completed,
                    src: format!("{base}/{file}"),
                    captions: v.subtitles_url.map(|_| format!("{base}/{file}.vtt")),
                    id: file,
                });
            }
            if sync {
                resume=latest(&db,"SELECT occurrence_id FROM youtube_playback_progress WHERE run_id=?1 AND completed=0 ORDER BY updated_at DESC,occurrence_id LIMIT 1",&id)?;
            }
        }
        "linkedin" => {
            let library = PathLibrary::new(writer.clone());
            let course = library
                .open_course(&db, CourseSlug::parse(&id).map_err(|_| BAD)?)
                .map_err(|_| MISSING)?;
            for chapter in course.chapters {
                for v in chapter.videos {
                    let Some(url) = v.media_url else { continue };
                    let file = url.as_str().rsplit('/').next().ok_or(ERROR)?;
                    if !linkedin_video(&db, &id, file)? {
                        continue;
                    }
                    if let Some(t) = &tick {
                        if v.video.as_str() == t.id {
                            library
                                .save_progress(PlaybackTick {
                                    course: course.course,
                                    video: v.video,
                                    position_ms: (t.position * 1000.).round() as i64,
                                    duration_ms: (t.duration * 1000.).round() as i64,
                                })
                                .map_err(|_| ERROR)?;
                            return json(true);
                        }
                        continue;
                    }
                    tracks.push(Track {
                        id: v.video.as_str().into(),
                        title: v.title,
                        chapter: chapter.title.clone(),
                        position: v.progress.position_ms as f64 / 1000.,
                        completed: v.progress.completed_at.is_some(),
                        src: format!("{base}/{file}"),
                        captions: None,
                    });
                }
            }
            if tick.is_some() {
                return Err(MISSING);
            }
            if sync {
                resume=latest(&db,"SELECT video_slug FROM linkedin_video_progress WHERE course_slug=?1 AND completed_at IS NULL ORDER BY updated_at DESC,video_slug LIMIT 1",&id)?;
            }
        }
        _ => {
            if let Some(t) = tick {
                return coursera::save(&db, writer, &id, t);
            }
            (tracks, resume) = coursera::list(&db, &id, &base)?;
        }
    }
    for track in &mut tracks {
        if !sync {
            track.position = 0.;
            track.completed = false;
        }
        track.src = stream_url(std::mem::take(&mut track.src), local);
        track.captions = track.captions.take().map(|url| stream_url(url, local));
    }
    json(serde_json::json!({"tracks":tracks, "resume":resume.filter(|_|sync)}))
}

fn latest(db: &Connection, sql: &str, id: &str) -> Result<Option<String>, StatusCode> {
    use rusqlite::OptionalExtension;
    db.query_row(sql, [id], |r| r.get(0))
        .optional()
        .map_err(|_| ERROR)
}

fn linkedin_video(db: &Connection, course: &str, file: &str) -> Result<bool, StatusCode> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM artifacts a JOIN jobs j ON j.id=a.job_id
        WHERE a.id=?1 AND j.course_slug=?2 AND j.status='completed' AND a.artifact_type='video' AND a.status='completed')",
        [file,course],|r|r.get(0)).map_err(|_|ERROR)
}

fn stream(
    db: &Connection,
    path: &Path,
    req: &Request<Bytes>,
    kind: &str,
    id: &str,
    file: &str,
) -> Reply {
    if !file
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        || file.is_empty()
    {
        return Err(BAD);
    }
    let mut builder = Request::builder();
    if let Some(range) = req.headers().get(header::RANGE) {
        builder = builder.header(header::RANGE, range);
    }
    let make = |url: String| builder.uri(url).body(Vec::new()).map_err(|_| BAD);
    let response = match kind {
        "youtube" => {
            if !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            {
                return Err(BAD);
            }
            let (mode, key) = file
                .strip_suffix(".vtt")
                .map_or(("media", file), |key| ("subs", key));
            youtube::media_protocol::handle_request(path, &make(format!("/{mode}/{id}/{key}"))?)
        }
        "linkedin" if linkedin_video(db, id, file)? => {
            media_protocol::handle_request(path, &make(format!("/v/{file}"))?)
        }
        "file" if file == "media" => serve_file(
            &make("/".into())?,
            discovery::media(db, id).ok_or(MISSING)?,
            ServeOptions {
                cache_control: "no-store",
                internal_error_body: b"",
            },
        ),
        "coursera" => coursera::serve(db, id, file, &make("/".into())?)?,
        _ => return Err(MISSING),
    };
    if !matches!(response.status().as_u16(), 200 | 206 | 416) {
        return Err(MISSING);
    }
    let (mut parts, body) = response.into_parts();
    // Native protocols allow wildcard origins and immutable caching.
    parts.headers.remove(header::ACCESS_CONTROL_ALLOW_ORIGIN);
    parts.headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    parts.headers.insert(
        "cross-origin-resource-policy",
        header::HeaderValue::from_static("same-origin"),
    );
    parts.headers.insert(
        "x-content-type-options",
        header::HeaderValue::from_static("nosniff"),
    );
    Ok(Response::from_parts(parts, Full::new(body.into())))
}
