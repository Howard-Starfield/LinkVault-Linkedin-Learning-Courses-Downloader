//! Text annotations are independent of reading progress. Their labels use
//! the parent media type. Edition keys cannot collide with file digests.
use super::{
    collections::{self, Labels},
    discovery::books::{self, Place},
    DatabaseProvider, DatabaseWriteContext, DatabaseWriteError as Error, DatabaseWriter, Item,
    LinkVaultState, Permissions,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Body {
    id: String,
    revision: String,
    kind: String,
    place: Place,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ocr: bool,
    start: u32,
    quote: String,
    note_markdown: String,
    image: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    body: Body,
    labels: Labels,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    id: String,
    before: Option<String>,
    previous: Labels,
    next: Option<Entry>,
}

fn reject() -> Error {
    Error::Rejected("Check the annotation or refresh the book before retrying.".into())
}
fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
pub(super) fn source(key: &str) -> Option<&str> {
    let (book, id) = key.strip_prefix("booknote.")?.split_once('.')?;
    uuid(id).then_some(book)
}

pub(crate) fn allowed(book: &str, p: Permissions) -> bool {
    if book.starts_with("paper-") {
        p.newspapers && p.paper_notes
    } else {
        p.files && p.books && p.annotations
    }
}

pub(super) fn parent(book: &str) -> (&'static str, &str) {
    book.strip_prefix("paper-")
        .map_or(("file", book), |id| ("newspaper", id))
}

pub(super) fn check(db: &Connection, book: &str, access: Option<Permissions>) -> Result<(), Error> {
    if access.is_some_and(|p| !allowed(book, p))
        || !book
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(reject());
    }
    if let Some(id) = book.strip_prefix("paper-") {
        if !db
            .prepare_cached(
                "SELECT 1 FROM newspaper_jobs WHERE id=?1 AND dismissed=0
            AND status IN ('completed','partial') AND completed_count>0",
            )?
            .exists([id])?
        {
            return Err(reject());
        }
        Ok(())
    } else {
        books::check(db, book, access.is_some())
    }
}

fn valid(b: &Body) -> bool {
    if !uuid(&b.revision)
        || !books::valid(b.place)
        || b.quote.len() > 24000
        || b.note_markdown.len() > 32000
        || b.note_markdown.contains('\0')
        || b.quote.contains('\0')
    {
        return false;
    }
    match (b.kind.as_str(), &b.image) {
        ("clip", Some(image)) => {
            use base64::{engine::general_purpose::STANDARD, Engine};
            image.len() <= 80000
                && STANDARD.decode(image).is_ok_and(|bytes| {
                    image::io::Reader::with_format(
                        std::io::Cursor::new(bytes),
                        image::ImageFormat::Jpeg,
                    )
                    .into_dimensions()
                    .is_ok_and(|(w, h)| w > 0 && h > 0 && w <= 1200 && h <= 1200)
                })
        }
        ("note", None) => !b.note_markdown.trim().is_empty(),
        ("highlight" | "clip", None) => !b.quote.trim().is_empty(),
        _ => false,
    }
}

fn labels(db: &Connection, key: &str) -> Result<Labels, Error> {
    let mut result = Labels::default();
    let mut stmt=db.prepare_cached("SELECT kind,name FROM library_labels WHERE media=?1 AND item_id=?2 ORDER BY name COLLATE NOCASE")?;
    let mut rows = stmt.query([parent(source(key).ok_or_else(reject)?).0, key])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(0)? == "tag" {
            result.tags.push(row.get(1)?);
        } else {
            result.collections.push(row.get(1)?);
        }
    }
    Ok(result)
}

fn list(db: &Connection, book: &str, access: Option<Permissions>) -> Result<Vec<Entry>, Error> {
    check(db, book, access)?;
    let mut stmt=db.prepare("SELECT key,value_json FROM settings WHERE key GLOB ?1 AND value_json<>'null' ORDER BY updated_at DESC,key")?;
    let mut rows = stmt.query([format!("booknote.{book}.*")])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let body = serde_json::from_str(&row.get::<_, String>(1)?).map_err(|_| reject())?;
        let labels = if access.is_none_or(|p| p.collections) {
            labels(db, &row.get::<_, String>(0)?)?
        } else {
            Labels::default()
        };
        result.push(Entry { body, labels });
    }
    Ok(result)
}

