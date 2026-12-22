use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

use percent_encoding::percent_decode_str;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use crate::{
    converter::{markdown2html, xml2html},
    domain::Post,
    sqlite::{Mode, Sqlite},
};

use super::{
    FORMAT_VERSION, SearchError, SourceKind, is_current,
    text::{normalize_whitespace, plain_html, terms},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchScope {
    All,
    Bootstrap,
    Static,
    Blog,
    Apache,
    Downloads,
    Pages,
}

impl SearchScope {
    #[must_use]
    pub const fn includes(self, kind: SourceKind) -> bool {
        matches!(
            (self, kind),
            (Self::All, _)
                | (Self::Bootstrap, SourceKind::Post | SourceKind::Download)
                | (Self::Static, SourceKind::Apache | SourceKind::Page)
                | (Self::Blog, SourceKind::Post)
                | (Self::Apache, SourceKind::Apache)
                | (Self::Downloads, SourceKind::Download)
                | (Self::Pages, SourceKind::Page)
        )
    }

    fn kinds(self) -> impl Iterator<Item = SourceKind> {
        SourceKind::ALL
            .into_iter()
            .filter(move |&kind| self.includes(kind))
    }
}

/// A public document extracted from the source inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceDocument {
    pub kind: SourceKind,
    pub key: String,
    pub url: String,
    pub title: String,
    pub keywords: String,
    pub body: String,
    pub download_id: Option<i64>,
}

#[derive(Debug, Default)]
pub struct IndexReport {
    pub changed: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub ready: bool,
}

/// A reservation for a refresh. Obtain the reservation before taking the
/// external inventory snapshot and consume it by committing that snapshot.
pub struct SearchIndexer {
    conn: Connection,
    scope: SearchScope,
    reservations: Vec<(SourceKind, i64)>,
}

impl SearchIndexer {
    /// Checks the last committed refresh state for a scope.
    pub fn is_current(path: &Path, scope: SearchScope) -> Result<bool, SearchError> {
        read_snapshot(path, |tx| is_current(tx, scope))
    }

    /// Checks a complete download inventory against one read-only SQLite snapshot.
    pub fn downloads_current(path: &Path, sources: &[SourceDocument]) -> Result<bool, SearchError> {
        validate(SearchScope::Downloads, sources)?;
        read_snapshot(path, |tx| {
            Ok(is_settled(tx, SearchScope::Downloads)?
                && download_manifest_matches(tx, sources)?
                && indexed_downloads_match(tx)?)
        })
    }

    /// Loads Apache and page documents and reserves a refresh only if they changed.
    pub fn begin_static_if_needed(
        path: &Path,
        load: impl FnOnce() -> anyhow::Result<Vec<SourceDocument>>,
    ) -> anyhow::Result<Option<(Self, Vec<SourceDocument>)>> {
        let reader = open_read_only(path)?;
        let observed = reader
            .as_ref()
            .map(static_generations)
            .transpose()?
            .unwrap_or_default();
        let sources = load()?;
        let scope = SearchScope::Static;
        validate(scope, &sources)?;
        if let Some(mut reader) = reader
            && static_snapshot_matches(&mut reader, observed, &sources)?
        {
            return Ok(None);
        }

        let mut conn = Sqlite::open(path, Mode::ReadWrite)?.into_connection();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        verify_static_generations(&tx, observed)?;
        let reservations = reserve(&tx, scope)?;
        tx.commit()?;
        Ok(Some((
            Self {
                conn,
                scope,
                reservations,
            },
            sources,
        )))
    }

    pub fn begin(path: &Path, scope: SearchScope) -> Result<Self, SearchError> {
        let mut conn = Sqlite::open(path, Mode::ReadWrite)?.into_connection();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reservations = reserve(&tx, scope)?;
        tx.commit()?;

        Ok(Self {
            conn,
            scope,
            reservations,
        })
    }

    /// Reserves bootstrap only when its required sources have not been indexed
    /// or a legacy writer invalidated indexed content.
    pub fn begin_bootstrap_if_needed(path: &Path) -> Result<Option<Self>, SearchError> {
        let scope = SearchScope::Bootstrap;
        if Self::is_current(path, scope)? {
            return Ok(None);
        }
        let mut conn = Sqlite::open(path, Mode::ReadWrite)?.into_connection();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if is_current(&tx, scope)? {
            return Ok(None);
        }
        let reservations = reserve(&tx, scope)?;
        tx.commit()?;
        Ok(Some(Self {
            conn,
            scope,
            reservations,
        }))
    }

