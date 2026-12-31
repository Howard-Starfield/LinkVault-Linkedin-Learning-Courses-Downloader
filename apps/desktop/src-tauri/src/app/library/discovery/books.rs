//! Book files are read via the existing discovery capability. Reading places
//! belong to the logical item so changing the preferred copy keeps the user's place.
use super::{reject, resolve_id, verified, verified_bytes, DatabaseWriter, Error, LinkVaultState};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{io::Cursor, path::Path};

const MIB: u64 = 1024 * 1024;
const MAX_UNITS: u32 = 100_000;
const MAX_MARKS: usize = 512;
static LOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(super) fn format(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some("pdf"),
        "epub" => Some("epub"),
        "mobi" => Some("mobi"),
        "azw3" => Some("azw3"),
        _ => None,
    }
}

fn check_epub(bytes: &[u8]) -> Option<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    if archive.len() > 8192 {
        return None;
    }
    let mut remaining = 192 * MIB;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).ok()?;
        let name = entry.name().ok()?;
        if name.contains(['\\', ':', '\0'])
            || !crate::security::is_safe_relative_archive_path(Path::new(name.as_ref()))
            || entry.encrypted()
            || entry.size() > 16 * MIB
        {
            return None;
        }
        remaining = remaining.checked_sub(entry.size())?;
    }
    archive.by_name("META-INF/container.xml").ok()?;
    Some(())
}

fn readable(kind: &str, bytes: &[u8]) -> Option<()> {
    match kind {
        "epub" => check_epub(bytes),
        "pdf" => bytes
            .get(..bytes.len().min(1024))?
            .windows(5)
            .any(|s| s == b"%PDF-")
            .then_some(()),
        "mobi" | "azw3" => {
            // PalmDB record zero contains the PalmDOC encryption flag.
            let first = u32::from_be_bytes(bytes.get(78..82)?.try_into().ok()?) as usize;
            let header = bytes.get(first..)?;
            (bytes.get(60..68)? == b"BOOKMOBI"
                && header.get(12..14)? == [0, 0]
                && header.get(16..20)? == b"MOBI"
                && u32::from_be_bytes(header.get(4..8)?.try_into().ok()?) <= 64 * 1024 * 1024)
                .then_some(())
        }
        _ => None,
    }
}

fn read(db: &Connection, id: &str, web: bool) -> Option<Vec<u8>> {
    let file = verified(db, resolve_id(db, id, web).ok()?).ok()?;
    let kind = format(&file.path)?;
    let bytes = verified_bytes(file, if kind == "pdf" { 128 * MIB } else { 64 * MIB })?;
    readable(kind, &bytes)?;
    Some(bytes)
}

pub(crate) async fn load(path: std::path::PathBuf, id: String, web: bool) -> Option<Vec<u8>> {
    let slot = LOADS.try_acquire().ok()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        read(&db, &id, web)
    })
    .await
    .ok()
    .flatten()
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(crate) struct Place {
    // Page or spine section (one-based), paragraph and millionths through it.
    pub(in crate::app::library) position: u32,
    block: u32,
    offset: u32,
}

#[derive(Serialize, Deserialize)]
struct Offer {
    event: String,
    place: Place,
}

