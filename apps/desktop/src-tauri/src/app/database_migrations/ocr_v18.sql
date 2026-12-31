-- Derived text only. For PDF pages source is a file digest. For newspaper
-- images source is 'page:' plus page ID and version tracks the current media.
CREATE TABLE IF NOT EXISTS library_ocr (
    source TEXT NOT NULL,
    page INTEGER NOT NULL CHECK (page BETWEEN 0 AND 100000),
    version INTEGER NOT NULL,
    language TEXT NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (source, page)
) WITHOUT ROWID;
