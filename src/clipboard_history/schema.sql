CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    content TEXT NOT NULL,
    digest BLOB NOT NULL,
    kind INTEGER NOT NULL CHECK(kind BETWEEN 0 AND 5),
    preview TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    last_event INTEGER,
    favorite INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS recent ON items(pinned DESC, last_event DESC);
CREATE INDEX IF NOT EXISTS identity ON items(digest);

CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    time_ms INTEGER NOT NULL,
    app TEXT,
    url TEXT,
    formats TEXT,
    image_parts TEXT
);
CREATE INDEX IF NOT EXISTS timeline ON events(item, id DESC);
CREATE INDEX IF NOT EXISTS copy_source ON events(app, item);

-- One search row per event. Only the first copy indexes the shared content.
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(
    item UNINDEXED, body, app, url, tokenize='trigram'
);
CREATE TRIGGER IF NOT EXISTS remove_search AFTER DELETE ON events
BEGIN DELETE FROM search WHERE rowid=old.id; END;
