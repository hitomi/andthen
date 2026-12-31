CREATE TABLE IF NOT EXISTS libraries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root TEXT UNIQUE NOT NULL,
    options TEXT NOT NULL,
    mounted INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS screenshot_library (
    slot INTEGER PRIMARY KEY CHECK(slot=1),
    library INTEGER NOT NULL REFERENCES libraries(id)
);
CREATE TABLE IF NOT EXISTS clipboard_library (
    slot INTEGER PRIMARY KEY CHECK(slot=1),
    library INTEGER NOT NULL REFERENCES libraries(id)
);
-- Older builds can unmount a library without knowing about clipboard_library.
CREATE TRIGGER IF NOT EXISTS clear_destinations AFTER UPDATE OF mounted ON libraries
WHEN new.mounted=0
BEGIN
    DELETE FROM screenshot_library WHERE library=new.id;
    DELETE FROM clipboard_library WHERE library=new.id;
END;
CREATE TABLE IF NOT EXISTS reindex_needed (library INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS idx.items (
    id INTEGER PRIMARY KEY,
    library INTEGER NOT NULL,
    path TEXT NOT NULL,
    kind TEXT NOT NULL,
    size INTEGER NOT NULL,
    modified INTEGER NOT NULL,
    sidecar_modified INTEGER,
    meta TEXT NOT NULL,
    favorite INTEGER NOT NULL,
    pinned INTEGER NOT NULL,
    thumbnail BLOB,
    UNIQUE(library,path)
);
CREATE INDEX IF NOT EXISTS idx.recent ON items(pinned DESC, modified DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx.library_recent ON items(library, pinned DESC, modified DESC, id DESC);
CREATE VIRTUAL TABLE IF NOT EXISTS idx.search USING fts5(path,info,body, tokenize='trigram');
CREATE TRIGGER IF NOT EXISTS idx.remove_search AFTER DELETE ON items
BEGIN DELETE FROM search WHERE rowid=old.id; END;
