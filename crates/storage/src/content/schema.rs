//! Immutable material, independent catalog metadata and the writer's
//! receipt have separate lifetimes, so removing content never reopens its key.
use std::ffi::CStr;
pub(crate) const TABLES: &[&CStr] = &[
    c"CREATE TABLE revisions(
        item TEXT REFERENCES records(id) ON DELETE CASCADE,
        version INTEGER CHECK(version > 0), material BLOB NOT NULL, markup BLOB,
        title TEXT NOT NULL, fields BLOB NOT NULL,
        owner TEXT NOT NULL UNIQUE, PRIMARY KEY(item,version)
    ) WITHOUT ROWID",
    c"CREATE TABLE content(
        item TEXT PRIMARY KEY REFERENCES records(id) ON DELETE CASCADE,
        version INTEGER NOT NULL, origin TEXT NOT NULL, kind TEXT NOT NULL, high_version INTEGER NOT NULL DEFAULT 1,
        FOREIGN KEY(item,version) REFERENCES revisions(item,version) DEFERRABLE INITIALLY DEFERRED
    ) WITHOUT ROWID",
    c"CREATE INDEX content_origin ON content(origin,kind)",
    c"CREATE INDEX content_kind ON content(kind)",
    c"CREATE TABLE occurrences(
        id TEXT NOT NULL, item TEXT NOT NULL, version INTEGER NOT NULL,
        stamp REAL NOT NULL, representation TEXT NOT NULL, app TEXT, url TEXT,
        fields BLOB NOT NULL, witnesses BLOB, member INTEGER NOT NULL DEFAULT 0 CHECK(member>=0), format BLOB, PRIMARY KEY(item,version,id,member),
        FOREIGN KEY(item,version) REFERENCES revisions(item,version) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE INDEX source_identity ON occurrences(id,member)",
    c"CREATE TRIGGER member_changed AFTER UPDATE ON occurrences
        BEGIN UPDATE ranking SET change=change+1 WHERE item IN
          (SELECT item FROM events WHERE id IN (OLD.id,NEW.id)); END",
    c"CREATE TABLE usage_members(
        usage TEXT REFERENCES events(id) ON DELETE CASCADE,
        source TEXT NOT NULL, item TEXT NOT NULL, version INTEGER NOT NULL, member INTEGER NOT NULL,
        PRIMARY KEY(usage,member),
        FOREIGN KEY(item,version,source,member) REFERENCES occurrences(item,version,id,member) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE TABLE copy_details(
        event TEXT PRIMARY KEY REFERENCES events(id) ON DELETE CASCADE,
        dimensions TEXT, caption TEXT, summary BLOB, thumbnail BLOB
    ) WITHOUT ROWID",
    c"CREATE VIEW history_fields AS
       SELECT ev.item AS entry, ev.id AS event, ev.stamp, ev.serial, o.member, c.kind, v.fields,
              o.fields AS provenance FROM events ev JOIN occurrences o ON o.id=ev.id
         JOIN content c ON c.item=o.item
         JOIN revisions v
              ON v.item=o.item AND v.version=o.version",
    c"CREATE INDEX source_time ON occurrences(item,version,stamp DESC)",
    c"CREATE TABLE commits(
        publication TEXT PRIMARY KEY, purpose TEXT NOT NULL, instance TEXT NOT NULL, epoch INTEGER NOT NULL,
        state TEXT NOT NULL CHECK(state IN ('pending','committed','retired')),
        fingerprint BLOB, count INTEGER NOT NULL CHECK(count>=0)
    ) WITHOUT ROWID",
    c"CREATE TABLE committed_versions(
        publication TEXT REFERENCES commits(publication), position INTEGER CHECK(position>=0),
        item TEXT, version INTEGER, occurrence TEXT, member INTEGER, PRIMARY KEY(publication,position),
        FOREIGN KEY(item,version) REFERENCES revisions(item,version) ON DELETE CASCADE,
        CHECK((occurrence IS NULL)=(member IS NULL)),
        FOREIGN KEY(item,version,occurrence,member) REFERENCES occurrences(item,version,id,member) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE INDEX committed_item ON committed_versions(item,version,occurrence)",
    c"CREATE TABLE commit_dependencies(
        publication TEXT REFERENCES commits(publication), position INTEGER CHECK(position>=0), item TEXT NOT NULL, version INTEGER NOT NULL,
        occurrence TEXT, role TEXT NOT NULL, representation TEXT NOT NULL, start INTEGER, end INTEGER, member INTEGER,
        source_position INTEGER NOT NULL CHECK(source_position>=0), ocr_revision BLOB,
        CHECK((representation='ocr_text')=(ocr_revision IS NOT NULL)),
        CHECK(ocr_revision IS NULL OR length(ocr_revision)=32),
        PRIMARY KEY(publication,position), FOREIGN KEY(item,version) REFERENCES revisions(item,version) ON DELETE CASCADE,
        CHECK((occurrence IS NULL)=(member IS NULL)),
        FOREIGN KEY(item,version,occurrence,member) REFERENCES occurrences(item,version,id,member) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE INDEX dependent_item ON commit_dependencies(item,version,occurrence)",
    c"CREATE TABLE publish_jobs(
        publication TEXT PRIMARY KEY REFERENCES commits(publication), execution TEXT NOT NULL UNIQUE,
        operation TEXT NOT NULL, definition TEXT NOT NULL, stamp REAL NOT NULL, manifest BLOB, thumbnail BLOB,
        frame_seconds REAL CHECK(frame_seconds>=0), source_generation TEXT
    ) WITHOUT ROWID",
    c"CREATE TABLE staged_acquisitions(
        publication TEXT PRIMARY KEY REFERENCES publish_jobs(publication) ON DELETE CASCADE,
        event TEXT NOT NULL UNIQUE, origin TEXT NOT NULL, stamp_ms INTEGER NOT NULL,
        app TEXT, url TEXT
    ) WITHOUT ROWID",
    c"CREATE TABLE staged_outputs(
        publication TEXT REFERENCES publish_jobs(publication) ON DELETE CASCADE, position INTEGER,
        id TEXT NOT NULL, kind TEXT NOT NULL, body BLOB NOT NULL, seal BLOB,
        input_position INTEGER CHECK(input_position>=0),
        PRIMARY KEY(publication,position)
    ) WITHOUT ROWID",
    c"CREATE TRIGGER delete_result AFTER DELETE ON committed_versions BEGIN
        UPDATE commits SET fingerprint=NULL WHERE publication=OLD.publication;
    END",
    c"CREATE TRIGGER retire_dependency AFTER DELETE ON commit_dependencies
       WHEN EXISTS(SELECT 1 FROM commits WHERE publication=OLD.publication AND state='pending') BEGIN
        UPDATE commits SET state='retired',fingerprint=NULL WHERE publication=OLD.publication;
        DELETE FROM publish_jobs WHERE publication=OLD.publication;
        DELETE FROM commit_dependencies WHERE publication=OLD.publication;
    END",
    c"CREATE TABLE deliveries(
        intent TEXT NOT NULL, position INTEGER NOT NULL CHECK(position>=0),
        operation TEXT NOT NULL, attempt INTEGER NOT NULL CHECK(attempt>0),
        outcome TEXT CHECK(outcome IN ('sent','confirmed','failed','unknown')),
        acknowledged INTEGER NOT NULL DEFAULT 0 CHECK(acknowledged IN (0,1)), PRIMARY KEY(intent,position)
    ) WITHOUT ROWID",
    c"CREATE TABLE delivery_materials(
        intent TEXT NOT NULL, position INTEGER NOT NULL, ordinal INTEGER NOT NULL,
        item TEXT, version INTEGER, occurrence TEXT, member INTEGER, role TEXT NOT NULL,
        representation TEXT NOT NULL, start INTEGER, end INTEGER,
        publication TEXT, output INTEGER,
        source_position INTEGER NOT NULL CHECK(source_position>=0), ocr_revision BLOB,
        CHECK((representation='ocr_text')=(ocr_revision IS NOT NULL)),
        CHECK(ocr_revision IS NULL OR length(ocr_revision)=32),
        CHECK((item IS NOT NULL AND version IS NOT NULL) OR (publication IS NOT NULL AND output IS NOT NULL)),
        PRIMARY KEY(intent,position,ordinal),
        FOREIGN KEY(intent,position) REFERENCES deliveries ON DELETE CASCADE,
        CHECK((occurrence IS NULL)=(member IS NULL)),
        FOREIGN KEY(item,version,occurrence,member) REFERENCES occurrences(item,version,id,member) ON DELETE CASCADE,
        FOREIGN KEY(item,version) REFERENCES revisions(item,version) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE TABLE delivery_steps(
        intent TEXT NOT NULL, position INTEGER NOT NULL, attempt INTEGER NOT NULL, step INTEGER NOT NULL,
        outcome TEXT CHECK(outcome IN ('sent','confirmed','failed','unknown')),
        PRIMARY KEY(intent,position,attempt,step),
        FOREIGN KEY(intent,position) REFERENCES deliveries ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE INDEX delivery_owner ON delivery_materials(item,version)",
    c"CREATE INDEX delivery_publication ON delivery_materials(publication,output)",
    c"CREATE TRIGGER forget_delivery AFTER DELETE ON delivery_materials BEGIN
        UPDATE deliveries SET acknowledged=1 WHERE intent=OLD.intent AND position=OLD.position;
        DELETE FROM delivery_materials WHERE intent=OLD.intent AND position=OLD.position;
    END",
    c"CREATE TRIGGER resolve_delivery AFTER INSERT ON committed_versions BEGIN
        UPDATE delivery_materials SET item=NEW.item,version=NEW.version,occurrence=NEW.occurrence,member=NEW.member
        WHERE publication=NEW.publication AND output=NEW.position
          AND EXISTS(SELECT 1 FROM commits WHERE publication=NEW.publication AND purpose IN ('publication','image'));
    END",
    c"CREATE TRIGGER retire_delivery AFTER UPDATE OF state ON commits WHEN NEW.state='retired' BEGIN
        UPDATE deliveries SET acknowledged=1 WHERE (intent,position) IN (
           SELECT intent,position FROM delivery_materials WHERE publication=NEW.publication AND item IS NULL);
    END",
    c"CREATE INDEX interrupted_delivery ON deliveries(intent,position) WHERE acknowledged=0 AND (outcome IS NULL OR outcome IN ('unknown','failed'))",
    c"CREATE TABLE executions(
        id TEXT PRIMARY KEY, publication TEXT NOT NULL UNIQUE, operation TEXT NOT NULL,
        definition TEXT NOT NULL, created REAL NOT NULL, receipt BLOB, frame_seconds REAL CHECK(frame_seconds>=0)
    ) WITHOUT ROWID",
    c"CREATE TABLE inputs(
        execution TEXT REFERENCES executions(id) ON DELETE CASCADE,
        position INTEGER CHECK(position >= 0), item TEXT NOT NULL, version INTEGER NOT NULL,
        occurrence TEXT, role TEXT NOT NULL, representation TEXT NOT NULL,
        start INTEGER, end INTEGER, member INTEGER,
        source_position INTEGER NOT NULL CHECK(source_position>=0), ocr_revision BLOB,
        CHECK((representation='ocr_text')=(ocr_revision IS NOT NULL)),
        CHECK(ocr_revision IS NULL OR length(ocr_revision)=32),
        PRIMARY KEY(execution,position),
        CHECK((start IS NULL AND end IS NULL) OR (start IS NOT NULL AND end IS NOT NULL AND start >= 0 AND start < end)),
        FOREIGN KEY(item,version) REFERENCES revisions(item,version) ON DELETE CASCADE,
        CHECK((occurrence IS NULL)=(member IS NULL)),
        FOREIGN KEY(item,version,occurrence,member) REFERENCES occurrences(item,version,id,member) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE INDEX by_input ON inputs(item,version,occurrence)",
    c"CREATE TABLE outputs(
        execution TEXT REFERENCES executions(id) ON DELETE CASCADE,
        position INTEGER CHECK(position >= 0), item TEXT NOT NULL, version INTEGER NOT NULL,
        input_position INTEGER CHECK(input_position>=0),
        PRIMARY KEY(execution,position), UNIQUE(item,version),
        FOREIGN KEY(item,version) REFERENCES revisions(item,version) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE INDEX output_uses ON outputs(execution,input_position)",
    // A result uses either the whole execution or one exact use. If a
    // single use is removed the result must never acquire another parent.
    c"CREATE VIEW result_inputs AS
        SELECT o.item AS output_item,o.version AS output_version,o.position AS output_position,i.*
        FROM outputs o JOIN inputs i ON o.execution=i.execution
        AND (o.input_position IS NULL OR o.input_position=i.position)",
    c"CREATE TABLE chat_turns(
        id TEXT PRIMARY KEY REFERENCES executions(id),
        conversation TEXT NOT NULL REFERENCES records(id) ON DELETE CASCADE,
        position INTEGER NOT NULL CHECK(position>=0), finished BLOB,
        answer TEXT UNIQUE REFERENCES records(id) ON DELETE RESTRICT,
        digest BLOB NOT NULL, final_key TEXT NOT NULL UNIQUE REFERENCES commits(publication),
        checkpoint TEXT NOT NULL DEFAULT '', sequence INTEGER NOT NULL DEFAULT 0, retry_of TEXT,
        UNIQUE(conversation,position)
    ) WITHOUT ROWID",
    c"CREATE TRIGGER forget_turn AFTER DELETE ON chat_turns BEGIN
         DELETE FROM inputs WHERE execution=OLD.id;
         UPDATE commits SET state='retired', fingerprint=NULL WHERE publication=OLD.final_key AND state='pending';
         UPDATE commits SET fingerprint=NULL WHERE publication=OLD.id OR publication=OLD.final_key;
         UPDATE executions SET receipt=NULL WHERE id=OLD.id;
       END",
    c"CREATE TABLE image_permits(
        item TEXT PRIMARY KEY REFERENCES pending_writes(id) ON DELETE CASCADE,
        publication TEXT NOT NULL UNIQUE REFERENCES commits(publication)
    ) WITHOUT ROWID",
    c"CREATE TRIGGER retire_image AFTER DELETE ON image_permits BEGIN
        UPDATE commits SET state='retired',fingerprint=NULL WHERE publication=OLD.publication AND state='pending';
    END",
    c"CREATE TABLE inherited_images(
        publication TEXT PRIMARY KEY REFERENCES commits(publication), intent BLOB NOT NULL, fingerprint BLOB NOT NULL
    ) WITHOUT ROWID",
    c"CREATE TABLE inherited_layers(
        publication TEXT REFERENCES inherited_images(publication) ON DELETE CASCADE,
        digest TEXT,bytes BLOB NOT NULL,PRIMARY KEY(publication,digest)
    ) WITHOUT ROWID",
    c"CREATE TABLE pending_derivations(
        item TEXT PRIMARY KEY REFERENCES pending_writes(id) ON DELETE CASCADE,
        execution TEXT UNIQUE NOT NULL REFERENCES executions(id), version INTEGER NOT NULL, digest TEXT NOT NULL
    ) WITHOUT ROWID",
    c"CREATE TRIGGER cancel_derivation AFTER DELETE ON pending_derivations
       WHEN NOT EXISTS(SELECT 1 FROM outputs WHERE execution=OLD.execution)
       BEGIN
         UPDATE commits SET state='retired',fingerprint=NULL WHERE publication=(SELECT publication FROM executions WHERE id=OLD.execution) AND state='pending';
         DELETE FROM inputs WHERE execution=OLD.execution;
         UPDATE executions SET receipt=NULL WHERE id=OLD.execution;
       END",
    c"CREATE TRIGGER forget_receipt BEFORE DELETE ON revisions BEGIN
        DELETE FROM pending_writes WHERE id IN (
             SELECT p.item FROM pending_derivations p JOIN inputs i ON i.execution=p.execution
             WHERE i.item=OLD.item AND i.version=OLD.version);
        UPDATE executions SET receipt=NULL WHERE id IN (
            SELECT execution FROM inputs WHERE item=OLD.item AND version=OLD.version
            UNION SELECT execution FROM outputs WHERE item=OLD.item AND version=OLD.version);
        UPDATE ranking SET change=change+1 WHERE item=OLD.item;
    END",
    c"CREATE TRIGGER retire_inputs AFTER DELETE ON outputs
       WHEN NOT EXISTS(SELECT 1 FROM outputs WHERE execution=OLD.execution AND input_position IS NULL)
       BEGIN
         DELETE FROM inputs WHERE execution=OLD.execution
            AND NOT EXISTS(SELECT 1 FROM outputs o WHERE o.execution=OLD.execution AND o.input_position=inputs.position);
       END",
];
