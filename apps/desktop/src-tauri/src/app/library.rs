//! A bounded, read-only projection of the local library. Jobs, files and
//! playback remain provider-owned. Never return native paths or job payloads.
use super::database::{get_setting, upsert_setting_json};
use super::database_diagnostics::DatabaseProvider;
use super::database_writer::{DatabaseWriteContext, DatabaseWriteError, DatabaseWriter};
use super::library_web::network::Permissions;
use crate::providers::linkedin::commands::LinkVaultState;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

pub(crate) mod annotations;
pub(crate) mod collections;
pub(crate) mod discovery;
pub(crate) mod notebook;
pub(crate) mod ocr;
pub(crate) mod search;

const LAYOUT: &str = "library.home.sections";
const PAPER_DAYS: &str = "library.home.newspaperDays";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Section {
    Newspapers,
    Continue,
    Recent,
    Courses,
    Videos,
    Collections,
}

fn valid(sections: &[Section]) -> bool {
    !sections.is_empty()
        && sections.len() <= 6
        && sections
            .iter()
            .enumerate()
            .all(|(i, s)| !sections[..i].contains(s))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Home {
    sections: Option<Vec<Section>>,
    newspaper_days: u8,
    items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<Permissions>,
}

impl Home {
    pub(super) fn restrict(&mut self, access: Permissions) {
        self.permissions = Some(access);
        self.items.retain_mut(|item| {
            item.target = None;
            if !access.progress {
                item.position = None;
                item.resumed = None;
            }
            visible(item.kind, access)
        });
    }
}

fn visible(kind: &str, access: Permissions) -> bool {
    match kind {
        "newspaper" => access.newspapers,
        "linkedin" | "coursera" => access.courses,
        "youtube" => access.videos,
        "clipping" => access.clippings,
        "file" => access.files,
        _ => false,
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    kind: &'static str,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title_zh: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_type: Option<&'static str>,
    added: i64,
    // Positions and totals are page numbers or playback seconds.
    resumed: Option<i64>,
    position: Option<u32>,
    total: Option<u32>,
    issue: Option<String>,
    partial: bool,
    target: Option<String>,
}

fn snapshot(db: &Connection, web: bool) -> Result<Home, Box<dyn std::error::Error>> {
    let view = db.unchecked_transaction()?;
    let home = project(&view, false, web)?;
    view.commit()?;
    Ok(home)
}

// Collections load on demand and include items beyond Home’s recent shelves.
fn project(view: &Connection, all: bool, web: bool) -> Result<Home, Box<dyn std::error::Error>> {
    let sections = get_setting(view, LAYOUT)?
        .and_then(|row| serde_json::from_str::<Vec<Section>>(&row.value_json).ok())
        .filter(|layout| valid(layout));
    let newspaper_days = get_setting(view, PAPER_DAYS)?
        .and_then(|row| serde_json::from_str::<u8>(&row.value_json).ok())
        .filter(|&days| days <= 3)
        .unwrap_or(3);
    let mut items = Vec::new();
    let mut read = |kind, query: &str| -> rusqlite::Result<()> {
        let mut stmt = view.prepare(query)?;
        let limit = if all {
            -1
        } else if kind == "clipping" {
            6
        } else {
            12
        };
        let rows = stmt.query_map([limit], |row| {
            Ok(Item {
                id: row.get(0)?,
                kind,
                title: row.get(1)?,
                title_zh: if kind == "newspaper" { row.get(9)? } else { None },
                file_type: None,
                added: row.get(2)?,
                resumed: row.get(3)?,
                position: row.get(4)?,
                total: row.get(5)?,
                issue: row.get(6)?,
                partial: row.get(7)?,
                target: row.get(8)?,
            })
        })?;
        for row in rows {
            items.push(row?);
        }
        Ok(())
    };
    // Keep the original shelf and Continue picks, plus complete publication days
    // even when several regions together exceed the usual twelve covers.
    read("newspaper", "WITH available AS (
        SELECT id, publication_date, updated_at FROM newspaper_jobs
        WHERE dismissed=0 AND status IN ('completed','partial') AND completed_count>0
    ), picks AS (
        SELECT id FROM (SELECT id FROM available
            ORDER BY publication_date DESC, updated_at DESC, id LIMIT ?1)
        UNION SELECT id FROM available WHERE publication_date IN (
            SELECT DISTINCT publication_date FROM available ORDER BY publication_date DESC LIMIT 3)
        UNION SELECT job_id FROM (SELECT job_id FROM newspaper_reading_progress
            ORDER BY updated_at DESC LIMIT 6))
        SELECT j.id, e.name_en, j.created_at, p.updated_at, p.last_page_index+1,
            j.page_count, j.publication_date, j.status='partial',NULL,
            NULLIF(NULLIF(trim(e.name_zh), ''), e.name_en)
        FROM picks JOIN newspaper_jobs j ON j.id=picks.id
        JOIN newspaper_editions e ON e.code=j.edition_code AND e.publication_date=j.edition_publication_date
        LEFT JOIN newspaper_reading_progress p ON p.job_id=j.id
        WHERE j.dismissed=0 AND j.status IN ('completed','partial') AND j.completed_count>0
        ORDER BY j.publication_date DESC,j.updated_at DESC,j.id")?;
    // Match the exact partial index predicate from workflow_history_v14
    // before filtering out failures. Limit runs before decoding payloads.
    read("linkedin", "WITH courses AS (
        SELECT course_slug, updated_at AS added FROM jobs WHERE status='completed'
        UNION ALL
        SELECT json_extract(request_json,'$.courseSlug'), created_at FROM (
            SELECT request_json, created_at FROM workflow_runs
            WHERE workflow_type='linkedin_download' AND state IN ('succeeded','succeeded_with_warnings','failed','cancelled')
            AND state NOT IN ('failed','cancelled') ORDER BY created_at DESC,id DESC LIMIT ?1)
            WHERE json_valid(request_json)),
        latest AS (SELECT course_slug, MAX(added) AS added FROM courses
            WHERE course_slug IS NOT NULL GROUP BY course_slug ORDER BY added DESC,course_slug LIMIT ?1)
        SELECT l.course_slug, COALESCE(NULLIF(c.title,''), l.course_slug), l.added,
            p.updated_at,p.position_ms/1000,p.duration_ms/1000,NULL,0,p.video_slug
        FROM latest l LEFT JOIN course_cache c ON c.course_slug=l.course_slug
        LEFT JOIN linkedin_video_progress p ON p.rowid=(SELECT rowid FROM linkedin_video_progress
            WHERE course_slug=l.course_slug AND completed_at IS NULL ORDER BY updated_at DESC,video_slug LIMIT 1)
        ORDER BY l.added DESC,l.course_slug")?;
    read("coursera", "SELECT id, title, added, s.updated_at,
        CAST(json_extract(s.value_json,'$.position') AS INTEGER),
        CAST(json_extract(s.value_json,'$.duration') AS INTEGER),NULL,0,NULL FROM (
        SELECT id, class_name AS title, created_at AS added FROM coursera_jobs WHERE status='completed'
        UNION
        SELECT id, json_extract(request_json,'$.className'), created_at FROM (
            SELECT id,request_json,created_at FROM workflow_runs
            WHERE workflow_type='coursera_download' AND state IN ('succeeded','succeeded_with_warnings','failed','cancelled')
            AND state NOT IN ('failed','cancelled') ORDER BY created_at DESC,id DESC LIMIT ?1)
            WHERE json_valid(request_json))
        LEFT JOIN settings s ON s.key='library.coursera.'||id AND json_valid(s.value_json)
        WHERE title IS NOT NULL ORDER BY added DESC,id LIMIT ?1")?;
    read("youtube", "WITH latest AS (
        SELECT id,created_at,request_json FROM workflow_runs WHERE workflow_type='youtube_download'
            AND state IN ('succeeded','succeeded_with_warnings','failed','cancelled')
            AND state NOT IN ('failed','cancelled') ORDER BY created_at DESC,id DESC LIMIT ?1)
        SELECT id, COALESCE(CASE WHEN json_valid(request_json)
            THEN json_extract(request_json,'$.workItems[0].title') END,'YouTube download'),
            created_at,p.updated_at,CAST(p.position_seconds AS INTEGER),CAST(p.duration_seconds AS INTEGER),NULL,0,p.occurrence_id FROM latest l
        LEFT JOIN youtube_playback_progress p ON p.rowid=(SELECT rowid FROM youtube_playback_progress
            WHERE run_id=l.id AND completed=0 ORDER BY updated_at DESC,occurrence_id LIMIT 1)
        ORDER BY created_at DESC,id DESC")?;
    read(
        "clipping",
        "SELECT id,COALESCE(NULLIF(title,''),edition_name_snapshot),created_at,
            NULL,NULL,NULL,publication_date_snapshot,0,NULL FROM newspaper_clippings
            WHERE asset_state='ready' OR (?1=-1 AND asset_state='missing')
            ORDER BY created_at DESC,id LIMIT ?1",
    )?;
    discovery::append(view, &mut items, all, web)?;
    Ok(Home {
        sections,
        newspaper_days,
        items,
        permissions: None,
    })
}

#[tauri::command]
pub(crate) async fn get_library_home(
    state: tauri::State<'_, LinkVaultState>,
) -> Result<Home, String> {
    let path = state.db_path().to_owned();
    tauri::async_runtime::spawn_blocking(move || read_home(&path, false))
        .await
        .map_err(|e| e.to_string())?
}

pub(super) fn read_home(path: &std::path::Path, web: bool) -> Result<Home, String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "Could not open the library.".to_owned())?;
    snapshot(&db, web).map_err(|_| "Could not read the library.".to_owned())
}

#[tauri::command]
pub(crate) async fn save_library_sections(
    writer: tauri::State<'_, DatabaseWriter>,
    sections: Vec<Section>,
    newspaper_days: Option<u8>,
) -> Result<(), String> {
    save_sections(writer.inner().clone(), sections, newspaper_days).await
}

pub(super) async fn save_sections(
    writer: DatabaseWriter,
    sections: Vec<Section>,
    newspaper_days: Option<u8>,
) -> Result<(), String> {
    if matches!(newspaper_days, Some(4..)) {
        return Err("Choose a compact row or up to three publication days.".into());
    }
    if !valid(&sections) {
        return Err("Select at least one section and use each section once.".into());
    }
    let json = serde_json::to_string(&sections).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        writer
            .execute_grouped(
                DatabaseWriteContext {
                    operation: "save_library_sections",
                    provider: DatabaseProvider::App,
                    workflow_id: None,
                },
                move |db| {
                    let now = jiff::Timestamp::now().as_second();
                    upsert_setting_json(db, LAYOUT, &json, now)
                        .map_err(|error| DatabaseWriteError::Rejected(error.to_string()))?;
                    if let Some(days) = newspaper_days {
                        upsert_setting_json(db, PAPER_DAYS, &days.to_string(), now)
                            .map_err(|error| DatabaseWriteError::Rejected(error.to_string()))?;
                    }
                    Ok(())
                },
            )
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_lists_only_downloads_with_bounded_safe_fields_and_no_side_effects() {
        let db = Connection::open_in_memory().unwrap();
        crate::cache::initialize(&db).unwrap();
        assert!(snapshot(&db, false).unwrap().items.is_empty());
        db.execute_batch(r#"WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<24)
        INSERT INTO workflow_runs(id, workflow_type, provider, state, request_json, output_root, created_at, updated_at)
            SELECT 'video'||n,'youtube_download','youtube','succeeded',
                '{"workItems":[{"title":"Video","sourceUrl":"private-url"}]}','private-path',n,n FROM seq;
        INSERT INTO youtube_playback_progress VALUES ('video24','first',10,120,0,30);
        INSERT INTO workflow_runs(id,workflow_type,provider,state,request_json,output_root,created_at,updated_at) VALUES
            ('failed','youtube_download','youtube','failed','{}','hidden',100,100),
            ('li','linkedin_download','linkedin','succeeded','{"courseSlug":"course"}','hidden',12,12),
            ('co','coursera_download','coursera','succeeded','{"className":"class"}','hidden',12,12);
        INSERT INTO linkedin_video_progress VALUES('course','lesson',2300,9000,NULL,18);"#).unwrap();
        db.execute_batch("INSERT INTO newspaper_batches
            (id,status,destination,delay_minutes,optimize_images,optimization_profile,keep_original_jpg,created_at,updated_at)
            VALUES ('batch','completed','private-path',0,0,'webp_high',1,1,1);
        INSERT INTO newspaper_jobs
            (id,batch_id,edition_code,publication_date,status,output_dir,page_count,completed_count,dismissed,created_at,updated_at)
            VALUES ('issue','batch','NY','2026-07-25','partial','private-path',8,3,0,1,1),
                   ('hidden','batch','NY','2026-07-26','completed','private-path',7,7,1,1,1);
        INSERT INTO newspaper_pages(id,job_id,page_number,source_url,original_path,status,created_at,updated_at)
            VALUES ('front','issue','A01','private-url','private-path','completed',1,1);
        INSERT INTO newspaper_reading_progress VALUES ('issue','front',0,2,33);").unwrap();
        upsert_setting_json(&db, LAYOUT, r#"["videos","newspapers"]"#, 1).unwrap();
        let before = db.total_changes();
        let home = snapshot(&db, false).unwrap();
        assert_eq!(before, db.total_changes());
        assert_eq!(home.newspaper_days, 3);
        assert_eq!(
            home.sections,
            Some(vec![Section::Videos, Section::Newspapers])
        );
        assert_eq!(home.items.len(), 15);
        let paper = &home.items[0];
        assert!(paper.partial);
        assert_eq!(paper.id, "issue");
        assert_eq!(paper.title, "New York");
        assert_eq!(paper.title_zh.as_deref(), Some("紐約"));
        assert_eq!(paper.position, Some(1));
        assert_eq!(paper.total, Some(8));
        assert_eq!(home.items[1].position, Some(2));
        assert_eq!(home.items[1].target.as_deref(), Some("lesson"));
        let video = home.items.iter().find(|i| i.kind == "youtube").unwrap();
        assert_eq!(video.id, "video24");
        assert_eq!(video.position, Some(10));
        assert_eq!(video.target.as_deref(), Some("first"));
        let json = serde_json::to_string(&home).unwrap();
        for forbidden in [
            "private-path",
            "private-url",
            "failed",
            "hidden",
            "requestJson",
        ] {
            assert!(!json.contains(forbidden));
        }
        let mut titles = snapshot(&db, false).unwrap();
        titles.restrict(Permissions {
            newspapers: false,
            courses: true,
            progress: false,
            ..Default::default()
        });
        assert_eq!(titles.items.len(), 2);
        assert!(titles.items.iter().all(|i| {
            matches!(i.kind, "coursera" | "linkedin")
                && i.target.is_none()
                && i.position.is_none()
                && i.resumed.is_none()
        }));
        let mut videos = snapshot(&db, false).unwrap();
        videos.restrict(Permissions {
            newspapers: false,
            videos: true,
            ..Default::default()
        });
        assert_eq!(videos.items.len(), 12);
        assert!(videos
            .items
            .iter()
            .all(|i| i.kind == "youtube" && i.target.is_none()));
        assert_eq!(videos.items[0].position, Some(10));
        assert!(!valid(&[]));
        assert!(!valid(&[Section::Videos, Section::Videos]));

        // Seven copies per day, with a gap and a newer dismissed edition.
        db.execute_batch("WITH days(day) AS (VALUES ('2026-07-19'), ('2026-07-20'),
            ('2026-07-22'), ('2026-07-24')), copies(n) AS (VALUES(1),(2),(3),(4),(5),(6),(7))
            INSERT INTO newspaper_jobs
                (id,batch_id,edition_code,publication_date,status,output_dir,page_count,completed_count,dismissed,created_at,updated_at)
            SELECT day||n,'batch','NY',day,'completed','dir'||n,8,8,0,1,1 FROM days CROSS JOIN copies;
            UPDATE newspaper_jobs SET publication_date='2026-07-01' WHERE id='issue';").unwrap();
        let papers: Vec<_> = snapshot(&db, false).unwrap().items.into_iter()
            .filter(|item| item.kind == "newspaper").collect();
        assert_eq!(papers.len(), 22);
        assert_eq!(papers[20].issue.as_deref(), Some("2026-07-20"));
        assert_eq!(papers[21].id, "issue");
        assert_eq!(project(&db, true, false).unwrap().items.iter()
            .filter(|item| item.kind == "newspaper").count(), 29);
    }
}
