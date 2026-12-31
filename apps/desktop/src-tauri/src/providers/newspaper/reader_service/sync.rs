//! Compare the last acknowledged position inside the same writer transaction
//! that records coverage. Device clocks never decide which position wins.
use super::*;
use crate::app::database_writer::DatabaseWriteError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Base {
    last_page_id: String,
    updated_at: i64,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Change {
    Merge {
        event_id: String,
        base: Option<Base>,
        visited: Vec<String>,
        bookmark: Option<String>,
    },
    Resolve {
        event_id: String,
        accept: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    event_id: String,
    device: String,
    page_id: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Places {
    bookmark: Option<String>,
    offer: Option<Offer>,
    receipts: Vec<String>,
}

pub(crate) fn key(job: &str) -> String {
    format!("library.reading.{:x}", Sha256::digest(job.as_bytes()))
}

fn places(db: &Connection, job: &str) -> Result<Places, String> {
    match crate::cache::get_setting(db, &key(job)).map_err(|e| e.to_string())? {
        Some(row) => serde_json::from_str(&row.value_json).map_err(|e| e.to_string()),
        None => Ok(Places::default()),
    }
}

pub(crate) fn load_reading(db_path: &Path, job: &str) -> Result<serde_json::Value, String> {
    let db = crate::cache::open_runtime(db_path).map_err(|e| e.to_string())?;
    reading_state(&db, job)
}

pub(crate) fn reading_state(db: &Connection, job: &str) -> Result<serde_json::Value, String> {
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    let saved = places(&tx, job)?;
    snapshot(&tx, job, &saved)
}

fn snapshot(db: &Connection, job: &str, saved: &Places) -> Result<serde_json::Value, String> {
    let progress = progress_for_job(db, job).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({"progress":progress, "bookmark":saved.bookmark, "offer":saved.offer}))
}

pub(crate) fn update_reading(
    writer: &DatabaseWriter,
    job: String,
    change: Change,
    device: String,
) -> Result<serde_json::Value, String> {
    writer
        .execute_grouped(
            DatabaseWriteContext {
                operation: "sync_newspaper_reading",
                provider: DatabaseProvider::Newspaper,
                workflow_id: Some(job.clone()),
            },
            move |db| apply(db, &job, change, device),
        )
        .map_err(|e| e.to_string())
}

fn apply(
    db: &Connection,
    job: &str,
    change: Change,
    device: String,
) -> Result<serde_json::Value, DatabaseWriteError> {
    use DatabaseWriteError::Rejected;
    require_visible(db, job).map_err(Rejected)?;
    let mut saved = places(db, job).map_err(Rejected)?;
    let now = jiff::Timestamp::now().as_second();
    let save = |page: &str| {
        save_progress_with_connection(db, job, page, now).map_err(|e| Rejected(e.to_string()))
    };
    match change {
        Change::Merge {
            event_id,
            base,
            visited,
            bookmark,
        } => {
            if saved.receipts.contains(&event_id) {
                return snapshot(db, job, &saved).map_err(Rejected);
            }
            if event_id.is_empty() || event_id.len() > 64 || visited.len() > 1024 {
                return Err(Rejected("Invalid reading update".into()));
            }
            if let Some(page) = bookmark {
                if !page.is_empty() {
                    db.query_row("SELECT 1 FROM newspaper_pages WHERE job_id=?1 AND id=?2 AND status='completed'",
                            params![job, page], |_| Ok(()))?;
                }
                saved.bookmark = (!page.is_empty()).then_some(page);
            }
            if let Some((last, other)) = visited.split_last() {
                let current = progress_for_job(db, job)?;
                let matches = current.as_ref().map(|p| (&p.last_page_id, p.updated_at))
                    == base.as_ref().map(|b| (&b.last_page_id, b.updated_at));
                let conflict =
                    !matches && current.as_ref().is_some_and(|p| &p.last_page_id != last);
                let mut furthest = 0;
                for page in if conflict { &visited[..] } else { other } {
                    furthest = furthest
                        .max(mark_read(db, job, page, now).map_err(|e| Rejected(e.to_string()))?);
                }
                if conflict {
                    saved.offer = Some(Offer {
                        event_id: event_id.clone(),
                        device,
                        page_id: last.clone(),
                    });
                } else {
                    save(last)?;
                }
                if furthest > 0 {
                    db.execute(
                        "UPDATE newspaper_reading_progress SET furthest_page_index=?2
                            WHERE job_id=?1 AND furthest_page_index < ?2",
                        params![job, furthest],
                    )?;
                }
            }
            // A lost reply can be replayed after another device has moved on.
            saved.receipts.push(event_id);
            if saved.receipts.len() > 16 {
                saved.receipts.remove(0);
            }
        }
        Change::Resolve { event_id, accept } => {
            if let Some(offer) = saved.offer.as_ref().filter(|o| o.event_id == event_id) {
                if accept {
                    save(&offer.page_id)?;
                }
                saved.offer = None;
            }
        }
    }
    let json = serde_json::to_string(&saved).map_err(|e| Rejected(e.to_string()))?;
    crate::cache::upsert_setting_json(db, &key(job), &json, now)
        .map_err(|e| Rejected(e.to_string()))?;
    snapshot(db, job, &saved).map_err(Rejected)
}