#[derive(Serialize, Deserialize, Default)]
struct Places {
    last: Option<Place>,
    furthest: Option<Place>,
    total: u32,
    revision: u64,
    bookmarks: Vec<Place>,
    #[serde(default)]
    offer: Option<Offer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    events: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct Reply {
    #[serde(flatten)]
    places: Places,
    conflict: bool,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Edit {
    Progress {
        place: Place,
        total: u32,
        revision: u64,
    },
    Merge {
        event: String,
        revision: u64,
        total: u32,
        last: Option<Place>,
        furthest: Option<Place>,
        add: Vec<Place>,
        remove: Vec<Place>,
    },
    Resolve {
        event: String,
        accept: bool,
    },
    Bookmark {
        place: Place,
        add: bool,
    },
}

pub(in crate::app::library) fn check(db: &Connection, id: &str, web: bool) -> Result<(), Error> {
    let copy = resolve_id(db, id, web)?;
    let name: String = db.query_row("SELECT name FROM library_files WHERE id=?1", [copy], |r| {
        r.get(0)
    })?;
    format(Path::new(&name)).ok_or_else(|| reject("Book unavailable."))?;
    Ok(())
}

fn saved(db: &Connection, key: &str) -> Result<Places, Error> {
    let row =
        crate::cache::get_setting(db, key).map_err(|_| reject("Cannot read book progress."))?;
    row.map_or_else(
        || Ok(Places::default()),
        |r| serde_json::from_str(&r.value_json).map_err(|_| reject("Cannot read book progress.")),
    )
}

pub(in crate::app::library) fn valid(place: Place) -> bool {
    (1..=MAX_UNITS).contains(&place.position)
        && place.block <= MAX_UNITS
        && place.offset <= 1_000_000
}

impl Places {
    fn reply(mut self, conflict: bool) -> Reply {
        self.events.clear();
        Reply {
            places: self,
            conflict,
        }
    }

    fn mark(&mut self, place: Place, add: bool) -> Result<bool, Error> {
        if !valid(place) {
            return Err(reject("Invalid bookmark."));
        }
        match (add, self.bookmarks.binary_search(&place)) {
            (true, Err(i)) if self.bookmarks.len() < MAX_MARKS => self.bookmarks.insert(i, place),
            (true, Err(_)) => return Err(reject("Bookmark limit reached.")),
            (false, Ok(i)) => {
                self.bookmarks.remove(i);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn progress(&mut self, place: Place, total: u32, revision: u64) -> Result<bool, Error> {
        if !valid(place) || total < place.position || total > MAX_UNITS {
            return Err(reject("Invalid reading position."));
        }
        self.furthest = self.furthest.max(Some(place));
        let conflict = revision != self.revision && self.last != Some(place);
        if !conflict && self.last != Some(place) {
            self.last = Some(place);
            self.total = total;
            self.revision = self.revision.saturating_add(1);
        }
        Ok(conflict)
    }
}

fn update(db: &Connection, key: &str, edit: Edit) -> Result<Reply, Error> {
    let mut p = saved(db, key)?;
    let mut conflict = false;
    match edit {
        Edit::Progress {
            place,
            total,
            revision,
        } => {
            let old = (p.furthest, p.revision);
            conflict = p.progress(place, total, revision)?;
            if old == (p.furthest, p.revision) {
                return Ok(p.reply(conflict));
            }
        }
        Edit::Bookmark { place, add } => {
            if !p.mark(place, add)? {
                return Ok(p.reply(false));
            }
        }
        Edit::Merge {
            event,
            revision,
            total,
            last,
            furthest,
            add,
            remove,
        } => {
            // Retry a lost acknowledgement without replaying a bookmark the PC
            // has since deleted, or reopening an already resolved conflict.
            if p.events.contains(&event) {
                return Ok(p.reply(false));
            }
            if event.len() != 36
                || !event.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                || add.len() > MAX_MARKS
                || remove.len() > MAX_MARKS
                || total > MAX_UNITS
                || furthest.is_some_and(|f| !valid(f) || f.position > total)
            {
                return Err(reject("Invalid offline reading changes."));
            }
            for place in remove {
                p.mark(place, false)?;
            }
            for place in add {
                p.mark(place, true)?;
            }
            p.furthest = p.furthest.max(furthest);
            if let Some(place) = last {
                if p.progress(place, total, revision)? {
                    p.offer = Some(Offer {
                        event: event.clone(),
                        place,
                    });
                }
            }
            p.events.insert(0, event);
            p.events.truncate(16);
        }
        Edit::Resolve { event, accept } => {
            let Some(offer) = p.offer.take() else {
                return Ok(p.reply(false));
            };
            if offer.event != event {
                p.offer = Some(offer);
                return Ok(p.reply(false));
            }
            if accept {
                p.progress(offer.place, p.total.max(offer.place.position), p.revision)?;
            }
        }
    }
    let json = serde_json::to_string(&p).map_err(|_| reject("Could not save reading places."))?;
    crate::cache::upsert_setting_json(db, key, &json, jiff::Timestamp::now().as_second())
        .map_err(|_| reject("Could not save reading places."))?;
    Ok(p.reply(conflict))
}

pub(crate) fn places(
    path: &Path,
    writer: &DatabaseWriter,
    id: String,
    web: bool,
    edit: Option<Edit>,
) -> Result<Reply, Error> {
    let key = format!("library.book.{id}");
    if let Some(edit) = edit {
        return writer.execute_grouped(
            super::DatabaseWriteContext {
                operation: "book_places",
                provider: super::DatabaseProvider::App,
                workflow_id: None,
            },
            move |db| {
                check(db, &id, web)?;
                update(db, &key, edit)
            },
        );
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check(&db, &id, web)?;
    Ok(saved(&db, &key)?.reply(false))
}

#[tauri::command]
pub(crate) async fn open_library_book(
    state: tauri::State<'_, LinkVaultState>,
    id: String,
) -> Result<tauri::ipc::Response, String> {
    load(state.db_path().to_owned(), id, false)
        .await
        .map(tauri::ipc::Response::new)
        .ok_or_else(|| "Could not open the selected book.".into())
}

#[tauri::command]
pub(crate) async fn book_places(
    state: tauri::State<'_, LinkVaultState>,
    writer: tauri::State<'_, DatabaseWriter>,
    id: String,
    edit: Option<Edit>,
) -> Result<Reply, String> {
    let path = state.db_path().to_owned();
    let writer = writer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || places(&path, &writer, id, false, edit))
        .await
        .map_err(|_| "Cannot access reading places.")?
        .map_err(|_| "Cannot access reading places.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconnect_keeps_pc_resume_and_merges_offline_changes_once() {
        let db = Connection::open_in_memory().unwrap();
        crate::cache::initialize(&db).unwrap();
        let key = "library.book.offline";
        let page = |position| Place {
            position,
            block: 2,
            offset: 500_000,
        };
        let event = "01234567-89ab-cdef-0123-456789abcdef";
        let send = |edit| update(&db, key, edit).unwrap().places;
        let mark = |n, add| {
            send(Edit::Bookmark {
                place: page(n),
                add,
            })
        };
        let merge = || {
            send(Edit::Merge {
                event: event.into(),
                last: Some(page(8)),
                furthest: Some(page(29)),
                revision: 0,
                total: 30,
                add: vec![page(8)],
                remove: vec![page(5)],
            })
        };
        mark(5, true);
        mark(12, true);
        send(Edit::Progress {
            place: page(25),
            total: 30,
            revision: 0,
        });
        let p = merge();
        assert_eq!(p.last, Some(page(25)));
        assert_eq!(p.furthest, Some(page(29)));
        assert_eq!(p.offer.unwrap().place, page(8));
        assert_eq!(p.bookmarks, vec![page(8), page(12)]);
        assert!(send(Edit::Resolve {
            event: "old".into(),
            accept: true
        })
        .offer
        .is_some());
        send(Edit::Resolve {
            event: event.into(),
            accept: true,
        });
        mark(8, false);
        let retry = merge();
        assert!(retry.offer.is_none());
        assert_eq!(retry.last, Some(page(8)));
        assert_eq!(retry.furthest, Some(page(29)));
        assert_eq!(retry.bookmarks, vec![page(12)]);
        assert!(update(
            &db,
            key,
            Edit::Merge {
                event: "22222222-89ab-cdef-0123-456789abcdef".into(),
                revision: 2,
                total: 30,
                last: Some(page(31)),
                furthest: None,
                add: vec![],
                remove: vec![page(12)]
            }
        )
        .is_err());
        assert_eq!(saved(&db, key).unwrap().bookmarks, vec![page(12)]);
    }

    #[test]
    fn stale_saves_preserve_resume_and_bookmarks_merge_independently() {
        let db = Connection::open_in_memory().unwrap();
        crate::cache::initialize(&db).unwrap();
        let key = "library.book.sample";
        let point = |position| Place {
            position,
            block: 3,
            offset: 75000,
        };
        let save = |position, revision| {
            update(
                &db,
                key,
                Edit::Progress {
                    place: point(position),
                    revision,
                    total: 30,
                },
            )
            .unwrap()
        };
        let mark = |position, add| {
            update(
                &db,
                key,
                Edit::Bookmark {
                    place: point(position),
                    add,
                },
            )
            .unwrap()
        };
        assert!(mark(7, true).places.last.is_none());
        let first = save(15, 0);
        assert!(!first.conflict);
        assert_eq!(first.places.revision, 1);
        let stale = save(23, 0);
        assert!(stale.conflict);
        assert_eq!(stale.places.last, Some(point(15)));
        assert_eq!(stale.places.furthest, Some(point(23)));
        mark(4, true);
        assert_eq!(mark(4, true).places.bookmarks, vec![point(4), point(7)]);
        assert_eq!(mark(7, false).places.revision, 1);
        assert_eq!(save(5, 1).places.last, Some(point(5)));
        assert_eq!(saved(&db, key).unwrap().furthest, Some(point(23)));
        assert!(update(
            &db,
            key,
            Edit::Progress {
                place: point(31),
                revision: 2,
                total: 30
            }
        )
        .is_err());
        assert!(update(
            &db,
            key,
            Edit::Bookmark {
                place: point(0),
                add: true
            }
        )
        .is_err());
        assert_eq!(saved(&db, key).unwrap().bookmarks, vec![point(4)]);
    }

    #[test]
    fn rejects_bad_containers_and_unsafe_archive_paths() {
        use std::io::Write;
        for kind in ["pdf", "epub", "mobi", "azw3"] {
            assert!(readable(kind, b"not a book").is_none());
        }
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in ["META-INF/container.xml", "../outside.xhtml"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"unsafe").unwrap();
        }
        assert!(check_epub(&zip.finish().unwrap().into_inner()).is_none());
    }
}