    pub fn reconcile(mut self, sources: &[SourceDocument]) -> Result<IndexReport, SearchError> {
        validate(self.scope, sources)?;
        let static_documents: Vec<_> = sources
            .iter()
            .filter(|doc| doc.kind != SourceKind::Download)
            .cloned()
            .map(IndexedDocument::new)
            .collect();

        self.conn.execute_batch(
            "CREATE TEMP TABLE search_seen (
                 kind TEXT NOT NULL, source_key TEXT NOT NULL, PRIMARY KEY (kind, source_key)
             ) WITHOUT ROWID",
        )?;
        let tx = self.conn.transaction()?;
        {
            let mut statement = tx.prepare("INSERT INTO search_seen VALUES (?1, ?2)")?;
            for doc in sources {
                statement.execute(params![doc.kind.as_str(), doc.key])?;
            }
        }
        tx.commit()?;

        // Render outside the write transaction, then verify that the snapshot
        // still matches the authoritative posts before installing any rows.
        for _ in 0..8 {
            let snapshot = if self.scope.includes(SourceKind::Post) {
                Some(PostSnapshot::read(
                    &mut self.conn,
                    self.scope != SearchScope::Bootstrap,
                )?)
            } else {
                None
            };
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            verify_reservations(&tx, &self.reservations)?;
            if let Some(snapshot) = &snapshot
                && snapshot.revision != post_revision(&tx)?
            {
                continue;
            }

            let mut report = IndexReport::default();
            if let Some(snapshot) = snapshot {
                report.removed += tx.execute(
                    "DELETE FROM search_document AS d WHERE d.kind = 'post' AND NOT EXISTS (
                         SELECT 1 FROM post AS p
                         WHERE p.id = CAST(d.source_key AS INTEGER) AND p.is_public = 1
                     )",
                    [],
                )?;
                report.unchanged += snapshot.already_indexed;
                for document in snapshot.documents {
                    report.record(document.store_post(&tx)?);
                }
            }
            for document in &static_documents {
                report.record(document.store(&tx)?);
            }
            for kind in self.scope.kinds().filter(|kind| *kind != SourceKind::Post) {
                report.removed += remove_absent(&tx, kind)?;
            }
            if self.scope.includes(SourceKind::Download) {
                reconcile_downloads(&tx, sources, &mut report)?;
            }
            for (kind, generation) in &self.reservations {
                tx.execute(
                    "UPDATE search_state SET indexed_generation = ?2, format_version = ?3 WHERE kind = ?1",
                    params![kind.as_str(), generation, FORMAT_VERSION],
                )?;
            }

            report.ready = is_current(&tx, SearchScope::All)?;
            tx.commit()?;
            return Ok(report);
        }

        Err(SearchError::ConcurrentPostChanges)
    }
}

fn read_snapshot(
    path: &Path,
    check: impl FnOnce(&Connection) -> rusqlite::Result<bool>,
) -> Result<bool, SearchError> {
    let Some(mut connection) = open_read_only(path)? else {
        return Ok(false);
    };
    let tx = connection.transaction()?;
    Ok(check(&tx)?)
}

fn open_read_only(path: &Path) -> Result<Option<Connection>, SearchError> {
    if !path.try_exists()? {
        return Ok(None);
    }
    Ok(Some(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?))
}

fn static_generations(conn: &Connection) -> rusqlite::Result<[i64; 2]> {
    let migrated: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'search_state' AND type = 'table')",
        [],
        |row| row.get(0),
    )?;
    if !migrated {
        return Ok([0; 2]);
    }
    conn.query_row(
        "SELECT apache.requested_generation, page.requested_generation
         FROM search_state AS apache CROSS JOIN search_state AS page
         WHERE apache.kind = 'apache' AND page.kind = 'page'",
        [],
        |row| Ok([row.get(0)?, row.get(1)?]),
    )
}

fn verify_static_generations(conn: &Connection, observed: [i64; 2]) -> Result<(), SearchError> {
    if static_generations(conn)? != observed {
        return Err(SearchError::Superseded);
    }
    Ok(())
}

