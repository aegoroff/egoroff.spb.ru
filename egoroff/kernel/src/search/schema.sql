CREATE TABLE search_state (
    kind TEXT PRIMARY KEY CHECK (kind IN ('post', 'apache', 'download', 'page')),
    requested_generation INTEGER NOT NULL DEFAULT 0,
    indexed_generation INTEGER NOT NULL DEFAULT 0,
    format_version INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 0,
    CHECK (indexed_generation >= 0 AND indexed_generation <= requested_generation),
    CHECK ((indexed_generation = 0 AND format_version = 0)
        OR (indexed_generation > 0 AND format_version > 0))
) STRICT;

INSERT INTO search_state (kind) VALUES ('post'), ('apache'), ('download'), ('page');

CREATE TABLE search_document (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL REFERENCES search_state(kind),
    source_key TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    keywords TEXT NOT NULL,
    body TEXT NOT NULL,
    identifier_terms TEXT NOT NULL,
    title_terms TEXT NOT NULL,
    keyword_terms TEXT NOT NULL,
    body_terms TEXT NOT NULL,
    exact_terms TEXT NOT NULL,
    download_id INTEGER,
    UNIQUE (kind, source_key)
) STRICT;

CREATE INDEX search_document_download_id ON search_document(download_id) WHERE download_id IS NOT NULL;

CREATE TABLE search_download (
    source_key TEXT PRIMARY KEY,
    download_id INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    keywords TEXT NOT NULL,
    body TEXT NOT NULL
) STRICT;

CREATE INDEX search_download_id ON search_download(download_id);

CREATE TABLE search_post_pending (
    post_id INTEGER PRIMARY KEY
) STRICT;

CREATE TABLE search_download_pending (
    download_id INTEGER PRIMARY KEY
) STRICT;

CREATE VIRTUAL TABLE search_fts USING fts5(
    identifier_terms, title_terms, keyword_terms, body_terms,
    content='search_document', content_rowid='id',
    tokenize='unicode61 remove_diacritics 0'
);

CREATE TRIGGER search_document_insert AFTER INSERT ON search_document BEGIN
    INSERT INTO search_fts (rowid, identifier_terms, title_terms, keyword_terms, body_terms)
    VALUES (new.id, new.identifier_terms, new.title_terms, new.keyword_terms, new.body_terms);
END;

CREATE TRIGGER search_document_update
AFTER UPDATE OF identifier_terms, title_terms, keyword_terms, body_terms ON search_document
WHEN (old.identifier_terms, old.title_terms, old.keyword_terms, old.body_terms)
     IS NOT (new.identifier_terms, new.title_terms, new.keyword_terms, new.body_terms)
BEGIN
    INSERT INTO search_fts (search_fts, rowid, identifier_terms, title_terms, keyword_terms, body_terms)
    VALUES ('delete', old.id, old.identifier_terms, old.title_terms, old.keyword_terms, old.body_terms);
    INSERT INTO search_fts (rowid, identifier_terms, title_terms, keyword_terms, body_terms)
    VALUES (new.id, new.identifier_terms, new.title_terms, new.keyword_terms, new.body_terms);
END;

CREATE TRIGGER search_document_delete AFTER DELETE ON search_document BEGIN
    INSERT INTO search_fts (search_fts, rowid, identifier_terms, title_terms, keyword_terms, body_terms)
    VALUES ('delete', old.id, old.identifier_terms, old.title_terms, old.keyword_terms, old.body_terms);
END;

-- Fence backfill snapshots and invalidate stale content even during a rolling
-- deployment when a writer still uses the previous schema's CRUD statements.
CREATE TRIGGER search_post_insert AFTER INSERT ON post BEGIN
    DELETE FROM search_document WHERE kind = 'post' AND source_key = CAST(new.id AS TEXT);
    DELETE FROM search_post_pending WHERE post_id = new.id;
    INSERT INTO search_post_pending SELECT new.id WHERE new.is_public = 1 ON CONFLICT DO NOTHING;
    UPDATE search_state SET revision = revision + 1 WHERE kind = 'post';
