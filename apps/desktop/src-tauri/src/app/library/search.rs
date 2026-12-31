//! Read-through search. Home stays bounded and no private text is copied to an index.
pub(super) mod files;
use super::{collections, Item, LinkVaultState, Permissions};
use crate::app::{
    library_web::playback::coursera, safe_output_filesystem::validate_output_root_for_read,
};
use regex::{Regex, RegexBuilder};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use unicode_normalization::UnicodeNormalization;

const LIMIT: usize = 48;
// Bound simultaneous file decoders across desktop and remote requests.
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    query: String,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    skip: usize,
}

#[derive(Serialize)]
struct Hit {
    item: Item,
    source: String,
    before: String,
    matched: String,
    after: String,
}

#[derive(Serialize, Default)]
pub(crate) struct Page {
    hits: Vec<Hit>,
    next: Option<[usize; 2]>,
    skipped: usize,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SearchError {
    #[error("Enter up to 12 words or quoted phrases within 160 characters.")]
    Query,
    #[error("Another search is running. Try again shortly.")]
    Busy,
    #[error("Could not search the library.")]
    Unavailable,
}

fn clean(raw: &str) -> String {
    let mut text = String::new();
    let mut space = false;
    for c in raw.nfkc() {
        if c.is_whitespace() || c.is_control() {
            space = true;
            continue;
        }
        if space && !text.is_empty() {
            text.push(' ');
        }
        text.push(c);
        space = false;
    }
    text
}

fn terms(query: &str) -> Result<Vec<Regex>, SearchError> {
    if query.len() > 640 {
        return Err(SearchError::Query);
    }
    let text = clean(query);
    if text.chars().count() > 160 {
        return Err(SearchError::Query);
    }
    let mut words = Vec::new();
    for (i, part) in text.split('"').enumerate() {
        if i % 2 == 0 {
            words.extend(part.split_whitespace());
        } else if !part.trim().is_empty() {
            words.push(part.trim());
        }
    }
    if words.is_empty() || words.len() > 12 {
        return Err(SearchError::Query);
    }
    words
        .into_iter()
        .map(|part| {
            RegexBuilder::new(&regex::escape(part))
                .case_insensitive(true)
                .build()
                .map_err(|_| SearchError::Query)
        })
        .collect()
}

struct Scan<'a> {
    terms: &'a [Regex],
    page: &'a mut Page,
    item: &'a Item,
    skip: usize,
    found: usize,
}

