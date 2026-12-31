-- Folder ownership and all review decisions are metadata only.
CREATE TABLE IF NOT EXISTS library_folders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL UNIQUE COLLATE NOCASE,
    recursive INTEGER NOT NULL DEFAULT 0,
    automatic INTEGER NOT NULL DEFAULT 0,
    startup INTEGER NOT NULL DEFAULT 0,
    shared INTEGER NOT NULL DEFAULT 0,
    scanned INTEGER,
    skipped INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS library_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder INTEGER NOT NULL REFERENCES library_folders(id) ON DELETE CASCADE,
    relative TEXT NOT NULL,
    name TEXT NOT NULL,
    bytes INTEGER NOT NULL CHECK(bytes>0),
    modified INTEGER NOT NULL,
    digest TEXT NOT NULL CHECK(length(digest)=64),
    item_id TEXT NOT NULL,
    added INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('accepted','review','ignored')),
    preferred INTEGER NOT NULL DEFAULT 0,
    missing INTEGER NOT NULL DEFAULT 0,
    UNIQUE(folder,relative,digest)
);
CREATE INDEX IF NOT EXISTS library_files_item ON library_files(item_id, state, missing);
CREATE INDEX IF NOT EXISTS library_files_digest ON library_files(digest);

-- Extend the v16 media constraint without losing provider assignments.
ALTER TABLE library_labels RENAME TO labels_v16;
CREATE TABLE library_labels (
    media TEXT NOT NULL CHECK(media IN ('newspaper','youtube','linkedin','coursera','file')),
    item_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('tag','collection')),
    name TEXT NOT NULL COLLATE NOCASE CHECK(length(name) BETWEEN 1 AND 64),
    PRIMARY KEY (media, item_id, kind, name)
) WITHOUT ROWID;
INSERT INTO library_labels SELECT media,item_id,kind,name FROM labels_v16;
DROP TABLE labels_v16;
