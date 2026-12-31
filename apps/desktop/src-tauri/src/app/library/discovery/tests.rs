use super::*;
use crate::app::library::{collections, Permissions};
use std::fs;

#[test]
fn discovery_groups_only_exact_copies_and_keeps_decisions_and_originals() {
    let data = tempfile::tempdir().unwrap();
    let disk = tempfile::tempdir().unwrap();
    let path = data.path().join("test.db");
    drop(crate::cache::initialize_database(&path).unwrap());
    let writer = DatabaseWriter::start(path.clone(), Default::default()).unwrap();
    let root = disk.path();
    let sub = root.join("Nested");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join("Type.txt"), b"same").unwrap();
    fs::write(root.join("Proof.txt"), b"same").unwrap();
    fs::write(root.join("Type_720p.txt"), b"diff").unwrap();
    fs::write(root.join("001.pdf"), b"unknown").unwrap();
    fs::write(root.join("app.exe"), b"ignore").unwrap();
    fs::write(root.join(".secrets.txt"), b"private").unwrap();
    fs::write(sub.join("Layout.md"), b"Nested body").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("Private.txt"), b"outside").unwrap();
    let junction = root.join("Shortcut");
    if crate::app::test_support::link_dir(&junction, outside.path()) {
        assert!(scan::root(&junction, data.path()).is_err());
    }
    let act = |change| manage(&path, &writer, change, || Some(root.to_owned()));
    let add = || Change::Add {
        recursive: true,
        automatic: true,
        startup: false,
    };
    let view = act(add()).unwrap();
    assert!(act(add()).is_err());
    assert_eq!(view.files.len(), 5);
    let folder = view.folders[0].id;
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let find = |name: &str| view.files.iter().find(|f| f.name == name).unwrap();
    assert_eq!(find("Type.txt").digest, find("Proof.txt").digest);
    let (review, first) = if find("Type.txt").state == "review" {
        (find("Type.txt"), find("Type_720p.txt"))
    } else {
        (find("Type_720p.txt"), find("Type.txt"))
    };
    assert_ne!(review.digest, first.digest);
    assert_eq!(review.candidate, Some(first.id));
    assert_eq!(find("001.pdf").state, "review");
    assert!(act(Change::Link {
        id: review.id,
        candidate: find("Layout.md").id
    })
    .is_err());
    act(Change::Ignore {
        id: find("001.pdf").id,
    })
    .unwrap();
    let grant = Permissions {
        files: true,
        collections: true,
        manage_collections: true,
        ..Default::default()
    };
    let assignment = || {
        serde_json::from_value(serde_json::json!({"action":"assign","kind":"file","id":first.item_id,"before":{"tags":[],"collections":[]},"labels":{"tags":["Print"],"collections":[]}})).unwrap()
    };
    assert!(collections::save(&writer, assignment(), Some(grant)).is_err());
    assert!(resolve_id(&db, &first.item_id, true).is_err());
    let configure = |shared, recursive| Change::Configure {
        id: folder,
        recursive,
        automatic: true,
        startup: true,
        shared,
    };
    act(configure(true, true)).unwrap();
    collections::save(&writer, assignment(), Some(grant)).unwrap();
    let rows = collections::search_items(&db, Some(grant)).unwrap();
    assert!(rows.iter().any(|(_, tags)| tags == &["Print"]));
    assert!(collections::search_items(&db, Some(Permissions::default()))
        .unwrap()
        .is_empty());
    assert!(act(Change::Link {
        id: review.id,
        candidate: first.id
    })
    .is_ok());
    act(Change::Prefer { id: review.id }).unwrap();
    assert_eq!(resolve_id(&db, &first.item_id, true).unwrap(), review.id);
    act(Change::Startup).unwrap();
    let rows = collections::search_items(&db, Some(grant)).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|(item, _)| !serde_json::to_string(item).unwrap().contains("Nested")));
    let nested = find("Layout.md");
    assert_eq!(text(&db, &nested.item_id, true).unwrap(), "Nested body");
    fs::rename(sub.join("Layout.md"), sub.join("Renamed.md")).unwrap();
    assert!(text(&db, &nested.item_id, true).is_none());
    let view = act(Change::Scan { id: folder }).unwrap();
    assert!(view.files.iter().any(|f| f.id == nested.id && f.missing));
    assert!(view
        .files
        .iter()
        .any(|f| f.name == "Renamed.md" && f.item_id == nested.item_id && !f.missing));
    assert!(view
        .files
        .iter()
        .any(|f| f.name == "001.pdf" && f.state == "ignored"));
    // A preferred private copy must not supply even a name to a shared view.
    fs::write(outside.path().join("Personal-name.md"), b"Nested body").unwrap();
    let both = manage(&path, &writer, add(), || Some(outside.path().to_owned())).unwrap();
    let private = both
        .files
        .iter()
        .find(|f| f.name == "Personal-name.md")
        .unwrap();
    assert_eq!(private.item_id, nested.item_id);
    act(Change::Prefer { id: private.id }).unwrap();
    assert_eq!(resolve_id(&db, &nested.item_id, false).unwrap(), private.id);
    assert_ne!(resolve_id(&db, &nested.item_id, true).unwrap(), private.id);
    let shared = shared(&db, true).unwrap().to_string();
    assert!(
        shared.contains("Renamed.md")
            && !shared.contains("Personal-name")
            && !shared.contains("Private.txt")
    );
    act(Change::Remove { id: private.folder }).unwrap();
    let source = &view.folders[0];
    let unchanged = classify(
        &db,
        source,
        scan::collect(&db, source, data.path()).unwrap(),
    )
    .unwrap();
    assert!(unchanged.missing.is_empty() && unchanged.save.is_empty());
    fs::write(sub.join("Renamed.md"), b"Replacement").unwrap();
    let changed = act(Change::Scan { id: folder }).unwrap();
    assert!(changed
        .files
        .iter()
        .any(|f| f.name == "Renamed.md" && !f.missing && f.state == "review"));
    assert!(resolve_id(&db, &nested.item_id, true).is_err());
    fs::write(sub.join("Renamed.md"), b"Nested body").unwrap();
    act(Change::Scan { id: folder }).unwrap();
    assert_eq!(text(&db, &nested.item_id, true).unwrap(), "Nested body");
    act(configure(false, false)).unwrap();
    assert_eq!(resolve_id(&db, &first.item_id, false).unwrap(), review.id);
    assert!(resolve_id(&db, &first.item_id, true).is_err());
    assert!(resolve_id(&db, &nested.item_id, false).is_err());
    let separate = act(Change::Separate { id: review.id }).unwrap();
    assert!(separate
        .files
        .iter()
        .any(|f| f.id == review.id && f.item_id == review.digest && !f.preferred));
    assert!(act(Change::Separate { id: first.id }).is_err());
    let view = act(Change::Remove { id: folder }).unwrap();
    assert!(view.files.is_empty());
    assert_eq!(fs::read(root.join("Type.txt")).unwrap(), b"same");
    assert_eq!(fs::read(root.join("Proof.txt")).unwrap(), b"same");
    assert_eq!(fs::read(sub.join("Renamed.md")).unwrap(), b"Nested body");
    let manual = act(Change::Add {
        recursive: false,
        automatic: false,
        startup: false,
    })
    .unwrap();
    assert!(manual
        .files
        .iter()
        .all(|f| f.state == "review" && !f.relative.contains("Nested")));
    assert!(act(Change::Accept {
        id: manual.files[0].id
    })
    .unwrap()
    .files
    .iter()
    .any(|f| f.state == "accepted"));
    assert!(manage(&path, &writer, add(), || Some(data.path().to_owned())).is_err());
}