END;

CREATE TRIGGER search_post_update AFTER UPDATE ON post
WHEN (old.is_public = 1 OR new.is_public = 1)
 AND (old.id, old.title, old.short_text, old.text, old.markdown, old.is_public)
     IS NOT (new.id, new.title, new.short_text, new.text, new.markdown, new.is_public)
BEGIN
    DELETE FROM search_document WHERE kind = 'post' AND source_key = CAST(old.id AS TEXT);
    DELETE FROM search_post_pending WHERE post_id = old.id;
    INSERT INTO search_post_pending SELECT new.id WHERE new.is_public = 1 ON CONFLICT DO NOTHING;
    UPDATE search_state SET revision = revision + 1 WHERE kind = 'post';
END;

CREATE TRIGGER search_post_delete AFTER DELETE ON post WHEN old.is_public = 1 BEGIN
    DELETE FROM search_document WHERE kind = 'post' AND source_key = CAST(old.id AS TEXT);
    DELETE FROM search_post_pending WHERE post_id = old.id;
    UPDATE search_state SET revision = revision + 1 WHERE kind = 'post';
END;

CREATE TRIGGER search_tag_insert AFTER INSERT ON post_tag
WHEN EXISTS (SELECT 1 FROM post WHERE id = new.post_id AND is_public = 1)
BEGIN
    DELETE FROM search_document WHERE kind = 'post' AND source_key = CAST(new.post_id AS TEXT);
    INSERT INTO search_post_pending VALUES (new.post_id) ON CONFLICT DO NOTHING;
    UPDATE search_state SET revision = revision + 1 WHERE kind = 'post';
END;

CREATE TRIGGER search_tag_delete AFTER DELETE ON post_tag
WHEN EXISTS (SELECT 1 FROM post WHERE id = old.post_id AND is_public = 1)
BEGIN
    DELETE FROM search_document WHERE kind = 'post' AND source_key = CAST(old.post_id AS TEXT);
    INSERT INTO search_post_pending VALUES (old.post_id) ON CONFLICT DO NOTHING;
    UPDATE search_state SET revision = revision + 1 WHERE kind = 'post';
END;

CREATE TRIGGER search_tag_update AFTER UPDATE ON post_tag
WHEN (old.post_id, old.tag) IS NOT (new.post_id, new.tag)
 AND EXISTS (SELECT 1 FROM post WHERE id IN (old.post_id, new.post_id) AND is_public = 1)
BEGIN
    DELETE FROM search_document
    WHERE kind = 'post' AND source_key IN (CAST(old.post_id AS TEXT), CAST(new.post_id AS TEXT));
    INSERT INTO search_post_pending SELECT id FROM post
        WHERE id IN (old.post_id, new.post_id) AND is_public = 1 ON CONFLICT DO NOTHING;
    UPDATE search_state SET revision = revision + 1 WHERE kind = 'post';
END;

CREATE TRIGGER search_file_delete AFTER DELETE ON file BEGIN
    DELETE FROM search_document WHERE download_id = old.id;
    DELETE FROM search_download_pending WHERE download_id = old.id;
END;

CREATE TRIGGER search_file_insert AFTER INSERT ON file
WHEN EXISTS (SELECT 1 FROM search_download WHERE download_id = new.id)
BEGIN
    DELETE FROM search_document WHERE download_id = new.id;
    INSERT INTO search_download_pending VALUES (new.id) ON CONFLICT DO NOTHING;
END;

CREATE TRIGGER search_file_update AFTER UPDATE OF id, title ON file
WHEN (old.id, old.title) IS NOT (new.id, new.title)
BEGIN
    DELETE FROM search_document WHERE download_id = old.id;
    DELETE FROM search_download_pending WHERE download_id = old.id;
    INSERT INTO search_download_pending
    SELECT new.id WHERE EXISTS (SELECT 1 FROM search_download WHERE download_id = new.id)
    ON CONFLICT DO NOTHING;
END;
