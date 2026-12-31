//! The reader runs recognition locally. Only bounded plain text crosses IPC.
//! Recheck the catalog identity on every read and inside the write transaction.
use super::{
    discovery, DatabaseProvider, DatabaseWriteContext, DatabaseWriteError as Error, DatabaseWriter,
    LinkVaultState, Permissions,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Source {
    Pdf {
        id: String,
        digest: String,
        page: u32,
    },
    Newspaper {
        id: String,
        page_id: String,
        version: i64,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transcript {
    language: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    source: Source,
    save: Option<Transcript>,
}

fn reject() -> Error {
    Error::Rejected("Page unavailable or OCR data invalid.".into())
}

pub(super) fn pdf_digest(db: &Connection, id: &str, web: bool) -> Result<String, Error> {
    let file = discovery::resolve_id(db, id, web)?;
    db.query_row(
        "SELECT digest FROM library_files WHERE id=?1 AND lower(substr(name,-4))='.pdf'",
        [file],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(reject)
}

impl Request {
    pub(crate) fn allowed(&self, p: Permissions) -> bool {
        p.search_content
            && (self.save.is_none() || p.save_ocr)
            && match self.source {
                Source::Pdf { .. } => p.books && p.files,
                Source::Newspaper { .. } => p.newspapers,
            }
    }

    fn access(self, db: &Connection, web: bool) -> Result<Option<Transcript>, Error> {
        let (source, page, version) = match self.source {
            Source::Pdf { id, digest, page } => {
                if !(1..=100_000).contains(&page) || pdf_digest(db, &id, web)? != digest {
                    return Err(reject());
                }
                (digest, page, 0)
            }
            Source::Newspaper {
                id,
                page_id,
                version,
            } => {
                if !db
                    .prepare_cached(
                        "SELECT 1 FROM newspaper_pages p JOIN newspaper_jobs j ON j.id=p.job_id
                    WHERE p.job_id=?1 AND p.id=?2 AND p.media_version=?3 AND p.status='completed'
                    AND j.dismissed=0 AND j.status IN ('completed','partial')",
                    )?
                    .exists(params![id, page_id, version])?
                {
                    return Err(reject());
                }
                (format!("page:{page_id}"), 0, version)
            }
        };
        if let Some(Transcript { language, text }) = self.save {
            if !matches!(language.as_str(), "eng" | "chi_tra" | "chi_sim")
                || text.len() > 96 * 1024
                || text.contains('\0')
                || text.trim().is_empty()
            {
                return Err(reject());
            }
            db.execute("INSERT INTO library_ocr(source,page,version,language,text) VALUES(?1,?2,?3,?4,?5)
                ON CONFLICT(source,page) DO UPDATE SET version=excluded.version, language=excluded.language, text=excluded.text
                WHERE version<>excluded.version OR language<>excluded.language OR text<>excluded.text",
                params![source,page,version,language,text])?;
            Ok(None)
        } else {
            Ok(db.query_row("SELECT language,text FROM library_ocr WHERE source=?1 AND page=?2 AND version=?3",
                params![source,page,version], |r| Ok(Transcript { language:r.get(0)?,text:r.get(1)? })).optional()?)
        }
    }
}

pub(crate) async fn run(
    path: PathBuf,
    writer: DatabaseWriter,
    request: Request,
    web: bool,
) -> Result<Option<Transcript>, Error> {
    tauri::async_runtime::spawn_blocking(move || {
        if request.save.is_some() {
            writer.execute_grouped(
                DatabaseWriteContext {
                    operation: "library_ocr",
                    provider: DatabaseProvider::App,
                    workflow_id: None,
                },
                move |db| request.access(db, web),
            )
        } else {
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let view = db.unchecked_transaction()?;
            request.access(&view, web)
        }
    })
    .await
    .map_err(|_| Error::WriterUnavailable)?
}

#[tauri::command]
pub(crate) async fn library_ocr(
    state: tauri::State<'_, LinkVaultState>,
    writer: tauri::State<'_, DatabaseWriter>,
    request: Request,
) -> Result<Option<Transcript>, String> {
    run(
        state.db_path().to_owned(),
        writer.inner().clone(),
        request,
        false,
    )
    .await
    .map_err(|_| "Could not access recognized text. Refresh the reader and check the page.".into())
}
