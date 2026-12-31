//! The notebook projects existing saves. Only explicit playback bookmarks
//! need new storage. Resume positions never become notebook entries.
use super::{
    annotations,
    collections::{self, Labels},
    discovery::{self, books::Place},
    project, DatabaseProvider, DatabaseWriteContext, DatabaseWriteError as Error, DatabaseWriter,
    Item, LinkVaultState, Permissions,
};
use crate::{app::library_web::playback, newspaper::reader_service};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf};

#[derive(Serialize)]
pub(crate) struct Entry {
    id: String,
    item: Item,
    kind: String,
    location: String,
    note: String,
    quote: String,
    #[serde(flatten)]
    labels: Labels,
    #[serde(skip_serializing_if = "Option::is_none")]
    annotation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<Place>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<u32>,
    #[serde(skip)]
    updated: i64,
}

impl Entry {
    fn new(item: &Item, id: String, updated: i64) -> Self {
        let mut item = item.clone();
        item.target = None;
        Self {
            id,
            item,
            updated,
            kind: "bookmark".into(),
            location: String::new(),
            quote: String::new(),
            note: String::new(),
            labels: Labels::default(),
            annotation: None,
            place: None,
            at: None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Moment {
    kind: String,
    source: String,
    track: String,
    at: u32,
}

impl Moment {
    fn key(&self) -> String {
        let value = format!(
            "{}\0{}\0{}\0{}",
            self.kind, self.source, self.track, self.at
        );
        format!("library.moment.{:x}", Sha256::digest(value.as_bytes()))
    }
    fn allowed(&self, p: Permissions) -> bool {
        p.media_notes && p.playback && super::visible(&self.kind, p)
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    moment: Moment,
    title: String,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    moment: Moment,
    before: Option<String>,
    note: Option<String>,
}

fn reject() -> Error {
    Error::Rejected("Bookmark unavailable or changed on another device.".into())
}

impl Change {
    pub(crate) fn allowed(&self, p: Permissions) -> bool {
        self.moment.allowed(p)
    }

    fn save(
        self,
        db: &Connection,
        writer: &DatabaseWriter,
        access: Option<Permissions>,
    ) -> Result<(), Error> {
        let Self {
            moment,
            before,
            note,
        } = self;
        if !matches!(
            moment.kind.as_str(),
            "youtube" | "linkedin" | "coursera" | "file"
        ) || access.is_some_and(|p| !moment.allowed(p))
            || moment.at > 604_800_000
            || [&moment.source, &moment.track]
                .iter()
                .any(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
            || [before.as_ref(), note.as_ref()]
                .into_iter()
                .flatten()
                .any(|v| v.len() > 8192 || v.contains('\0'))
        {
            return Err(reject());
        }
        let key = moment.key();
        // Resolve the track using the player's validated catalog off the writer.
        let title = if note.is_some() {
            playback::track_title(db, writer, &moment.kind, &moment.source, &moment.track)
                .ok_or_else(reject)?
        } else {
            String::new()
        };
        writer.execute_grouped(
            DatabaseWriteContext {
                operation: "library_bookmark",
                provider: DatabaseProvider::App,
                workflow_id: None,
            },
            move |db| {
                if moment.kind == "file" {
                    discovery::resolve_id(db, &moment.source, access.is_some())?;
                } else if !collections::available(db, &moment.kind, &moment.source)? {
                    return Err(reject());
                }
                let current: Option<String> = db
                    .query_row(
                        "SELECT json_extract(value_json,'$.note') FROM settings WHERE key=?1",
                        [&key],
                        |r| r.get(0),
                    )
                    .optional()?;
                if current == note {
                    return Ok(());
                }
                if current != before {
                    return Err(reject());
                }
                if let Some(note) = note {
                    let json = serde_json::to_string(&Saved {
                        moment,
                        title,
                        note,
                    })
                    .map_err(|_| reject())?;
                    crate::cache::upsert_setting_json(
                        db,
                        &key,
                        &json,
                        jiff::Timestamp::now().as_second(),
                    )
                    .map_err(|_| reject())?;
                } else {
                    db.execute("DELETE FROM settings WHERE key=?1", [key])?;
                }
                Ok(())
            },
        )
    }
}

// Deserialize only the preview fields, skipping the potentially large JPEG.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Passage {
    id: String,
    kind: String,
    place: Place,
    page_id: Option<String>,
    quote: String,
    note_markdown: String,
}

fn list(db: &Connection, access: Option<Permissions>) -> Result<Vec<Entry>, Error> {
    let view = db.unchecked_transaction()?;
    let mut home = project(&view, true, access.is_some()).map_err(|_| reject())?;
    if let Some(p) = access {
        home.restrict(p);
    }
    let mut labels = if access.is_none_or(|p| p.collections) {
        collections::assignments(&view)?
    } else {
        HashMap::new()
    };
    let sources: HashMap<_, _> = home
        .items
        .iter()
        .map(|i| ((i.kind, i.id.as_str()), i))
        .collect();
    let papers: HashMap<_, _> = home
        .items
        .iter()
        .filter(|i| i.kind == "newspaper" && access.is_none_or(|p| p.progress))
        .map(|i| (reader_service::reading_key(&i.id), i))
        .collect();
    let mut page = view.prepare(
        "SELECT page_number FROM newspaper_pages WHERE job_id=?1 AND id=?2 AND status='completed'",
    )?;
    let mut result = Vec::new();
    let mut stmt = view.prepare(
        "SELECT key,updated_at,value_json FROM settings WHERE
        (key GLOB 'booknote.*' OR key GLOB 'library.reading.*' OR key GLOB 'library.book.*'
        OR key GLOB 'library.moment.*') AND value_json<>'null'",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let updated = row.get(1)?;
        let raw = row.get_ref(2)?.as_str().map_err(|_| reject())?;
        if let Some(book) = annotations::source(&key) {
            if access.is_some_and(|p| !annotations::allowed(book, p)) {
                continue;
            }
            let Some(item) = sources.get(&annotations::parent(book)) else {
                continue;
            };
            let Ok(body) = serde_json::from_str::<Passage>(raw) else {
                continue;
            };
            let mut entry = Entry::new(item, key, updated);
            entry.kind = body.kind;
            entry.annotation = Some(body.id);
            entry.note = body.note_markdown;
            entry.quote = body.quote;
            entry.place = Some(body.place);
            entry.item.target = body.page_id;
            if let Some(id) = &entry.item.target {
                if let Some(number) = page
                    .query_row([&entry.item.id, id], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    entry.location = format!("Page {number}");
                }
            }
            entry.labels = labels
                .remove(&(entry.item.kind.into(), entry.id.clone()))
                .unwrap_or_default();
            result.push(entry);
        } else if key.starts_with("library.moment.") {
            let Ok(saved) = serde_json::from_str::<Saved>(raw) else {
                continue;
            };
            let m = saved.moment;
            if access.is_some_and(|p| !m.allowed(p)) {
                continue;
            }
            let Some(item) = sources.get(&(m.kind.as_str(), m.source.as_str())) else {
                continue;
            };
            let mut entry = Entry::new(item, key, updated);
            entry.item.target = Some(m.track);
            entry.at = Some(m.at);
            entry.note = saved.note;
            entry.location = saved.title;
            result.push(entry);
        } else if access.is_none_or(|p| p.progress) {
            if let Some(id) = key.strip_prefix("library.book.") {
                let Some(item) = sources.get(&("file", id)) else {
                    continue;
                };
                if access.is_some_and(|p| !p.books) {
                    continue;
                }
                #[derive(Deserialize)]
                struct Marks {
                    bookmarks: Vec<Place>,
                }
                let Ok(marks) = serde_json::from_str::<Marks>(raw) else {
                    continue;
                };
                for (i, mark) in marks.bookmarks.into_iter().enumerate() {
                    let mut entry = Entry::new(item, format!("{key}.{i}"), updated);
                    entry.place = Some(mark);
                    result.push(entry);
                }
            } else if let Some(item) = papers.get(&key) {
                #[derive(Deserialize)]
                struct Mark {
                    bookmark: String,
                }
                let Ok(mark) = serde_json::from_str::<Mark>(raw) else {
                    continue;
                };
                let Some(number) = page
                    .query_row([&item.id, &mark.bookmark], |r| r.get::<_, String>(0))
                    .optional()?
                else {
                    continue;
                };
                let mut entry = Entry::new(item, key, updated);
                entry.location = format!("Page {number}");
                entry.item.target = Some(mark.bookmark);
                result.push(entry);
            }
        }
    }
    if access.is_none_or(|p| p.clippings) {
        let mut clips=view.prepare("SELECT id,updated_at,page_number_snapshot,source_job_id,source_page_id,
            CASE WHEN ?1 THEN coalesce(note_markdown,'') ELSE '' END FROM newspaper_clippings WHERE asset_state IN ('ready','missing')")?;
        let mut rows = clips.query(params![access.is_none_or(|p| p.clipping_notes)])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let Some(item) = sources.get(&("clipping", &*id)) else {
                continue;
            };
            let mut entry = Entry::new(item, format!("clip.{id}"), row.get(1)?);
            entry.kind = "clip".into();
            entry.location = format!("Page {}", row.get::<_, String>(2)?);
            entry.note = row.get(5)?;
            entry.labels = labels.remove(&("clipping".into(), id)).unwrap_or_default();
            // Desktop opens the saved crop. Browsers can follow the source
            // only if the original edition independently passed visibility.
            if access.is_some() {
                if let (Some(job), Some(page_id)) = (
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ) {
                    if let Some(paper) = sources.get(&("newspaper", &*job)) {
                        entry.location = format!("{} · {}", entry.item.title, entry.location);
                        entry.item = (**paper).clone();
                        entry.item.target = Some(page_id);
                    }
                }
            }
            result.push(entry);
        }
    }
    result.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    Ok(result)
}

pub(crate) async fn run(
    path: PathBuf,
    writer: DatabaseWriter,
    access: Option<Permissions>,
    change: Option<Change>,
) -> Result<Vec<Entry>, Error> {
    tauri::async_runtime::spawn_blocking(move || {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if let Some(edit) = change {
            edit.save(&db, &writer, access)?;
            return Ok(Vec::new());
        }
        list(&db, access)
    })
    .await
    .map_err(|_| Error::WriterUnavailable)?
}

#[tauri::command]
pub(crate) async fn library_notebook(
    state: tauri::State<'_, LinkVaultState>,
    writer: tauri::State<'_, DatabaseWriter>,
    change: Option<Change>,
) -> Result<Vec<Entry>, String> {
    run(
        state.db_path().to_owned(),
        writer.inner().clone(),
        None,
        change,
    )
    .await
    .map_err(|_| "Couldn’t access this entry. Refresh Notebook and try again.".into())
}
