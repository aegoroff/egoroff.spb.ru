use std::{path::Path, time::Instant};

use rusqlite::{Connection, OpenFlags, params};
use thiserror::Error;
use utoipa::ToSchema;

mod index;
#[cfg(test)]
mod tests;
mod text;

pub use index::{IndexReport, SearchIndexer, SearchScope, SourceDocument};
pub(crate) use index::{IndexedDocument, prepare_post, refresh_download};
pub use text::plain_html;

pub(crate) const MIGRATION: &str = include_str!("schema.sql");
/// Increase whenever the stored terms change, so an older index is rebuilt.
const FORMAT_VERSION: i64 = 2;
const PAGE_SIZE: u32 = 10;
const MAX_START: usize = 10_001;
const MAX_QUERY_CHARS: usize = 200;
const MAX_TERMS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Post,
    Apache,
    Download,
    Page,
}

impl SourceKind {
    const ALL: [Self; 4] = [Self::Post, Self::Apache, Self::Download, Self::Page];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Post => "post",
            Self::Apache => "apache",
            Self::Download => "download",
            Self::Page => "page",
        }
    }

    fn from_row(row: &rusqlite::Row, column: usize) -> rusqlite::Result<Self> {
        match row.get_ref(column)?.as_str()? {
            "post" => Ok(Self::Post),
            "apache" => Ok(Self::Apache),
            "download" => Ok(Self::Download),
            "page" => Ok(Self::Page),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SearchError {
    #[error("query must contain 1 to {MAX_TERMS} terms and at most {MAX_QUERY_CHARS} characters")]
    InvalidQuery,
    #[error("start must be between 1 and {MAX_START}")]
    InvalidStart,
    #[error("search index is being prepared")]
    NotReady,
    #[error("search index job was superseded by a newer job")]
    Superseded,
    #[error("public posts changed continuously during the search index refresh")]
    ConcurrentPostChanges,
    #[error("invalid or duplicate search document: {kind:?}/{key}")]
    InvalidDocument { kind: SourceKind, key: String },
    #[error("search database operation failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("search database path could not be inspected: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug)]
pub struct SearchQuery {
    stems: Vec<String>,
    expression: String,
    exact: String,
    offset: u32,
}

impl SearchQuery {
    pub fn new(q: &str, start: usize) -> Result<Self, SearchError> {
        if !(1..=MAX_START).contains(&start) {
            return Err(SearchError::InvalidStart);
        }
        if q.len() > MAX_QUERY_CHARS * 4 || q.chars().count() > MAX_QUERY_CHARS {
            return Err(SearchError::InvalidQuery);
        }

        let mut terms: Vec<_> = text::terms(q).take(MAX_TERMS + 1).collect();
        if terms.is_empty() || terms.len() > MAX_TERMS {
            return Err(SearchError::InvalidQuery);
        }
        // Every remaining term is required, so function words would hide relevant
        // documents. A query made only of them is still searched as is.
        if !terms.iter().all(text::Term::is_stop_word) {
            terms.retain(|term| !term.is_stop_word());
        }
        let exact = match terms.as_slice() {
            [term] => format!(" {} ", term.exact),
            _ => String::new(),
        };
        let stems: Vec<_> = terms.into_iter().map(|term| term.stem).collect();
        let expression = stems
            .iter()
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        Ok(Self {
            stems,
            expression,
            exact,
            offset: u32::try_from(start - 1).map_err(|_| SearchError::InvalidStart)?,
        })
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResponse {
    pub total: u64,
    pub page: u32,
    pub pages: u64,
    pub elapsed_ms: u64,
    pub items: Vec<SearchItem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchItem {
    pub kind: SourceKind,
    pub url: String,
    pub title: String,
    pub snippet: Vec<SnippetSegment>,
}

#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SnippetSegment {
    pub text: String,
    pub matched: bool,
}

pub struct SearchReader {
    conn: Connection,
}

impl SearchReader {
    pub fn open(path: &Path) -> Result<Self, SearchError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Self { conn })
    }

    pub fn search(&mut self, query: &SearchQuery) -> Result<SearchResponse, SearchError> {
        let now = Instant::now();
        let tx = self.conn.transaction()?;
        if !is_current(&tx, SearchScope::All)? {
            return Err(SearchError::NotReady);
        }

        let total: u64 = tx.query_row(
            "SELECT count(*) FROM search_fts WHERE search_fts MATCH ?1",
            [&query.expression],
            |row| row.get::<_, i64>(0).map(i64::cast_unsigned),
        )?;
        let results = read_page(&tx, query)?;
        tx.commit()?;

        let items = results
            .into_iter()
            .map(|result| SearchItem {
                kind: result.kind,
                url: result.url,
                snippet: text::snippet(&result.body, &result.keywords, &result.title, &query.stems),
                title: result.title,
            })
            .collect();

        Ok(SearchResponse {
            total,
            page: query.offset / PAGE_SIZE + 1,
            pages: total.div_ceil(u64::from(PAGE_SIZE)),
            elapsed_ms: u64::try_from(now.elapsed().as_millis()).unwrap_or(u64::MAX),
            items,
        })
    }
}

struct SearchRow {
    kind: SourceKind,
    url: String,
    title: String,
    keywords: String,
    body: String,
}

fn read_page(conn: &Connection, query: &SearchQuery) -> rusqlite::Result<Vec<SearchRow>> {
    let mut statement = conn.prepare_cached(
        "SELECT doc.kind, doc.url, doc.title, doc.keywords, doc.body
         FROM search_fts JOIN search_document AS doc ON doc.id = search_fts.rowid
         WHERE search_fts MATCH ?1
         ORDER BY (?2 <> '' AND instr(doc.identifier_terms, ?2) > 0) DESC,
                  (?2 <> '' AND instr(doc.exact_terms, ?2) > 0) DESC,
                  bm25(search_fts, 15.0, 10.0, 6.0, 1.0), doc.url, doc.kind, doc.source_key
         LIMIT ?3 OFFSET ?4",
    )?;
    statement
        .query_map(
            params![query.expression, query.exact, PAGE_SIZE, query.offset],
            |row| {
                Ok(SearchRow {
                    kind: SourceKind::from_row(row, 0)?,
                    url: row.get(1)?,
                    title: row.get(2)?,
                    keywords: row.get(3)?,
                    body: row.get(4)?,
                })
            },
        )?
        .collect()
}

fn is_current(conn: &Connection, scope: SearchScope) -> rusqlite::Result<bool> {
    let migrated = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'search_state' AND type = 'table')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if !migrated {
        return Ok(false);
    }
    let mut statement = conn.prepare_cached(
        "SELECT format_version = ?2 AND indexed_generation > 0 AND
                 CASE kind
                     WHEN 'post' THEN NOT EXISTS (SELECT 1 FROM search_post_pending)
                     WHEN 'download' THEN NOT EXISTS (SELECT 1 FROM search_download_pending)
                     ELSE 1
                 END
         FROM search_state WHERE kind = ?1",
    )?;
    for kind in SourceKind::ALL
        .into_iter()
        .filter(|&kind| scope.includes(kind))
    {
        let current: bool =
            statement.query_row(params![kind.as_str(), FORMAT_VERSION], |row| row.get(0))?;
        if !current {
            return Ok(false);
        }
    }
    Ok(true)
}