fn save(
    db: &Connection,
    book: &str,
    change: Change,
    access: Option<Permissions>,
) -> Result<(), Error> {
    check(db, book, access)?;
    let (kind, parent_id) = parent(book);
    if !uuid(&change.id) {
        return Err(reject());
    }
    let key = format!("booknote.{book}.{}", change.id);
    let version: Option<Option<String>> = db
        .query_row(
            "SELECT json_extract(value_json,'$.revision') FROM settings WHERE key=?1",
            [&key],
            |r| r.get(0),
        )
        .optional()?;
    // Only repeated deletions are acknowledged. Preserve a conflicting offline
    // edit on its device so the reader can still save it as a copy.
    if matches!(version, Some(None)) {
        return if change.next.is_none() {
            Ok(())
        } else {
            Err(reject())
        };
    }
    let current = version.flatten();
    if current.is_some()
        && change
            .next
            .as_ref()
            .is_some_and(|e| Some(&e.body.revision) == current.as_ref())
    {
        return Ok(());
    }
    if change.before != current {
        return Err(reject());
    }
    let can_label = access.is_none_or(|p| p.collections && p.manage_collections);
    let old = labels(db, &key)?;
    if can_label && old != change.previous {
        return Err(reject());
    }
    let Some(next) = change.next else {
        if current.is_none() {
            return Err(reject());
        }
        db.execute(
            "DELETE FROM library_labels WHERE media=?1 AND item_id=?2",
            [kind, key.as_str()],
        )?;
        db.execute("UPDATE settings SET value_json='null' WHERE key=?1", [&key])?;
        return Ok(());
    };
    if next.body.id != change.id || !valid(&next.body) {
        return Err(reject());
    }
    if next.body.ocr && next.body.image.is_some() {
        return Err(reject());
    }
    if kind == "newspaper" {
        let page = next.body.page_id.as_deref().ok_or_else(reject)?;
        if !next.body.ocr || !db
            .prepare_cached("SELECT 1 FROM newspaper_pages WHERE job_id=?1 AND id=?2 AND status='completed'")?
            .exists([parent_id,page])?
        {
            return Err(reject());
        }
    } else if next.body.page_id.is_some() {
        return Err(reject());
    } else if next.body.ocr {
        super::ocr::pdf_digest(db, book, access.is_some())?;
    }
    let json = serde_json::to_string(&next.body).map_err(|_| reject())?;
    let (count,size):(i64,i64)=db.query_row("SELECT count(*),coalesce(sum(length(cast(value_json AS blob))),0) FROM settings WHERE key GLOB ?1 AND key<>?2 AND value_json<>'null'",
        [format!("booknote.{book}.*"),key.clone()],|r|Ok((r.get(0)?,r.get(1)?)))?;
    if count >= 1024 || size + json.len() as i64 > 8 * 1024 * 1024 {
        return Err(reject());
    }
    crate::cache::upsert_setting_json(db, &key, &json, jiff::Timestamp::now().as_second())
        .map_err(|_| reject())?;
    if can_label && old != next.labels {
        for name in &next.labels.collections {
            if !collections::name_ok(name) {
                return Err(reject());
            }
            db.execute(
                "INSERT OR IGNORE INTO library_collections(name) VALUES(?1)",
                [name],
            )?;
        }
        collections::assign(
            db,
            kind,
            &key,
            old,
            next.labels,
            &collections::definitions(db)?,
        )?;
    } else if !can_label && next.labels != Labels::default() && next.labels != old {
        return Err(reject());
    }
    Ok(())
}

pub(crate) fn run(
    path: &Path,
    writer: &DatabaseWriter,
    book: String,
    access: Option<Permissions>,
    change: Option<Change>,
) -> Result<Vec<Entry>, Error> {
    if let Some(change) = change {
        let id = book.clone();
        writer.execute_grouped(
            DatabaseWriteContext {
                operation: "book_annotation",
                provider: DatabaseProvider::App,
                workflow_id: None,
            },
            move |db| save(db, &id, change, access),
        )?;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let view = db.unchecked_transaction()?;
    list(&view, &book, access)
}

// Only project annotations whose parent survived the folder and permission filters.
pub(super) fn append(
    db: &Connection,
    items: &mut Vec<Item>,
    access: Option<Permissions>,
) -> rusqlite::Result<()> {
    let sources: HashMap<_, _> = items
        .iter()
        .filter(|i| matches!(i.kind, "file" | "newspaper"))
        .map(|i| ((i.kind, i.id.as_str()), i))
        .collect();
    let mut stmt=db.prepare("SELECT key,updated_at,json_extract(value_json,'$.kind'),
        substr(coalesce(nullif(json_extract(value_json,'$.quote'),''),nullif(json_extract(value_json,'$.noteMarkdown'),''),'Image'),1,96)
        FROM settings WHERE key GLOB 'booknote.*' AND value_json<>'null' ORDER BY updated_at DESC")?;
    let mut rows = stmt.query([])?;
    let mut notes = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let Some(book) = source(&id)
            .filter(|k| access.is_none_or(|p| allowed(k, p)))
            .and_then(|k| sources.get(&parent(k)))
        else {
            continue;
        };
        let mut item = (*book).clone();
        item.id = id;
        item.target = Some(item.title);
        item.title = format!(
            "{} · {}",
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?
        );
        item.position = None;
        item.resumed = None;
        item.total = None;
        item.added = row.get(1)?;
        notes.push(item);
    }
    items.extend(notes);
    Ok(())
}

#[tauri::command]
pub(crate) async fn book_annotations(
    state: tauri::State<'_, LinkVaultState>,
    writer: tauri::State<'_, DatabaseWriter>,
    id: String,
    change: Option<Change>,
) -> Result<Vec<Entry>, String> {
    let path = state.db_path().to_owned();
    let writer = writer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || run(&path, &writer, id, None, change))
        .await
        .map_err(|_| "Annotation worker unavailable.")?
        .map_err(|_| "Could not update book annotations.".into())
}
