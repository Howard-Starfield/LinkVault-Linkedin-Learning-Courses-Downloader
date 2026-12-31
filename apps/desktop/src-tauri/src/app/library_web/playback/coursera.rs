//! Coursera publishes <class>/<number>_<module>/<number>_<lesson>/*.mp4.
//! Only walk this fixed layout. Never join a client-supplied name.
use super::{json, DatabaseWriter, Reply, Tick, Track, BAD, ERROR, MISSING};
use crate::app::{
    database::{get_setting, upsert_setting_json},
    database_diagnostics::DatabaseProvider,
    database_writer::{DatabaseWriteContext, DatabaseWriteError},
    media_range::{serve_file, ResolvedFile, ServeOptions},
    safe_output_filesystem::{
        open_verified_file, validate_output_component, validate_output_root_for_read,
    },
};
use hyper::{Request, Response, StatusCode};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn root(db: &Connection, id: &str) -> Result<PathBuf, StatusCode> {
    let (path,slug):(String,String)=db.query_row("SELECT output_root,json_extract(request_json,'$.className') FROM workflow_runs
        WHERE id=?1 AND workflow_type='coursera_download' AND provider='coursera' AND state IN ('succeeded','succeeded_with_warnings') AND json_valid(request_json)
        UNION ALL SELECT output_dir,class_name FROM coursera_jobs WHERE id=?1 AND status='completed' LIMIT 1",[id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|MISSING)?;
    validate_output_component(&slug).map_err(|_| MISSING)?;
    let dir = Path::new(&path).join(slug);
    validate_output_root_for_read(&dir).map_err(|_| MISSING)?;
    Ok(dir)
}

fn entries(dir: &Path, files: bool, budget: &mut usize) -> Result<Vec<String>, StatusCode> {
    let mut names = children(dir, files, budget)?;
    if files {
        names.retain(|name| name.to_ascii_lowercase().ends_with(".mp4"));
    }
    Ok(names)
}

fn children(dir: &Path, files: bool, budget: &mut usize) -> Result<Vec<String>, StatusCode> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(|_| MISSING)? {
        *budget = budget.checked_sub(1).ok_or(BAD)?;
        let entry = entry.map_err(|_| MISSING)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if validate_output_component(&name).is_err() {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path()).map_err(|_| MISSING)?;
        if crate::storage::is_symlink_or_reparse(&meta) {
            continue;
        }
        if if files {
            meta.is_file() && meta.len() > 0
        } else {
            meta.is_dir()
                && name
                    .split_once('_')
                    .is_some_and(|(n, _)| n.len() >= 2 && n.bytes().all(|c| c.is_ascii_digit()))
        } {
            names.push(name)
        }
    }
    names.sort();
    Ok(names)
}

fn label(name: &str) -> String {
    name.split_once('_')
        .map_or(name, |(_, title)| title)
        .replace('_', " ")
}

fn key(name: &str) -> String {
    format!("{:x}", Sha256::digest(name.as_bytes()))[..24].to_owned()
}

// The downloader has no per-file catalog. Only admit its numbered
// module/lesson layout, including lessons downloaded without a video.
pub(crate) fn visit_lessons(
    db: &Connection,
    id: &str,
    mut visit: impl FnMut(&str, Option<&str>, &Path, &[String]) -> bool,
) -> Result<(), StatusCode> {
    let dir = root(db, id)?;
    let _course = validate_output_root_for_read(&dir).map_err(|_| MISSING)?;
    let mut budget = 10000;
    for module in entries(&dir, false, &mut budget)? {
        let folder = dir.join(&module);
        let _module = validate_output_root_for_read(&folder).map_err(|_| MISSING)?;
        for lesson in entries(&folder, false, &mut budget)? {
            let path = folder.join(&lesson);
            let _lesson = validate_output_root_for_read(&path).map_err(|_| MISSING)?;
            let files = children(&path, true, &mut budget)?;
            let video = files
                .iter()
                .find(|n| n.to_ascii_lowercase().ends_with(".mp4"))
                .map(|n| format!("{}.{}.{}", key(&module), key(&lesson), key(n)));
            let title = format!("{} · {}", label(&module), label(&lesson));
            if !visit(&title, video.as_deref(), &path, &files) {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn resolve(db: &Connection, id: &str, file: &str) -> Result<ResolvedFile, StatusCode> {
    let mut path = root(db, id)?;
    let mut budget = 10000;
    let mut keys = file.split('.');
    for files in [false, false, true] {
        let part = keys.next().ok_or(BAD)?;
        let name = entries(&path, files, &mut budget)?
            .into_iter()
            .find(|n| key(n) == part)
            .ok_or(MISSING)?;
        path.push(name);
    }
    if keys.next().is_some() {
        return Err(BAD);
    }
    let parent =
        validate_output_root_for_read(path.parent().ok_or(MISSING)?).map_err(|_| MISSING)?;
    let len = fs::symlink_metadata(&path).map_err(|_| MISSING)?.len();
    let file = open_verified_file(&path, len, parent.canonical_path()).map_err(|_| MISSING)?;
    Ok(ResolvedFile {
        file,
        len,
        mime_type: "video/mp4",
    })
}

pub(super) fn serve(
    db: &Connection,
    id: &str,
    file: &str,
    req: &Request<Vec<u8>>,
) -> Result<Response<Vec<u8>>, StatusCode> {
    Ok(serve_file(
        req,
        resolve(db, id, file)?,
        ServeOptions {
            cache_control: "no-store",
            internal_error_body: b"",
        },
    ))
}

pub(super) fn list(
    db: &Connection,
    id: &str,
    base: &str,
) -> Result<(Vec<Track>, Option<String>), StatusCode> {
    let course = root(db, id)?;
    let mut tracks = vec![];
    let saved = get_setting(db, &format!("library.coursera.{id}"))
        .map_err(|_| ERROR)?
        .and_then(|s| serde_json::from_str::<Tick>(&s.value_json).ok());
    let mut budget = 10000;
    for module in entries(&course, false, &mut budget)? {
        for lesson in entries(&course.join(&module), false, &mut budget)? {
            for video in entries(&course.join(&module).join(&lesson), true, &mut budget)? {
                let file = format!("{}.{}.{}", key(&module), key(&lesson), key(&video));
                let tick = saved.as_ref().filter(|s| s.id == file);
                tracks.push(Track {
                    title: format!("{} · {}", label(&lesson), &video[..video.len() - 4]),
                    chapter: label(&module),
                    src: format!("{base}/{file}"),
                    captions: None,
                    id: file,
                    position: tick.map_or(0., |t| t.position),
                    completed: tick.is_some_and(|t| t.position >= t.duration),
                });
            }
        }
    }
    Ok((tracks, saved.map(|t| t.id)))
}

pub(super) fn save(db: &Connection, writer: &DatabaseWriter, id: &str, tick: Tick) -> Reply {
    resolve(db, id, &tick.id)?;
    let key = format!("library.coursera.{id}");
    let value = serde_json::to_string(&tick).map_err(|_| BAD)?;
    writer
        .execute_grouped(
            DatabaseWriteContext {
                operation: "save_coursera_playback",
                provider: DatabaseProvider::Coursera,
                workflow_id: None,
            },
            move |db| {
                upsert_setting_json(db, &key, &value, jiff::Timestamp::now().as_second())
                    .map_err(|e| DatabaseWriteError::Rejected(e.to_string()))
            },
        )
        .map_err(|_| ERROR)?;
    json(true)
}