impl Scan<'_> {
    // One excerpt per matching document. A title can supply context for a
    // second term, but a title hit alone never duplicates every lesson.
    fn add(&mut self, source: &str, text: &str, target: Option<&str>) -> bool {
        let text = clean(text);
        let mut first = None;
        for term in self.terms {
            if let Some(m) = term.find(&text) {
                first = first.or(Some(m));
            } else if !term.is_match(&self.item.title)
                && !self.item.title_zh.as_ref().is_some_and(|name| term.is_match(name))
            {
                return true;
            }
        }
        let Some(m) = first else { return true };
        self.found += 1;
        if self.found <= self.skip {
            return true;
        }
        let left = &text[..m.start()];
        let right = &text[m.end()..];
        let before = left.char_indices().rev().nth(64).map_or_else(
            || left.to_owned(),
            |(i, c)| format!("…{}", &left[i + c.len_utf8()..]),
        );
        let after = right
            .char_indices()
            .nth(110)
            .map_or_else(|| right.to_owned(), |(i, _)| format!("{}…", &right[..i]));
        let mut item = self.item.clone();
        if let Some(id) = target {
            item.target = Some(id.to_owned());
        }
        self.page.hits.push(Hit {
            item,
            source: source.chars().take(120).collect(),
            before,
            matched: m.as_str().to_owned(),
            after,
        });
        self.page.hits.len() < LIMIT
    }

    fn linkedin(&mut self, db: &Connection) -> rusqlite::Result<()> {
        let id = &self.item.id;
        // Use only display fields, never the cached payload itself or source URLs.
        let mut lessons = db.prepare_cached(
            "SELECT c.value->>'title',v.value->>'title',v.value->>'slug'
            FROM course_cache,json_each(payload_json,'$.chapters') c,json_each(c.value,'$.videos') v
            WHERE course_slug=?1 AND json_valid(payload_json) ORDER BY c.key,v.key",
        )?;
        let mut rows = lessons.query([id])?;
        while let Some(row) = rows.next()? {
            let chapter = row.get::<_, Option<String>>(0)?.unwrap_or_default();
            let title = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let slug = row.get::<_, Option<String>>(2)?;
            if !self.add("Lesson", &format!("{chapter} · {title}"), slug.as_deref()) {
                return Ok(());
            }
        }
        let artifacts = {
            let mut stmt=db.prepare_cached("SELECT DISTINCT j.output_dir,a.path,a.size_bytes,v.video_slug
                FROM jobs j JOIN artifacts a ON a.job_id=j.id
                LEFT JOIN linkedin_video_files v ON v.job_id=j.id AND v.course_slug=j.course_slug
                AND v.artifact_id=replace(replace(a.id,'-subtitle-','-video-'),'-quiz-','-video-')
                WHERE j.course_slug=?1 AND j.status='completed' AND a.status='completed'
                AND a.artifact_type IN ('subtitle','quiz','study_guide','exercise_file') ORDER BY a.path")?;
            let list = stmt.query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<u64>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            list.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (folder, file, len, lesson) in artifacts {
            let path = Path::new(&file);
            if !files::supported(path) {
                continue;
            }
            let text = validate_output_root_for_read(Path::new(&folder))
                .ok()
                .and_then(|root| files::read(&root, path, len));
            let Some(text) = text else {
                self.page.skipped += 1;
                continue;
            };
            let label = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Course material");
            if !self.add(label, &text, lesson.as_deref()) {
                break;
            }
        }
        Ok(())
    }

    fn body(&mut self, db: &Connection, access: Option<Permissions>) -> rusqlite::Result<()> {
        let web = access.is_some();
        let id = &self.item.id;
        match self.item.kind {
            "file" | "newspaper" if super::annotations::source(id).is_some() => {
                let text:String=db.query_row("SELECT json_extract(value_json,'$.quote')||' '||json_extract(value_json,'$.noteMarkdown') FROM settings WHERE key=?1",[id],|r|r.get(0))?;
                self.add(
                    if self.item.kind == "file" {
                        "Book annotation"
                    } else {
                        "Newspaper annotation"
                    },
                    &text,
                    None,
                );
            }
            "file" => {
                let mut recognized = false;
                if self.item.file_type == Some("pdf") && access.is_none_or(|p| p.books) {
                    if let Ok(digest) = super::ocr::pdf_digest(db, id, web) {
                        let mut stmt = db.prepare_cached(
                            "SELECT page,text FROM library_ocr WHERE source=?1 ORDER BY page",
                        )?;
                        let mut rows = stmt.query([digest])?;
                        while let Some(row) = rows.next()? {
                            let page: u32 = row.get(0)?;
                            recognized = true;
                            if !self.add(
                                &format!("OCR · Page {page}"),
                                &row.get::<_, String>(1)?,
                                Some(&format!("ocr:{page}")),
                            ) {
                                return Ok(());
                            }
                        }
                    }
                }
                if let Some(text) = super::discovery::text(db, id, web) {
                    self.add("File contents", &text, None);
                } else if !recognized {
                    self.page.skipped += 1;
                }
            }
            "newspaper" => {
                let mut stmt=db.prepare_cached("SELECT p.id,p.page_number,coalesce(p.section_name,''),j.edition_code,o.text
                    FROM newspaper_pages p JOIN newspaper_jobs j ON j.id=p.job_id
                    LEFT JOIN library_ocr o ON o.source='page:'||p.id AND o.page=0 AND o.version=p.media_version
                    WHERE j.id=?1 AND j.dismissed=0 AND p.status='completed' ORDER BY p.page_number")?;
                let mut rows = stmt.query([id])?;
                let mut first = true;
                while let Some(row) = rows.next()? {
                    if first && !self.add("Edition", &row.get::<_, String>(3)?, None) {
                        break;
                    }
                    first = false;
                    let number: String = row.get(1)?;
                    let section: String = row.get(2)?;
                    if !self.add(
                        "Page",
                        &format!("{number} {section}"),
                        Some(&row.get::<_, String>(0)?),
                    ) {
                        break;
                    }
                    if let Some(text) = row.get::<_, Option<String>>(4)? {
                        let page: String = row.get(0)?;
                        if !self.add(
                            &format!("OCR · Page {number}"),
                            &text,
                            Some(&format!("ocr:{page}")),
                        ) {
                            break;
                        }
                    }
                }
            }
            "clipping" => {
                let mut stmt=db.prepare_cached("SELECT edition_name_snapshot,page_number_snapshot,note_markdown FROM newspaper_clippings WHERE id=?1 AND asset_state IN ('ready','missing')")?;
                let mut rows = stmt.query([id])?;
                if let Some(row) = rows.next()? {
                    let note: String = row.get(2)?;
                    let label = format!(
                        "{} · {}",
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?
                    );
                    self.add("Clipping note", &format!("{label} {note}"), None);
                }
            }
            "linkedin" => self.linkedin(db)?,
            "youtube" => {
                let skipped = crate::youtube::playback::visit_search_text(
                    db,
                    id,
                    |title, track, captions| {
                        if captions.is_empty() {
                            title == self.item.title || self.add("Video", title, Some(track))
                        } else {
                            self.add(
                                &format!("Captions · {title}"),
                                &files::captions(captions),
                                Some(track),
                            )
                        }
                    },
                )
                .unwrap_or(1);
                self.page.skipped += skipped;
            }
            "coursera" => {
                let visited = coursera::visit_lessons(db, id, |lesson, track, folder, names| {
                    if !self.add("Lesson", lesson, track) {
                        return false;
                    }
                    let Ok(root) = validate_output_root_for_read(folder) else {
                        self.page.skipped += 1;
                        return true;
                    };
                    for name in names {
                        let path = folder.join(name);
                        if !files::supported(&path) {
                            continue;
                        }
                        let Some(text) = files::read(&root, &path, None) else {
                            self.page.skipped += 1;
                            continue;
                        };
                        if !self.add(&format!("{lesson} · {name}"), &text, track) {
                            return false;
                        }
                    }
                    true
                });
                if visited.is_err() {
                    self.page.skipped += 1;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn search(
    db: &Connection,
    request: Request,
    access: Option<Permissions>,
) -> Result<Page, SearchError> {
    let patterns = terms(&request.query)?;
    let bodies = access.is_none_or(|p| p.search_content);
    let items = collections::search_items(db, access).map_err(|_| SearchError::Unavailable)?;
    let mut page = Page::default();
    let started = Instant::now();
    for (i, (item, labels)) in items.into_iter().enumerate().skip(request.offset) {
        if i > request.offset && started.elapsed() >= Duration::from_secs(3) {
            page.next = Some([i, 0]);
            break;
        }
        let mut scan = Scan {
            item: &item,
            terms: &patterns,
            page: &mut page,
            found: 0,
            skip: if i == request.offset { request.skip } else { 0 },
        };
        let title = format!("{} {} {}", item.title, item.issue.as_deref().unwrap_or(""),
            item.title_zh.as_deref().unwrap_or(""));
        if scan.add("Title", &title, None)
            && scan.add("Tags and collections", &labels.join(" · "), None)
            && bodies
            && scan.body(db, access).is_err()
        {
            scan.page.skipped += 1;
        }
        if scan.page.hits.len() >= LIMIT {
            scan.page.next = Some([i, scan.found]);
            break;
        }
    }
    Ok(page)
}

pub(crate) async fn run(
    path: PathBuf,
    request: Request,
    access: Option<Permissions>,
) -> Result<Page, SearchError> {
    let slot = SLOTS.try_acquire().map_err(|_| SearchError::Busy)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| SearchError::Unavailable)?;
        search(&db, request, access)
    })
    .await
    .map_err(|_| SearchError::Unavailable)?
}

#[tauri::command]
pub(crate) async fn search_library(
    state: tauri::State<'_, LinkVaultState>,
    request: Request,
) -> Result<Page, String> {
    run(state.db_path().to_owned(), request, None)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_catalog_literal_phrases_pagination_and_permissions() {
        let db = Connection::open_in_memory().unwrap();
        crate::cache::initialize(&db).unwrap();
        db.execute_batch(r#"WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<61)
            INSERT INTO workflow_runs(id, workflow_type, provider, state, request_json, output_root, created_at, updated_at)
            SELECT 'video'||n,'youtube_download','youtube','succeeded',
                '{"workItems":[{"title":"Ａrchive 萬年   design %.*","sourceUrl":"private-url"}]}','private-path',n,n FROM seq;
            INSERT INTO library_labels(media,item_id,kind,name) VALUES('youtube','video1','tag','HiddenLabel');"#).unwrap();
        let find = |query: &str, [offset, skip]: [usize; 2], access| {
            search(
                &db,
                Request {
                    query: query.to_owned(),
                    offset,
                    skip,
                },
                Some(access),
            )
            .unwrap()
        };
        let access = Permissions {
            videos: true,
            ..Default::default()
        };
        let phrase = r#"%.* archive "萬年 design""#;
        let first = find(phrase, [0, 0], access);
        assert_eq!(first.hits.len(), LIMIT);
        let last = find(phrase, first.next.unwrap(), access);
        assert_eq!(last.hits.len(), 61 - LIMIT);
        assert!(last.next.is_none());
        assert_ne!(first.hits.last().unwrap().item.id, last.hits[0].item.id);
        assert!(find("Archive", [0, 0], Permissions::default())
            .hits
            .is_empty());
        assert!(find("private-url", [0, 0], access).hits.is_empty());
        assert!(find("HiddenLabel", [0, 0], access).hits.is_empty());
        assert_eq!(
            find(
                "HiddenLabel",
                [0, 0],
                Permissions {
                    collections: true,
                    ..access
                }
            )
            .hits
            .len(),
            1
        );
        assert!(find("\"Archive design\"", [0, 0], access).hits.is_empty());
        assert!(terms("  \"\" ").is_err());
        assert!(terms(&"a ".repeat(13)).is_err());
        assert!(terms(&"a".repeat(161)).is_err());
    }
}