fn static_snapshot_matches(
    conn: &mut Connection,
    observed: [i64; 2],
    sources: &[SourceDocument],
) -> Result<bool, SearchError> {
    // Generate terms before acquiring SQLite's shared read lock.
    let mut expected = HashMap::<_, HashMap<_, _>>::new();
    for doc in sources {
        expected
            .entry(doc.kind)
            .or_default()
            .insert(doc.key.as_str(), IndexedDocument::new(doc.clone()));
    }
    let tx = conn.transaction()?;
    verify_static_generations(&tx, observed)?;
    Ok(is_settled(&tx, SearchScope::Static)? && indexed_static_matches(&tx, expected)?)
}

fn is_settled(conn: &Connection, scope: SearchScope) -> rusqlite::Result<bool> {
    if !is_current(conn, scope)? {
        return Ok(false);
    }
    let mut statement = conn.prepare(
        "SELECT requested_generation = indexed_generation FROM search_state WHERE kind = ?1",
    )?;
    for kind in scope.kinds() {
        if !statement.query_row([kind.as_str()], |row| row.get::<_, bool>(0))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn reserve(conn: &Connection, scope: SearchScope) -> Result<Vec<(SourceKind, i64)>, SearchError> {
    let mut statement = conn.prepare_cached(
        "UPDATE search_state SET requested_generation = requested_generation + 1
         WHERE kind = ?1 AND format_version <= ?2 RETURNING requested_generation",
    )?;
    scope
        .kinds()
        .map(|kind| {
            let generation = statement
                .query_row(params![kind.as_str(), FORMAT_VERSION], |row| row.get(0))
                .optional()?
                .ok_or(SearchError::Superseded)?;
            Ok((kind, generation))
        })
        .collect()
}

fn verify_reservations(
    conn: &Connection,
    reservations: &[(SourceKind, i64)],
) -> Result<(), SearchError> {
    let mut statement = conn.prepare_cached(
        "SELECT requested_generation, format_version FROM search_state WHERE kind = ?1",
    )?;
    for (kind, generation) in reservations {
        let (latest, version) = statement.query_row([kind.as_str()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?;
        if *generation != latest || version > FORMAT_VERSION {
            return Err(SearchError::Superseded);
        }
    }
    Ok(())
}

fn validate(scope: SearchScope, sources: &[SourceDocument]) -> Result<(), SearchError> {
    let mut seen = HashSet::with_capacity(sources.len());
    for doc in sources {
        if doc.kind == SourceKind::Post
            || !scope.includes(doc.kind)
            || doc.key.trim().is_empty()
            || !doc.url.starts_with('/')
            || doc.url.starts_with("//")
            || doc.url.contains('\\')
            || doc.url.chars().any(|c| c.is_control() || c.is_whitespace())
            || doc.title.trim().is_empty()
            || (doc.kind == SourceKind::Download) != doc.download_id.is_some()
            || !seen.insert((doc.kind, doc.key.as_str()))
        {
            return Err(SearchError::InvalidDocument {
                kind: doc.kind,
                key: doc.key.clone(),
            });
        }
    }
    Ok(())
}

impl IndexReport {
    fn record(&mut self, updated: bool) {
        if updated {
            self.changed += 1;
        } else {
            self.unchanged += 1;
        }
    }
}

fn remove_absent(tx: &Transaction, kind: SourceKind) -> rusqlite::Result<usize> {
    tx.execute(
        "DELETE FROM search_document AS d WHERE d.kind = ?1 AND NOT EXISTS (
             SELECT 1 FROM search_seen AS s WHERE s.kind = d.kind AND s.source_key = d.source_key
         )",
        [kind.as_str()],
    )
}

fn reconcile_downloads(
    tx: &Transaction,
    sources: &[SourceDocument],
    report: &mut IndexReport,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM search_download AS d WHERE NOT EXISTS (
             SELECT 1 FROM search_seen AS s WHERE s.kind = 'download' AND s.source_key = d.source_key
         )",
        [],
    )?;

    let mut save_manifest = tx.prepare_cached(
        "INSERT INTO search_download (source_key, download_id, url, title, keywords, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(source_key) DO UPDATE SET
             (download_id, url, title, keywords, body) =
                 (excluded.download_id, excluded.url, excluded.title, excluded.keywords, excluded.body)
         WHERE (download_id, url, title, keywords, body)
            IS NOT (excluded.download_id, excluded.url, excluded.title, excluded.keywords, excluded.body)",
    )?;

    for doc in sources {
        let Some(id) = doc.download_id else { continue };
        save_manifest.execute(params![
            doc.key,
            id,
            doc.url,
            doc.title,
            doc.keywords,
            doc.body
        ])?;
    }
    // A replacement may reuse a key with a different file id.
    report.removed += tx.execute(
        "DELETE FROM search_document AS d WHERE d.kind = 'download' AND NOT EXISTS (
             SELECT 1 FROM search_download AS m JOIN file ON file.id = m.download_id
             WHERE m.source_key = d.source_key
         )",
        [],
    )?;
    let mut query = tx.prepare_cached(&format!("{DOWNLOADS_QUERY} ORDER BY m.source_key"))?;
    let rows = query.query_map([], map_download)?;
    for document in rows {
        report.record(IndexedDocument::new(document?).store(tx)?);
    }
    tx.execute("DELETE FROM search_download_pending", [])?;
    Ok(())
}

const DOWNLOADS_QUERY: &str =
    "SELECT m.source_key, m.url, COALESCE(NULLIF(trim(file.title), ''), m.title),
            m.keywords, m.body, m.download_id
     FROM search_download AS m JOIN file ON file.id = m.download_id";

fn download_manifest_matches(
    conn: &Connection,
    sources: &[SourceDocument],
) -> rusqlite::Result<bool> {
    let mut supplied: HashMap<_, _> = sources.iter().map(|doc| (doc.key.as_str(), doc)).collect();
    let mut statement = conn.prepare(
        "SELECT source_key, url, title, keywords, body, download_id FROM search_download",
    )?;
    for row in statement.query_map([], map_download)? {
        let manifest = row?;
        if supplied.remove(manifest.key.as_str()) != Some(&manifest) {
            return Ok(false);
        }
    }
    Ok(supplied.is_empty())
}

fn indexed_downloads_match(conn: &Connection) -> rusqlite::Result<bool> {
    let mut source_statement = conn.prepare(&format!("{DOWNLOADS_QUERY} ORDER BY m.source_key"))?;
    let mut indexed_statement = conn.prepare(&format!(
        "{INDEXED_DOCUMENTS_QUERY} WHERE kind = 'download' ORDER BY source_key"
    ))?;
    let sources = source_statement.query_map([], map_download)?;
    let mut indexed = indexed_statement.query_map([], IndexedDocument::from_row)?;
    for source in sources {
        if indexed.next().transpose()? != Some(IndexedDocument::new(source?)) {
            return Ok(false);
        }
    }
    Ok(indexed.next().transpose()?.is_none())
}

const INDEXED_DOCUMENTS_QUERY: &str = "SELECT source_key, url, title, keywords, body, download_id,
            identifier_terms, title_terms, keyword_terms, body_terms, exact_terms, kind
     FROM search_document";

fn indexed_static_matches(
    conn: &Connection,
    mut expected: HashMap<SourceKind, HashMap<&str, IndexedDocument>>,
) -> rusqlite::Result<bool> {
    let mut statement = conn.prepare(&format!(
        "{INDEXED_DOCUMENTS_QUERY} WHERE kind IN ('apache', 'page')"
    ))?;
    for row in statement.query_map([], IndexedDocument::from_row)? {
        let indexed = row?;
        let matching = expected
            .get_mut(&indexed.source.kind)
            .and_then(|by_key| by_key.remove(indexed.source.key.as_str()));
        if matching != Some(indexed) {
            return Ok(false);
        }
    }
    Ok(expected.values().all(HashMap::is_empty))
}

fn map_download(row: &rusqlite::Row) -> rusqlite::Result<SourceDocument> {
    map_source(row, SourceKind::Download)
}

fn map_source(row: &rusqlite::Row, kind: SourceKind) -> rusqlite::Result<SourceDocument> {
    Ok(SourceDocument {
        kind,
        key: row.get(0)?,
        url: row.get(1)?,
        title: row.get(2)?,
        keywords: row.get(3)?,
        body: row.get(4)?,
        download_id: row.get(5)?,
    })
}

pub(crate) fn refresh_download(tx: &Transaction, id: i64) -> rusqlite::Result<()> {
    let mut statement =
        tx.prepare_cached(&format!("{DOWNLOADS_QUERY} WHERE m.download_id = ?1"))?;
    let rows = statement.query_map([id], map_download)?;
    for document in rows {
        IndexedDocument::new(document?).store(tx)?;
    }
    tx.execute(
        "DELETE FROM search_download_pending WHERE download_id = ?1",
        [id],
    )?;
    Ok(())
}

struct PostSnapshot {
    revision: i64,
    already_indexed: usize,
    documents: Vec<IndexedDocument>,
}

impl PostSnapshot {
    fn read(conn: &mut Connection, check_all: bool) -> rusqlite::Result<Self> {
        let tx = conn.transaction()?;
        let (revision, format): (i64, i64) = tx.query_row(
            "SELECT revision, format_version FROM search_state WHERE kind = 'post'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let check_all = check_all || format != FORMAT_VERSION;
        let indexed = if check_all {
            0
        } else {
            tx.query_row(
                "SELECT count(*) FROM search_document WHERE kind = 'post'",
                [],
                |row| {
                    let count = row.get::<_, i64>(0)?;
                    usize::try_from(count)
                        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, count))
                },
            )?
        };
        let pending = {
            let mut statement = tx.prepare_cached(
                "SELECT p.id, p.title, p.short_text, p.text, COALESCE(p.markdown, 0),
                        COALESCE(
                            (SELECT group_concat(tag, ' ' ORDER BY tag)
                             FROM post_tag WHERE post_id = p.id), ''
                        )
                 FROM post AS p
                 WHERE p.is_public = 1 AND (?1 OR NOT EXISTS (
                     SELECT 1 FROM search_document AS d
                     WHERE d.kind = 'post' AND d.source_key = CAST(p.id AS TEXT)
                 ))",
            )?;
            statement
                .query_map([check_all], |row| {
                    Ok(PostSource {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        short_text: row.get(2)?,
                        text: row.get(3)?,
                        markdown: row.get(4)?,
                        tags: row.get(5)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;

        Ok(Self {
            revision,
            already_indexed: indexed,
            documents: pending.into_iter().map(PostSource::prepare).collect(),
        })
    }
}

fn post_revision(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT revision FROM search_state WHERE kind = 'post'",
        [],
        |row| row.get(0),
    )
}

struct PostSource {
    id: i64,
    title: String,
    short_text: String,
    text: String,
    markdown: bool,
    tags: String,
}

impl PostSource {
    fn prepare(self) -> IndexedDocument {
        post_document(
            self.id,
            &self.title,
            &self.short_text,
            &self.text,
            self.markdown,
            self.tags,
        )
    }
}

pub(crate) fn prepare_post(post: &Post) -> Option<IndexedDocument> {
    post.is_public.then(|| {
        let mut tags = post.tags.iter().map(String::as_str).collect::<Vec<_>>();
        tags.sort_unstable();
        tags.dedup();
        post_document(
            post.id,
            &post.title,
            &post.short_text,
            &post.text,
            post.markdown,
            tags.join(" "),
        )
    })
}

fn post_document(
    id: i64,
    title: &str,
    short_text: &str,
    text: &str,
    markdown: bool,
    tags: String,
) -> IndexedDocument {
    let mut body = post_text(text, markdown);
    let teaser = post_text(short_text, markdown);
    if !teaser.is_empty() && !body.starts_with(&teaser) {
        body = if body.is_empty() {
            teaser
        } else {
            format!("{teaser} {body}")
        };
    }
    IndexedDocument::new(SourceDocument {
        kind: SourceKind::Post,
        key: id.to_string(),
        url: format!("/blog/{id}.html"),
        title: title.to_owned(),
        keywords: tags,
        body,
        download_id: None,
    })
}

fn post_text(text: &str, markdown: bool) -> String {
    let html = if markdown {
        markdown2html(text).ok()
    } else if text.starts_with("<?xml") {
        xml2html(text).ok()
    } else {
        None
    };
    plain_html(html.as_deref().unwrap_or(text))
}

#[derive(Eq, PartialEq)]
pub(crate) struct IndexedDocument {
    source: SourceDocument,
    identifier_terms: String,
    title_terms: String,
    keyword_terms: String,
    body_terms: String,
    exact_terms: String,
}

impl IndexedDocument {
    fn from_row(row: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self {
            source: map_source(row, SourceKind::from_row(row, 11)?)?,
            identifier_terms: row.get(6)?,
            title_terms: row.get(7)?,
            keyword_terms: row.get(8)?,
            body_terms: row.get(9)?,
            exact_terms: row.get(10)?,
        })
    }

    fn new(mut source: SourceDocument) -> Self {
        source.title = normalize_whitespace(&source.title);
        source.keywords = normalize_whitespace(&source.keywords);
        source.body = normalize_whitespace(&source.body);

        let identifier_terms = identifier_terms(&source);
        let mut exact_terms = BTreeSet::new();
        let title_terms = field_terms(&source.title, &mut exact_terms, true);
        let keyword_terms = field_terms(&source.keywords, &mut exact_terms, true);
        let body_terms = field_terms(&source.body, &mut exact_terms, false);
        let exact_terms = exact_terms.into_iter().collect::<Vec<_>>().join(" ");
        Self {
            source,
            identifier_terms,
            title_terms,
            keyword_terms,
            body_terms,
            exact_terms: format!(" {exact_terms} "),
        }
    }

    pub(crate) fn store_post(&self, tx: &Transaction) -> rusqlite::Result<bool> {
        let updated = self.store(tx)?;
        tx.execute(
            "DELETE FROM search_post_pending WHERE post_id = CAST(?1 AS INTEGER)",
            [&self.source.key],
        )?;
        Ok(updated)
    }

    fn store(&self, tx: &Transaction) -> rusqlite::Result<bool> {
        let mut statement = tx.prepare_cached(
            "INSERT INTO search_document (
                 kind, source_key, url, title, keywords, body,
                 identifier_terms, title_terms, keyword_terms, body_terms, exact_terms, download_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(kind, source_key) DO UPDATE SET
                 (url, title, keywords, body, identifier_terms, title_terms,
                  keyword_terms, body_terms, exact_terms, download_id) =
                 (excluded.url, excluded.title, excluded.keywords, excluded.body, excluded.identifier_terms,
                  excluded.title_terms, excluded.keyword_terms, excluded.body_terms, excluded.exact_terms, excluded.download_id)
             WHERE (url, title, keywords, body, identifier_terms, title_terms,
                    keyword_terms, body_terms, exact_terms, download_id)
                 IS NOT (excluded.url, excluded.title, excluded.keywords, excluded.body, excluded.identifier_terms,
                         excluded.title_terms, excluded.keyword_terms, excluded.body_terms, excluded.exact_terms, excluded.download_id)",
        )?;
        let source = &self.source;
        Ok(statement.execute(params![
            source.kind.as_str(),
            source.key,
            source.url,
            source.title,
            source.keywords,
            source.body,
            self.identifier_terms,
            self.title_terms,
            self.keyword_terms,
            self.body_terms,
            self.exact_terms,
            source.download_id
        ])? != 0)
    }
}

fn identifier_terms(source: &SourceDocument) -> String {
    if source.kind == SourceKind::Post {
        return String::new();
    }
    let identifier = if let Some((_, fragment)) = source
        .url
        .split_once('#')
        .filter(|(_, fragment)| !fragment.is_empty())
    {
        fragment
    } else {
        let path = source
            .url
            .split_once('?')
            .map_or(source.url.as_str(), |(path, _)| path);
        let last = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        last.strip_suffix(".html").unwrap_or(last)
    };
    let decoded = percent_decode_str(identifier).decode_utf8_lossy();
    // Queries match stems, while ranking compares exact identifiers.
    let identifiers = terms(&decoded)
        .flat_map(|term| {
            let stem = (term.stem != term.exact).then_some(term.stem);
            std::iter::once(term.exact).chain(stem)
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!(" {identifiers} ")
}

fn field_terms(text: &str, exact: &mut BTreeSet<String>, primary: bool) -> String {
    terms(text)
        .flat_map(|term| {
            if primary || term.technical {
                exact.insert(term.exact);
            }
            std::iter::once(term.stem).chain(term.aliases)
        })
        .collect::<Vec<_>>()
        .join(" ")
}
