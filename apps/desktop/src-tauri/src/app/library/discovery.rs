//! Desktop owns sources and review. An item is a reference, never a managed download.
pub(crate) mod books;
mod scan;
#[cfg(test)]
mod tests;

use super::{
    DatabaseProvider, DatabaseWriteContext, DatabaseWriteError as Error, DatabaseWriter, Item,
    LinkVaultState,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use tauri_plugin_dialog::DialogExt;
use unicode_normalization::UnicodeNormalization;

fn reject(message: &str) -> Error {
    Error::Rejected(message.to_owned())
}

#[derive(Serialize)]
struct Folder {
    id: i64,
    path: PathBuf,
    recursive: bool,
    automatic: bool,
    startup: bool,
    shared: bool,
    scanned: Option<i64>,
    skipped: usize,
}

struct FileRow {
    relative: String,
    name: String,
    bytes: u64,
    modified: i64,
    digest: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CopyInfo {
    id: i64,
    folder: i64,
    relative: String,
    name: String,
    bytes: u64,
    #[serde(skip)]
    modified: i64,
    digest: String,
    item_id: String,
    state: String,
    preferred: bool,
    missing: bool,
    candidate: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct Catalog {
    folders: Vec<Folder>,
    files: Vec<CopyInfo>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Change {
    List,
    Startup,
    Add {
        recursive: bool,
        automatic: bool,
        startup: bool,
    },
    Scan {
        id: i64,
    },
    Configure {
        id: i64,
        recursive: bool,
        automatic: bool,
        startup: bool,
        shared: bool,
    },
    Remove {
        id: i64,
    },
    Accept {
        id: i64,
    },
    Ignore {
        id: i64,
    },
    Separate {
        id: i64,
    },
    Prefer {
        id: i64,
    },
    Link {
        id: i64,
        candidate: i64,
    },
    Reveal {
        id: i64,
    },
    Locate {
        item: String,
    },
}

fn folders(db: &Connection) -> Result<Vec<Folder>, Error> {
    let mut stmt=db.prepare("SELECT id,path,recursive,automatic,startup,shared,scanned,skipped FROM library_folders ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok(Folder {
            id: r.get(0)?,
            path: PathBuf::from(r.get::<_, String>(1)?),
            recursive: r.get(2)?,
            automatic: r.get(3)?,
            startup: r.get(4)?,
            shared: r.get(5)?,
            scanned: r.get(6)?,
            skipped: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// This key only suggests possible versions. It never proves identity.
fn title_key(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let clean = stem.nfkc().collect::<String>().to_lowercase();
    let mut words = clean
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    while matches!(
        words.last(),
        Some(&("copy" | "480p" | "720p" | "1080p" | "1440p" | "2160p" | "4k" | "hd"))
    ) {
        words.pop();
    }
    let title = words.join(" ");
    if !title.chars().any(char::is_alphabetic)
        || matches!(
            title.as_str(),
            "untitled" | "unknown" | "download" | "document" | "scan"
        )
    {
        return String::new();
    }
    let kind = scan::media(name)
        .and_then(|m| m.split_once('/'))
        .map_or_else(
            || {
                Path::new(name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase()
            },
            |(kind, _)| kind.to_owned(),
        );
    format!("{kind}:{title}")
}

fn copies(db: &Connection) -> Result<Vec<CopyInfo>, Error> {
    let mut stmt=db.prepare("SELECT id,folder,relative,name,bytes,digest,item_id,state,preferred,missing,modified FROM library_files ORDER BY preferred DESC,id")?;
    let files = stmt
        .query_map([], |r| {
            Ok(CopyInfo {
                id: r.get(0)?,
                folder: r.get(1)?,
                relative: r.get(2)?,
                name: r.get(3)?,
                bytes: r.get(4)?,
                digest: r.get(5)?,
                item_id: r.get(6)?,
                state: r.get(7)?,
                preferred: r.get(8)?,
                missing: r.get(9)?,
                modified: r.get(10)?,
                candidate: None,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(files)
}

fn catalog(db: &Connection) -> Result<Catalog, Error> {
    let mut files = copies(db)?;
    let mut known = HashMap::new();
    let mut exact = HashMap::new();
    for f in &files {
        if !f.missing && f.state == "accepted" {
            known.entry(title_key(&f.name)).or_insert(f.id);
            exact.entry(f.digest.clone()).or_insert(f.id);
        }
    }
    for f in &mut files {
        if f.state == "review" && !f.missing && !exact.contains_key(&f.digest) {
            let key = title_key(&f.name);
            if !key.is_empty() {
                f.candidate = known.get(&key).copied();
            }
        }
    }
    Ok(Catalog {
        folders: folders(db)?,
        files,
    })
}

// Classify before joining the writer queue. An unchanged rescan writes only
// the folder's last-scan summary, regardless of how many files it contains.
struct Changes {
    save: Vec<(FileRow, String, &'static str)>,
    missing: Vec<i64>,
    skipped: usize,
}

fn classify(db: &Connection, folder: &Folder, scan: scan::Scan) -> Result<Changes, Error> {
    let prior = copies(db)?;
    let mut groups = HashMap::new();
    let mut names = std::collections::HashSet::new();
    let mut previous = HashMap::new();
    for f in &prior {
        if f.state == "accepted" {
            groups.insert(f.digest.clone(), f.item_id.clone());
            if !f.missing {
                names.insert(title_key(&f.name));
            }
        }
        if f.folder == folder.id {
            previous
                .entry(f.relative.as_str())
                .or_insert_with(HashMap::new)
                .insert(f.digest.as_str(), f);
        }
    }
    let mut save = Vec::new();
    for f in scan.files {
        if let Some(old) = previous
            .get_mut(f.relative.as_str())
            .and_then(|versions| versions.remove(f.digest.as_str()))
        {
            if old.missing || old.modified != f.modified {
                // Conflict update below only restores availability and the stamp.
                save.push((f, old.item_id.clone(), "review"));
            }
            continue;
        }
        let key = title_key(&f.name);
        let group = groups
            .get(&f.digest)
            .cloned()
            .unwrap_or_else(|| f.digest.clone());
        // A different file at an approved path must earn its own approval.
        let auto = folder.automatic
            && !previous.contains_key(f.relative.as_str())
            && (groups.contains_key(&f.digest) || !key.is_empty() && !names.contains(&key));
        if auto {
            names.insert(key);
            groups.insert(f.digest.clone(), group.clone());
        }
        save.push((f, group, if auto { "accepted" } else { "review" }));
    }
    let missing = previous
        .values()
        .flat_map(HashMap::values)
        .filter(|f| !f.missing)
        .map(|f| f.id)
        .collect();
    Ok(Changes {
        save,
        missing,
        skipped: scan.skipped,
    })
}

fn publish(db: &Connection, folder: &Folder, changes: Changes) -> Result<(), Error> {
    let now = jiff::Timestamp::now().as_second();
    let mut save = db.prepare_cached(
        "INSERT INTO library_files(folder,relative,name,bytes,modified,digest,item_id,added,state)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
        ON CONFLICT(folder,relative,digest) DO UPDATE SET modified=excluded.modified,missing=0",
    )?;
    for (f, group, state) in changes.save {
        save.execute(params![
            folder.id, f.relative, f.name, f.bytes, f.modified, f.digest, group, now, state
        ])?;
    }
    for id in changes.missing {
        db.execute("UPDATE library_files SET missing=1 WHERE id=?1", [id])?;
    }
    db.execute(
        "UPDATE library_folders SET scanned=?1,skipped=?2 WHERE id=?3",
        params![now, changes.skipped, folder.id],
    )?;
    Ok(())
}

fn decide(db: &Connection, change: Change) -> Result<(), Error> {
    let stale = || reject("The item changed. Refresh the Inbox and try again.");
    let changed = match change {
        Change::Remove{id}=>db.execute("DELETE FROM library_folders WHERE id=?1",[id])?,
        Change::Configure{id,recursive,automatic,startup,shared}=>{
            db.execute("UPDATE library_files SET missing=1 WHERE folder=?1 AND ?2=0 AND (instr(relative,'/')>0 OR instr(relative,char(92))>0)",params![id,recursive])?;
            db.execute("UPDATE library_folders SET recursive=?2,automatic=?3,startup=?4,shared=?5 WHERE id=?1",params![id,recursive,automatic,startup,shared])?
        }
        Change::Ignore{id}=>db.execute("UPDATE library_files SET state='ignored',preferred=0 WHERE id=?1",[id])?,
        Change::Accept{id}=>db.execute("UPDATE library_files SET state='accepted',item_id=coalesce(
            (SELECT a.item_id FROM library_files a WHERE a.digest=library_files.digest AND a.state='accepted' LIMIT 1),item_id)
            WHERE id=?1 AND missing=0",[id])?,
        Change::Link{id,candidate}=>{
            let catalog=catalog(db)?;
            let review=catalog.files.iter().find(|f|f.id==id && f.candidate==Some(candidate) && !f.missing).ok_or_else(stale)?;
            let target=catalog.files.iter().find(|f|f.id==candidate).ok_or_else(stale)?;
            if catalog.files.iter().any(|f|f.state=="accepted" && f.digest==review.digest && f.item_id!=target.item_id){return Err(stale());}
            db.execute("UPDATE library_files SET state='accepted',item_id=?2 WHERE id=?1",params![id,target.item_id])?
        }
        Change::Separate{id}=>db.execute("UPDATE library_files SET item_id=digest,preferred=0 WHERE digest=(
            SELECT digest FROM library_files WHERE id=?1 AND digest<>item_id AND state='accepted')",[id])?,
        Change::Prefer{id}=>{
            db.execute("UPDATE library_files SET preferred=0 WHERE item_id=(SELECT item_id FROM library_files WHERE id=?1)",[id])?;
            db.execute("UPDATE library_files SET preferred=1 WHERE id=?1 AND state='accepted' AND missing=0",[id])?
        }
        _=>return Err(stale())
    };
    if changed == 0 {
        return Err(stale());
    }
    Ok(())
}

fn write(
    writer: &DatabaseWriter,
    task: impl FnOnce(&Connection) -> Result<(), Error> + Send + 'static,
) -> Result<(), Error> {
    writer.execute_grouped(
        DatabaseWriteContext {
            operation: "library_discovery",
            provider: DatabaseProvider::App,
            workflow_id: None,
        },
        move |db| task(db),
    )
}

fn run_scan(
    db: &Connection,
    writer: &DatabaseWriter,
    folder: Folder,
    data: &Path,
) -> Result<(), Error> {
    let scan = classify(db, &folder, scan::collect(db, &folder, data)?)?;
    let id = folder.id;
    write(writer, move |db| {
        if !db
            .prepare("SELECT 1 FROM library_folders WHERE id=?1 AND recursive=?2 AND automatic=?3")?
            .exists(params![id, folder.recursive, folder.automatic])?
        {
            return Err(reject("Scan settings changed. Scan again."));
        }
        publish(db, &folder, scan)
    })
}

pub(crate) fn manage(
    path: &Path,
    writer: &DatabaseWriter,
    change: Change,
    pick: impl FnOnce() -> Option<PathBuf>,
) -> Result<Catalog, Error> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let data = path
        .parent()
        .ok_or_else(|| reject("Database unavailable."))?;
    match change {
        Change::List => {}
        Change::Startup => {
            let mut failed = false;
            for folder in folders(&db)?.into_iter().filter(|f| f.startup) {
                if run_scan(&db, writer, folder, data).is_err() {
                    failed = true;
                }
            }
            if failed {
                return Err(reject(
                    "Some folders could not be scanned. Check Library folders.",
                ));
            }
            return Ok(Catalog {
                folders: vec![],
                files: vec![],
            });
        }
        Change::Add {
            recursive,
            automatic,
            startup,
        } => {
            let Some(path) = pick() else {
                return catalog(&db);
            };
            let root = scan::root(&path, data)?;
            let canonical = root.canonical_path().to_string_lossy().to_lowercase();
            for source in folders(&db)? {
                if let Ok(old) = source.path.canonicalize() {
                    let old = old.to_string_lossy().to_lowercase();
                    if Path::new(&canonical).starts_with(&old)
                        || Path::new(&old).starts_with(&canonical)
                    {
                        return Err(reject("This folder overlaps an existing library folder."));
                    }
                }
            }
            let mut folder = Folder {
                id: 0,
                path,
                recursive,
                automatic,
                startup,
                shared: false,
                scanned: None,
                skipped: 0,
            };
            let scan = classify(&db, &folder, scan::collect(&db, &folder, data)?)?;
            write(writer, move |db| {
                db.execute("INSERT INTO library_folders(path,recursive,automatic,startup) VALUES(?1,?2,?3,?4)",
                    params![folder.path.to_str().ok_or_else(||reject("Unsupported folder name."))?,recursive,automatic,startup])?;
                folder.id = db.last_insert_rowid();
                publish(db, &folder, scan)
            })?;
        }
        Change::Scan { id } => {
            let folder = folders(&db)?
                .into_iter()
                .find(|f| f.id == id)
                .ok_or_else(|| reject("Folder unavailable."))?;
            run_scan(&db, writer, folder, data)?;
        }
        Change::Reveal { id } => reveal(&db, id)?,
        Change::Locate { item } => {
            reveal(&db, resolve_id(&db, &item, false)?)?;
            return Ok(Catalog {
                folders: vec![],
                files: vec![],
            });
        }
        other => write(writer, move |db| decide(db, other))?,
    }
    catalog(&db)
}

#[tauri::command]
pub(crate) async fn library_discovery(
    app: tauri::AppHandle,
    state: tauri::State<'_, LinkVaultState>,
    writer: tauri::State<'_, DatabaseWriter>,
    change: Change,
) -> Result<Catalog, String> {
    // Only one desktop inventory can publish changes at once. Avoid holding a
    // writer transaction or database snapshot while walking and hashing files.
    static SCAN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = if matches!(
        change,
        Change::List | Change::Locate { .. } | Change::Reveal { .. }
    ) {
        None
    } else {
        Some(
            SCAN.try_acquire()
                .map_err(|_| "A folder scan is already running.")?,
        )
    };
    let path = state.db_path().to_owned();
    let writer = writer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        manage(&path, &writer, change, || {
            app.dialog().file().blocking_pick_folder()?.into_path().ok()
        })
        .map_err(|err| match err {
            Error::Rejected(message) => message,
            _ => "Could not update library folders.".into(),
        })
    })
    .await
    .map_err(|_| "Could not scan the folder.")?
}

pub(crate) fn shared(db: &Connection, progress: bool) -> rusqlite::Result<serde_json::Value> {
    let mut items = Vec::new();
    append(db, &mut items, true, true)?;
    if !progress {
        for item in &mut items {
            item.resumed = None;
            item.position = None;
        }
    }
    Ok(serde_json::json!(items))
}

pub(super) fn append(
    db: &Connection,
    items: &mut Vec<Item>,
    all: bool,
    web: bool,
) -> rusqlite::Result<()> {
    let mut stmt=db.prepare("WITH copies AS (
        SELECT f.item_id,f.name,f.added,row_number() OVER(PARTITION BY f.item_id ORDER BY f.preferred DESC,f.id) AS rank
        FROM library_files f JOIN library_folders d ON d.id=f.folder
        WHERE f.state='accepted' AND f.missing=0 AND (?1=0 OR d.shared=1))
        SELECT f.item_id,f.name,f.added,
        CASE WHEN json_extract(b.value_json,'$.last.position') IS NOT NULL THEN b.updated_at ELSE s.updated_at END,
        CAST(coalesce(json_extract(b.value_json,'$.last.position'),json_extract(s.value_json,'$.position')) AS INTEGER),
        CAST(coalesce(nullif(json_extract(b.value_json,'$.total'),0),json_extract(s.value_json,'$.duration')) AS INTEGER)
        FROM copies f LEFT JOIN settings s ON s.key='library.file.'||f.item_id AND json_valid(s.value_json)
        LEFT JOIN settings b ON b.key='library.book.'||f.item_id AND json_valid(b.value_json)
        WHERE f.rank=1 ORDER BY f.added DESC,f.item_id LIMIT ?2")?;
    let rows = stmt.query_map(params![web, if all { -1 } else { 12 }], |r| {
        let title: String = r.get(1)?;
        let file_type = if let Some(kind) = books::format(Path::new(&title)) {
            kind
        } else if scan::media(&title).is_some() {
            "media"
        } else if image_type(Path::new(&title)).is_some() {
            "image"
        } else if super::search::files::supported(Path::new(&title)) {
            "text"
        } else {
            "other"
        };
        Ok(Item {
            file_type: Some(file_type),
            id: r.get(0)?,
            title,
            title_zh: None,
            added: r.get(2)?,
            resumed: r.get(3)?,
            position: r.get(4)?,
            total: r.get(5)?,
            kind: "file",
            issue: None,
            partial: false,
            target: None,
        })
    })?;
    for row in rows {
        items.push(row?);
    }
    Ok(())
}

pub(crate) fn resolve_id(db: &Connection, item: &str, web: bool) -> Result<i64, Error> {
    db.query_row(
        "SELECT f.id FROM library_files f JOIN library_folders d ON d.id=f.folder
        WHERE f.item_id=?1 AND f.state='accepted' AND f.missing=0 AND (?2=0 OR d.shared=1)
        ORDER BY f.preferred DESC,f.id LIMIT 1",
        params![item, web],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| reject("File unavailable. Scan the folder again."))
}

struct Verified {
    path: PathBuf,
    file: std::fs::File,
    bytes: u64,
    digest: String,
}

fn verified(db: &Connection, id: i64) -> Result<Verified, Error> {
    let (folder,relative,bytes,stamp,digest):(String,String,u64,i64,String)=db.query_row("SELECT d.path,f.relative,f.bytes,f.modified,f.digest FROM library_files f JOIN library_folders d ON d.id=f.folder WHERE f.id=?1 AND f.missing=0",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    let bad = || reject("File changed or unavailable. Scan the folder again.");
    let relative = Path::new(&relative);
    if !relative
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(bad());
    }
    let root =
        crate::app::safe_output_filesystem::validate_output_root_for_read(Path::new(&folder))
            .map_err(|_| bad())?;
    let path = root.path().join(relative);
    let file = scan::open(&root, &path, bytes, stamp).ok_or_else(bad)?;
    Ok(Verified {
        path,
        file,
        bytes,
        digest,
    })
}

fn reveal(db: &Connection, id: i64) -> Result<(), Error> {
    tauri_plugin_opener::reveal_item_in_dir(verified(db, id)?.path)
        .map_err(|_| reject("Could not show the file in its folder."))
}

pub(crate) fn media(db: &Connection, item: &str) -> Option<crate::app::media_range::ResolvedFile> {
    let source = verified(db, resolve_id(db, item, true).ok()?).ok()?;
    let mime_type = scan::media(source.path.file_name()?.to_str()?)?;
    Some(crate::app::media_range::ResolvedFile {
        file: source.file,
        len: source.bytes,
        mime_type,
    })
}

fn image_type(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "png" => Some("image/png"),
        _ => None,
    }
}

fn verified_bytes(source: Verified, limit: u64) -> Option<Vec<u8>> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    if source.bytes > limit {
        return None;
    }
    let mut data = Vec::new();
    source
        .file
        .take(source.bytes + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() as u64 != source.bytes || format!("{:x}", Sha256::digest(&data)) != source.digest
    {
        return None;
    }
    Some(data)
}

pub(crate) fn image(db: &Connection, item: &str) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let source = verified(db, resolve_id(db, item, true).ok()?).ok()?;
    let mime = image_type(&source.path)?;
    let encoded = STANDARD.encode(verified_bytes(source, 12 * 1024 * 1024)?);
    Some(format!("data:{mime};base64,{encoded}"))
}

pub(crate) fn text(db: &Connection, item: &str, web: bool) -> Option<String> {
    let source = verified(db, resolve_id(db, item, web).ok()?).ok()?;
    let ext = source.path.extension()?.to_str()?.to_ascii_lowercase();
    if !super::search::files::supported(&source.path) {
        return Some(String::new());
    }
    let data = verified_bytes(source, 32 * 1024 * 1024)?;
    super::search::files::decode(&ext, data)
}
