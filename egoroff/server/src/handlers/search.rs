use std::{path::PathBuf, time::Duration};

use kernel::search::{SearchError, SearchQuery, SearchReader, SearchResponse};
use serde::Deserialize;
use tokio::{sync::Mutex, time::timeout};
use utoipa::IntoParams;

use super::{ApiError, Arc, Json, PageContext, Query, State};

const READER_WAIT: Duration = Duration::from_secs(2);

pub(crate) struct SearchService {
    path: Arc<PathBuf>,
    connection: Arc<Mutex<ConnectionState>>,
}

enum ConnectionState {
    Closed,
    Open(SearchReader),
}

impl SearchService {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path: Arc::new(path),
            connection: Arc::new(Mutex::new(ConnectionState::Closed)),
        }
    }

    async fn search(&self, query: SearchQuery) -> Result<SearchResponse, ApiError> {
        // Wait on Tokio before scheduling blocking work. The owned guard keeps
        // the connection exclusive even if the request is cancelled mid-query.
        let mut connection = timeout(READER_WAIT, self.connection.clone().lock_owned())
            .await
            .map_err(|_| ApiError::unavailable("search is busy"))?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let result = match &mut *connection {
                ConnectionState::Closed => {
                    let mut reader = SearchReader::open(&path)?;
                    let result = reader.search(&query);
                    *connection = ConnectionState::Open(reader);
                    result
                }
                ConnectionState::Open(reader) => reader.search(&query),
            };
            if matches!(result, Err(SearchError::Database(_))) {
                *connection = ConnectionState::Closed;
            }
            result
        })
        .await?
        .map_err(search_api_error)
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct SearchApiRequest {
    /// Search query string.
    pub q: Option<String>,
    /// 1-based offset of the first result. Each page contains up to 10 items.
    pub start: Option<usize>,
}

/// Searches the site's index using a read-only database connection.
#[utoipa::path(
    get,
    path = "/api/v2/search/",
    params(SearchApiRequest),
    responses(
        (status = 200, description = "Search completed", body = SearchResponse),
        (status = 400, description = "Invalid query or offset"),
        (status = 500, description = "Search failed"),
        (status = 503, description = "Search is busy or the index is not ready"),
    ),
    tag = "search",
)]
pub async fn serve_search_api(
    State(page_context): State<Arc<PageContext<'_>>>,
    Query(request): Query<SearchApiRequest>,
) -> Result<Json<SearchResponse>, ApiError> {
    let query = SearchQuery::new(
        request.q.as_deref().unwrap_or_default(),
        request.start.unwrap_or(1),
    )
    .map_err(search_api_error)?;
    Ok(Json(page_context.search.search(query).await?))
}

fn search_api_error(error: SearchError) -> ApiError {
    match error {
        SearchError::InvalidQuery | SearchError::InvalidStart => {
            ApiError::bad_request(error.to_string())
        }
        SearchError::NotReady => ApiError::unavailable("search index is not ready"),
        error => ApiError::internal("search failed").caused_by(error),
    }
}

#[cfg(test)]
mod tests {
    use axum::{http::StatusCode, response::IntoResponse};
    use kernel::{
        search::{SearchIndexer, SearchScope, SourceDocument, SourceKind},
        sqlite::{Mode, Sqlite},
    };

    use super::*;

    #[tokio::test]
    async fn search_reader_sees_the_first_index_after_responding_unavailable() -> anyhow::Result<()>
    {
        // Arrange
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("site.db");
        drop(Sqlite::open(&path, Mode::ReadWrite)?);
        let service = SearchService::new(path.clone());

        // Act
        let unready = service.search(SearchQuery::new("apache", 1)?).await;
        SearchIndexer::begin(&path, SearchScope::All)?.reconcile(&[SourceDocument {
            kind: SourceKind::Page,
            key: "/portfolio/".to_owned(),
            url: "/portfolio/".to_owned(),
            title: "Apache guides".to_owned(),
            keywords: String::new(),
            body: "Documentation for Apache httpd".to_owned(),
            download_id: None,
        }])?;
        let ready = service.search(SearchQuery::new("apache", 1)?).await;

        // Assert
        let Err(unready) = unready else {
            anyhow::bail!("search was available before indexing");
        };
        assert_eq!(
            unready.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let result = ready.map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(result.total, 1);
        assert_eq!(result.items[0].url, "/portfolio/");
        assert!(
            result.items[0]
                .snippet
                .iter()
                .any(|segment| segment.matched)
        );
        Ok(())
    }
}
