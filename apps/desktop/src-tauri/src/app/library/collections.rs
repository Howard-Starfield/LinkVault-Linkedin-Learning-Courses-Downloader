//! Library organization owns references only. Provider files and progress never move.
use super::{
    project, visible, DatabaseProvider, DatabaseWriteContext, DatabaseWriteError, DatabaseWriter,
    Item, LinkVaultState, Permissions,
};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};
use DatabaseWriteError as Error;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Collection {
    name: String,
    parent: Option<String>,
    any: bool,
    rules: Vec<Rule>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "field",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
enum Rule {
    Media(String),
    Tag(String),
    Title(String),
    Progress(String),
    Days(u16),
}

pub(super) fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 64
        && !name.contains([',', '，'])
        && !name.chars().any(char::is_control)
}

impl Rule {
    fn valid(&self) -> bool {
        match self {
            Self::Media(k) => matches!(
                k.as_str(),
                "newspaper" | "linkedin" | "coursera" | "youtube" | "clipping" | "file"
            ),
            Self::Tag(t) => name_ok(t),
            Self::Title(t) => !t.trim().is_empty() && t.chars().count() <= 128,
            Self::Progress(p) => matches!(p.as_str(), "started" | "unstarted"),
            Self::Days(d) => (1..=3650).contains(d),
        }
    }
    fn matches(&self, item: &Item, labels: &Labels, now: i64, progress: bool) -> bool {
        match self {
            Self::Media(k) => k == item.kind,
            Self::Tag(t) => labels.tags.iter().any(|tag| tag.eq_ignore_ascii_case(t)),
            Self::Title(t) => item.title.to_lowercase().contains(&t.trim().to_lowercase()),
            Self::Progress(p) => {
                progress && item.kind != "clipping" && (item.resumed.is_some() == (p == "started"))
            }
            Self::Days(d) => item.added >= now - i64::from(*d) * 86400,
        }
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Labels {
    pub(super) tags: Vec<String>,
    pub(super) collections: Vec<String>,
}

#[derive(Serialize)]
struct Entry {
    #[serde(flatten)]
    item: Item,
    labels: Labels,
    matches: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct Catalog {
    collections: Vec<Collection>,
    items: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Change {
    Create {
        collection: Collection,
    },
    Update {
        before: Collection,
        collection: Collection,
    },
    Delete {
        before: Collection,
    },
    Assign {
        kind: String,
        id: String,
        before: Labels,
        labels: Labels,
    },
}

pub(super) fn definitions(db: &Connection) -> Result<Vec<Collection>, Error> {
    let mut stmt = db.prepare(
        "SELECT name,parent,match_any,rules_json FROM library_collections ORDER BY name",
    )?;
    let mut rows = stmt.query([])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(Collection {
            name: row.get(0)?,
            parent: row.get(1)?,
            any: row.get(2)?,
            rules: serde_json::from_str(&row.get::<_, String>(3)?)
                .map_err(|_| reject("Unreadable collection rules."))?,
        });
    }
    Ok(result)
}

type SearchItem = (Item, Vec<String>);

pub(super) fn search_items(
    db: &Connection,
    access: Option<Permissions>,
) -> Result<Vec<SearchItem>, Box<dyn std::error::Error>> {
    if access.is_some_and(|p| !p.collections) {
        let mut home = project(db, true, true)?;
        if let Some(p) = access {
            home.restrict(p);
        }
        return Ok(home
            .items
            .into_iter()
            .map(|item| (item, Vec::new()))
            .collect());
    }
    Ok(read(db, access)?
        .items
        .into_iter()
        .map(|entry| {
            let mut terms = entry.labels.tags;
            terms.extend(entry.labels.collections);
            terms.extend(entry.matches);
            (entry.item, terms)
        })
        .collect())
}

fn read(
    db: &Connection,
    access: Option<Permissions>,
) -> Result<Catalog, Box<dyn std::error::Error>> {
    let view = db.unchecked_transaction()?;
    let mut home = project(&view, true, access.is_some())?;
    if let Some(p) = access {
        home.restrict(p);
    }
    if access.is_none_or(|p| p.files && p.books && p.annotations || p.newspapers && p.paper_notes) {
        super::annotations::append(&view, &mut home.items, access)?;
    }
    let collections = definitions(&view)?;
    let mut assignments = assignments(&view)?;
    view.commit()?;
    let now = jiff::Timestamp::now().as_second();
    let progress = access.is_none_or(|p| p.progress);
    let items = home
        .items
        .into_iter()
        .map(|item| {
            let labels = assignments
                .remove(&(item.kind.to_owned(), item.id.clone()))
                .unwrap_or_default();
            let matches = collections
                .iter()
                .filter(|c| {
                    let mut hits = c
                        .rules
                        .iter()
                        .map(|r| r.matches(&item, &labels, now, progress));
                    !c.rules.is_empty()
                        && if c.any {
                            hits.any(|v| v)
                        } else {
                            hits.all(|v| v)
                        }
                })
                .map(|c| c.name.clone())
                .collect();
            Entry {
                item,
                labels,
                matches,
            }
        })
        .collect();
    Ok(Catalog { collections, items })
}

pub(super) fn assignments(db: &Connection) -> rusqlite::Result<HashMap<(String, String), Labels>> {
    let mut assignments: HashMap<_, Labels> = HashMap::new();
    let mut stmt=db.prepare("SELECT media,item_id,kind,name FROM library_labels UNION ALL
        SELECT 'clipping',clipping_id,kind,name FROM newspaper_clipping_labels ORDER BY 4 COLLATE NOCASE")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let labels = assignments.entry((row.get(0)?, row.get(1)?)).or_default();
        if row.get::<_, String>(2)? == "tag" {
            labels.tags.push(row.get(3)?);
        } else {
            labels.collections.push(row.get(3)?);
        }
    }
    Ok(assignments)
}

fn reject(msg: &str) -> Error {
    Error::Rejected(msg.to_owned())
}
const STALE: &str = "This changed on another device. Refresh Collections and try again.";

// Resolve the exact provider identity inside the write savepoint. Never accept
// an arbitrary string as a future item or let an id stand in for another type.
pub(super) fn available(db: &Connection, kind: &str, id: &str) -> Result<bool, Error> {
    if super::annotations::source(id).is_some() {
        return Ok(annotation_available(db, kind, id, None));
    }
    let sql=match kind {
        "file"=>return Ok(super::discovery::resolve_id(db,id,false).is_ok()),
        "clipping"=>"SELECT 1 FROM newspaper_clippings WHERE id=?1 AND asset_state IN ('ready','missing')",
        "newspaper"=>"SELECT 1 FROM newspaper_jobs WHERE id=?1 AND dismissed=0 AND status IN ('completed','partial') AND completed_count>0",
        "youtube"=>"SELECT 1 FROM workflow_runs WHERE id=?1 AND workflow_type='youtube_download' AND state IN ('succeeded','succeeded_with_warnings')",
        "coursera"=>"SELECT 1 FROM coursera_jobs WHERE id=?1 AND status='completed' UNION ALL
            SELECT 1 FROM workflow_runs WHERE id=?1 AND workflow_type='coursera_download' AND state IN ('succeeded','succeeded_with_warnings')
            AND json_valid(request_json) AND json_extract(request_json,'$.className') IS NOT NULL",
        "linkedin"=>"SELECT 1 FROM jobs WHERE course_slug=?1 AND status='completed' UNION ALL
            SELECT 1 FROM workflow_runs WHERE workflow_type='linkedin_download' AND state IN ('succeeded','succeeded_with_warnings')
            AND json_valid(request_json) AND json_extract(request_json,'$.courseSlug')=?1",
        _=>return Ok(false),
    };
    Ok(db.prepare(sql)?.exists([id])?)
}

fn annotation_available(
    db: &Connection,
    kind: &str,
    id: &str,
    access: Option<Permissions>,
) -> bool {
    if let Some(book) = super::annotations::source(id) {
        return super::annotations::parent(book).0 == kind
            && super::annotations::check(db, book, access).is_ok()
            && db
                .query_row(
                    "SELECT 1 FROM settings WHERE key=?1 AND value_json<>'null'",
                    [id],
                    |_| Ok(()),
                )
                .is_ok();
    }
    false
}

pub(super) fn assign(
    db: &Connection,
    kind: &str,
    id: &str,
    before: Labels,
    labels: Labels,
    tree: &[Collection],
) -> Result<(), Error> {
    if !available(db, kind, id)? {
        return Err(reject("Item unavailable."));
    }
    let clip = kind == "clipping";
    for (category, previous, names) in [
        ("tag", before.tags, labels.tags),
        ("collection", before.collections, labels.collections),
    ] {
        if names.len() > 64
            || names.iter().any(|n| {
                !name_ok(n)
                    || (category == "collection"
                        && !tree.iter().any(|c| c.name.eq_ignore_ascii_case(n)))
            })
        {
            return Err(reject(
                "Choose existing collections and up to 64 valid names per field.",
            ));
        }
        let mut stmt = db.prepare(
            "SELECT name FROM newspaper_clipping_labels WHERE clipping_id=?1 AND kind=?2 AND ?3='clipping'
             UNION ALL SELECT name FROM library_labels WHERE item_id=?1 AND kind=?2 AND media=?3
             ORDER BY name COLLATE NOCASE",
        )?;
        let current = stmt
            .query_map([id, category, kind], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if current != previous {
            return Err(reject(STALE));
        }
        if names == current {
            continue;
        }
        if clip {
            db.execute(
                "DELETE FROM newspaper_clipping_labels WHERE clipping_id=?1 AND kind=?2",
                [id, category],
            )?;
        } else {
            db.execute(
                "DELETE FROM library_labels WHERE item_id=?1 AND kind=?2 AND media=?3",
                [id, category, kind],
            )?;
        }
        for name in names {
            if clip {
                db.execute("INSERT INTO newspaper_clipping_labels(clipping_id,kind,name) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",[id,category,&name])?;
            } else {
                db.execute("INSERT INTO library_labels(media,item_id,kind,name) VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",[kind,id,category,&name])?;
            }
        }
    }
    Ok(())
}

fn apply(db: &Connection, change: Change, access: Option<Permissions>) -> Result<(), Error> {
    let tree = definitions(db)?;
    let (before, next) = match change {
        Change::Assign {
            kind,
            id,
            before,
            labels,
        } => {
            if access.is_some_and(|p| {
                !visible(&kind, p)
                    || if super::annotations::source(&id).is_some() {
                        !annotation_available(db, &kind, &id, Some(p))
                    } else {
                        kind == "file" && super::discovery::resolve_id(db, &id, true).is_err()
                    }
            }) {
                return Err(reject("Item unavailable."));
            }
            return assign(db, &kind, &id, before, labels, &tree);
        }
        Change::Delete { before } => (Some(before), None),
        Change::Update { before, collection } => (Some(before), Some(collection)),
        Change::Create { collection } => (None, Some(collection)),
    };
    if before.as_ref().is_some_and(|c| !tree.contains(c)) {
        return Err(reject(STALE));
    }
    if let Some(c) = next {
        if !name_ok(&c.name) || c.rules.len() > 12 || !c.rules.iter().all(Rule::valid) {
            return Err(reject("Check the name and smart rules."));
        }
        if tree
            .iter()
            .any(|n| Some(n) != before.as_ref() && n.name.eq_ignore_ascii_case(&c.name))
        {
            return Err(reject("That collection name is already in use."));
        }
        let mut parent = c.parent.as_ref();
        let mut remaining = tree.len();
        while let Some(name) = parent {
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| reject("Invalid parent chain."))?;
            let node = tree
                .iter()
                .find(|n| n.name == *name)
                .ok_or_else(|| reject(STALE))?;
            if Some(node) == before.as_ref() {
                return Err(reject("A collection cannot contain itself."));
            }
            parent = node.parent.as_ref();
        }
        let rules = serde_json::to_string(&c.rules).map_err(|_| reject("Invalid rules."))?;
        if let Some(old) = before {
            db.execute("UPDATE library_collections SET name=?1,parent=?2,match_any=?3,rules_json=?4 WHERE name=?5",params![c.name,c.parent,c.any,rules,old.name])?;
            if old.name != c.name {
                db.execute(
                    "UPDATE library_collections SET parent=?1 WHERE parent=?2",
                    [&c.name, &old.name],
                )?;
                db.execute(
                    "UPDATE library_labels SET name=?1 WHERE kind='collection' AND name=?2",
                    [&c.name, &old.name],
                )?;
                db.execute("UPDATE newspaper_clipping_labels SET name=?1 WHERE kind='collection' AND name=?2",[&c.name,&old.name])?;
            }
        } else {
            db.execute("INSERT INTO library_collections(name,parent,match_any,rules_json) VALUES(?1,?2,?3,?4)",params![c.name,c.parent,c.any,rules])?;
        }
    } else if let Some(old) = before {
        db.execute(
            "DELETE FROM library_labels WHERE kind='collection' AND name=?1",
            [&old.name],
        )?;
        db.execute(
            "DELETE FROM newspaper_clipping_labels WHERE kind='collection' AND name=?1",
            [&old.name],
        )?;
        db.execute("DELETE FROM library_collections WHERE name=?1", [old.name])?;
    }
    Ok(())
}

pub(crate) fn load(path: &Path, access: Option<Permissions>) -> Result<Catalog, String> {
    if access.is_some_and(|p| !p.collections) {
        return Err("Collections disabled.".into());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "Library unavailable.")?;
    read(&db, access).map_err(|_| "Could not read collections.".into())
}

pub(crate) fn save(
    writer: &DatabaseWriter,
    change: Change,
    access: Option<Permissions>,
) -> Result<(), String> {
    if access.is_some_and(|p| !p.collections || !p.manage_collections) {
        return Err("Editing disabled.".into());
    }
    writer
        .execute_grouped(
            DatabaseWriteContext {
                operation: "library_collections",
                provider: DatabaseProvider::App,
                workflow_id: None,
            },
            move |db| apply(db, change, access),
        )
        .map_err(|e| match e {
            Error::Rejected(msg) => msg,
            _ => "Could not save collections.".into(),
        })
}

#[tauri::command]
pub(crate) async fn library_collections(
    state: tauri::State<'_, LinkVaultState>,
    writer: tauri::State<'_, DatabaseWriter>,
    change: Option<Change>,
) -> Result<Catalog, String> {
    let path = state.db_path().to_owned();
    let writer = writer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(change) = change {
            save(&writer, change, None)?;
        }
        load(&path, None)
    })
    .await
    .map_err(|_| "Library unavailable.")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn nested_assignments_and_smart_rules_cover_older_items_without_changing_files() {
        let db = Connection::open_in_memory().unwrap();
        crate::cache::initialize(&db).unwrap();
        db.execute_batch(r#"WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<23)
            INSERT INTO workflow_runs(id, workflow_type, provider, state, request_json, output_root, created_at, updated_at)
            SELECT 'v'||n,'youtube_download','youtube','succeeded',
                '{"workItems":[{"title":"Typography"}]}','private',n,n FROM seq;
            INSERT INTO workflow_runs(id,workflow_type,provider,state,request_json,output_root,created_at,updated_at)
            VALUES ('v1course','linkedin_download','linkedin','succeeded','{"courseSlug":"v1"}','private',5,5);"#).unwrap();
        let change = |value: Value| apply(&db, serde_json::from_value(value).unwrap(), None);
        let root = json!({"name":"Study","parent":null,"rules":[],"any":false});
        let child = json!({"name":"Type","parent":"Study","rules":[{"field":"tag","value":"design"},{"field":"media","value":"youtube"}],"any":false});
        for node in [&root, &child] {
            change(json!({"action":"create","collection":node})).unwrap();
        }
        let mut cycle = root.clone();
        cycle["parent"] = json!("Type");
        assert!(change(json!({"action":"update","before":root,"collection":cycle})).is_err());
        let mut invalid = child.clone();
        invalid["rules"] = json!([{"field":"days","value":0}]);
        assert!(change(json!({"action":"update","before":child,"collection":invalid})).is_err());
        let mut edit = json!({"action":"assign","id":"v1","kind":"youtube","before":{"collections":[],"tags":[]},
            "labels":{"collections":["Study"],"tags":["Design","DESIGN"]}});
        change(edit.clone()).unwrap();
        assert!(change(edit.clone()).is_err());
        edit["kind"] = json!("linkedin");
        change(edit).unwrap();
        let catalog = read(&db, None).unwrap();
        assert_eq!(catalog.items.len(), 24);
        let hits: Vec<_> = catalog
            .items
            .iter()
            .filter(|e| !e.matches.is_empty())
            .collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].item.id, "v1");
        assert_eq!(hits[0].labels.tags, ["Design"]);
        let mut renamed = root.clone();
        renamed["name"] = json!("Learning");
        change(json!({"action":"update","before":root,"collection":renamed})).unwrap();
        assert!(change(json!({"action":"delete","before":root})).is_err());
        let limited = read(
            &db,
            Some(Permissions {
                videos: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(limited.items.len(), 23);
        assert_eq!(limited.collections[1].parent.as_deref(), Some("Learning"));
        assert_eq!(
            limited.items.last().unwrap().labels.collections,
            ["Learning"]
        );
        change(json!({"action":"delete","before":renamed})).unwrap();
        let catalog = read(&db, None).unwrap();
        assert_eq!(catalog.collections[0].parent, None);
        assert!(catalog
            .items
            .iter()
            .all(|i| i.labels.collections.is_empty()));
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM workflow_runs WHERE output_root='private'",
                [],
                |r| r.get::<_, i32>(0)
            )
            .unwrap(),
            24
        );
    }
}
