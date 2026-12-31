-- Keep v15 clipping assignments in place, including their deletion cascade.
-- Names are unique across the tree so offline drafts can still refer to them.
CREATE TABLE IF NOT EXISTS library_collections (
    name TEXT PRIMARY KEY COLLATE NOCASE CHECK(length(name) BETWEEN 1 AND 64),
    parent TEXT COLLATE NOCASE REFERENCES library_collections(name)
        ON UPDATE CASCADE ON DELETE SET NULL,
    rules_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(rules_json)),
    match_any INTEGER NOT NULL DEFAULT 0 CHECK(match_any IN (0,1))
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS library_labels (
    media TEXT NOT NULL CHECK(media IN ('newspaper','youtube','linkedin','coursera')),
    item_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('tag','collection')),
    name TEXT NOT NULL COLLATE NOCASE CHECK(length(name) BETWEEN 1 AND 64),
    PRIMARY KEY (media, item_id, kind, name)
) WITHOUT ROWID;

INSERT OR IGNORE INTO library_collections(name)
    SELECT DISTINCT name FROM newspaper_clipping_labels WHERE kind='collection';

CREATE TRIGGER IF NOT EXISTS library_register_clipping_collection
AFTER INSERT ON newspaper_clipping_labels WHEN NEW.kind='collection'
BEGIN
    INSERT INTO library_collections(name) VALUES (NEW.name) ON CONFLICT(name) DO NOTHING;
END;
