use crate::auth::{AuthBackend, GithubAuthorizer, GoogleAuthorizer, Role, YandexAuthorizer};
use anyhow::Result;
use axum::Extension;
use axum::extract::DefaultBodyLimit;
use axum::handler::Handler;
use axum::routing::{delete, post, put};
use axum::{Router, routing::get};
use axum_prometheus::metrics_exporter_prometheus::PrometheusHandle;
use axum_prometheus::{EndpointLabel, PrometheusMetricLayer, PrometheusMetricLayerBuilder};

use axum::http::{Method, header};
use axum_login::{AuthManagerLayerBuilder, login_required, permission_required};
use tower_sessions::cookie::{SameSite, time::Duration};
use tower_sessions::{Expiry, SessionManagerLayer};

use crate::domain::PageContext;
use crate::file_store::FileStore;
use futures::lock::Mutex;
use indie::RequireIndieAuthorizationLayer;
use kernel::blog::Blog;
use kernel::database::Database;
use kernel::downloads::Downloads;
use kernel::graph::SiteGraph;
use kernel::search::{SearchItem, SearchResponse, SnippetSegment, SourceKind};
use kernel::session::SqliteSessionStore;
use kernel::sqlite::{Mode, Sqlite};
use kernel::users::Users;
use rand::RngExt;
use std::collections::HashSet;
use std::env;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceBuilder;
use tower_http::classify::ServerErrorsFailureClass;
use tower_http::compression::predicate::NotForContentType;
use tower_http::compression::{CompressionLayer, DefaultPredicate, Predicate};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;
use tracing::Span;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityScheme};

use utoipa::{Modify, OpenApi};
use utoipa_swagger_ui::SwaggerUi;

use crate::{handlers, indie, micropub};

struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "authorization",
                SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::new("authorization"))),
            );
        }
    }
}

#[derive(OpenApi)]
#[openapi(
        paths(
            handlers::portfolio::serve_downloadable_files,
            handlers::search::serve_search_api,
            handlers::micropub::serve_index_get,
            handlers::micropub::serve_index_post,
            handlers::micropub::serve_media_endpoint_post,
            handlers::micropub::serve_media_endpoint_get,
            handlers::indie::serve_token_generate,
            handlers::indie::serve_token_validate,
        ),
        components(
            schemas(micropub::MicropubConfig, micropub::SyndicateTo, micropub::MicropubFormError, indie::TokenValidationResult, indie::IndieToken, indie::TokenRequest, handlers::micropub::MediaResponse, SearchResponse, SearchItem, SnippetSegment, SourceKind),
        ),
        modifiers(&SecurityAddon),
        tags(
            (name = "egoroff.spb.ru", description = "egoroff.spb.ru API")
        ),
    )]
struct ApiDoc;

pub fn create_routes(
    base_path: &Path,
    site_graph: Arc<SiteGraph<'static>>,
    data_path: &Path,
    file_store: FileStore,
    certs_path: String,
) -> Result<Router> {
    let storage_path = data_path.join(kernel::sqlite::DATABASE);
    let sessions_path = data_path.join(crate::SESSIONS_DATABASE);

    let sqlite = Sqlite::open(&storage_path, Mode::ReadWrite)?;
    let cache = Arc::new(Mutex::new(HashSet::new()));
    let micropub_api = micropub_api(&certs_path);
    let http_client = reqwest::Client::builder().build()?;
    let apache_docs = handlers::portfolio::read_apache_documents(base_path)?;

    let secret = rand::rng().random::<[u8; 64]>();
    let session_store = SqliteSessionStore::open(&sessions_path, &secret)?;
    session_store.cleanup()?;

    let oauth_routes = oauth2_routes(&sqlite, &http_client)?;
    let storage = Database::new(sqlite);
    let users = Users::new(storage.clone());
    let auth_backend = AuthBackend::new(users.clone());
    let page_context = Arc::new(PageContext {
        apache_docs,
        blog: Blog::new(storage.clone()),
        downloads: Downloads::new(storage),
        users,
        site_graph,
        search: handlers::search::SearchService::new(storage_path.clone()),
        file_store,
        http_client: http_client.clone(),
        certs_path,
        cache,
    });

    let session_expiry = Expiry::OnInactivity(Duration::seconds(86400 * 14));

    let is_production = env::var("EGOROFF_ENV").is_ok_and(|v| v == "production");

    let session_layer = SessionManagerLayer::new(session_store)
        .with_secure(is_production) // true in production
        .with_expiry(session_expiry)
        .with_same_site(SameSite::Lax);

    let session_service = ServiceBuilder::new()
        .layer(TraceLayer::new_for_http().on_failure(
            |error: ServerErrorsFailureClass, _latency: std::time::Duration, _span: &Span| {
                tracing::error!("Server error: {error}");
            },
        ))
        .layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::exact("https://www.egoroff.spb.ru".parse()?))
                .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
                .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
                .allow_credentials(true),
        )
        .layer(AuthManagerLayerBuilder::new(auth_backend, session_layer).build())
        .into_inner();

    // build our custom compression predicate
    // its recommended to still include `DefaultPredicate` as part of
    // custom predicates
    let compress_predicate = DefaultPredicate::new()
        .and(NotForContentType::new("text/html"))
        .and(NotForContentType::new("application/octet-stream"))
        .and(NotForContentType::new("application/json"));

    let (prometheus_layer, metric_handle) = metric_layer();
    let router = Router::new()
        .route("/auth", get(handlers::indie::serve_auth))
        .route("/admin", get(handlers::admin::serve))
        .nest("/api/v2/admin", admin_api())
        // Important all admin protected routes must be the first in the list
        .route_layer(permission_required!(
            AuthBackend,
            login_url = handlers::auth::LOGIN_URI,
            Role::Admin
        ))
        .merge(auth_routes())
        // Important all protected routes must be the first in the list
        .route_layer(login_required!(
            AuthBackend,
            login_url = handlers::auth::LOGIN_URI
        ))
        .route("/", get(handlers::serve_index))
        .route("/sitemap.xml", get(handlers::serve_sitemap))
        .route("/search/", get(handlers::serve_search))
        .route("/storage/{bucket}/{path}", get(handlers::serve_storage))
        .route(
            "/token",
            post(handlers::indie::serve_token_generate).get(handlers::indie::serve_token_validate),
        )
        .route(
            "/token/",
            post(handlers::indie::serve_token_generate).get(handlers::indie::serve_token_validate),
        )
        .route(METRICS_PATH, get(|| async move { metric_handle.render() }))
        .merge(SwaggerUi::new("/api/v2").url("/api/v2/openapi.json", ApiDoc::openapi()))
        .merge(micropub_api)
        .merge(blog_routes())
        .nest("/portfolio/", portfolio_routes())
        .merge(static_resources_routes())
        .nest("/api/v2", public_api())
        .merge(oauth_routes)
        .layer(session_service)
        .layer(CompressionLayer::new().compress_when(compress_predicate))
        .layer(RequestBodyLimitLayer::new(20 * 1024 * 1024))
        .layer(DefaultBodyLimit::disable())
        .layer(prometheus_layer)
        .with_state(page_context);

    Ok(router)
}

const METRICS_PATH: &str = "/metrics";
const UNMATCHED_ENDPOINT: &str = "unmatched";

/// Requests that match no route (mostly scanners) are reported under a single
/// endpoint label so every probed URL doesn't create its own set of series.
fn metric_layer() -> (PrometheusMetricLayer<'static>, PrometheusHandle) {
    PrometheusMetricLayerBuilder::new()
        .with_endpoint_label_type(EndpointLabel::MatchedPathWithFallbackFn(|_| {
            UNMATCHED_ENDPOINT.to_owned()
        }))
        .with_ignore_pattern(METRICS_PATH)
        .with_default_metrics()
        .build_pair()
}

fn admin_api() -> Router<Arc<PageContext<'static>>> {
    Router::new()
        .route("/posts/", get(handlers::blog::serve_posts_admin_api))
        .route(
            "/post",
            put(handlers::blog::serve_post_update).post(handlers::blog::serve_post_create),
        )
        .route("/post/{id}", delete(handlers::blog::serve_post_delete))
        .route(
            "/download/",
            put(handlers::portfolio::serve_download_update)
                .get(handlers::portfolio::serve_downloads_admin_api),
        )
        .route(
            "/download/{id}",
            delete(handlers::portfolio::serve_download_delete),
        )
        .route("/dashboard/", get(handlers::admin::serve_dashboard_api))
        .route("/users/", get(handlers::auth::serve_users_api))
}

fn public_api() -> Router<Arc<PageContext<'static>>> {
    Router::new()
        .route("/navigation/", get(handlers::serve_navigation))
        .route("/blog/archive/", get(handlers::blog::serve_archive_api))
        .route("/search/", get(handlers::search::serve_search_api))
        .route(
            "/portfolio/files/",
            get(handlers::portfolio::serve_downloadable_files),
        )
        .route("/auth/user/", get(handlers::auth::serve_user_api_call))
        .route("/auth/user", get(handlers::auth::serve_user_api_call))
}

fn oauth2_routes(
    sqlite: &Sqlite,
    http_client: &reqwest::Client,
) -> Result<Router<Arc<PageContext<'static>>>> {
    let [google, github, yandex] = sqlite.oauth_providers([
        GoogleAuthorizer::NAME,
        GithubAuthorizer::NAME,
        YandexAuthorizer::NAME,
    ])?;
    let google_authorizer = GoogleAuthorizer::new(google, http_client.clone())?;
    let github_authorizer = GithubAuthorizer::new(github, http_client.clone())?;
    let yandex_authorizer = YandexAuthorizer::new(yandex, http_client.clone())?;

    let google_authorizer = Arc::new(google_authorizer);
    let github_authorizer = Arc::new(github_authorizer);
    let yandex_authorizer = Arc::new(yandex_authorizer);

    let login_handler = handlers::auth::serve_login
        .layer(Extension(google_authorizer.clone()))
        .layer(Extension(github_authorizer.clone()))
        .layer(Extension(yandex_authorizer.clone()));

    let callbacks = Router::new()
        .route(
            "/google/authorized/",
            get(handlers::auth::google_oauth_callback).layer(Extension(google_authorizer)),
        )
        .route(
            "/github/authorized/",
            get(handlers::auth::github_oauth_callback).layer(Extension(github_authorizer)),
        )
        .route(
            "/yandex/authorized/",
            get(handlers::auth::yandex_oauth_callback).layer(Extension(yandex_authorizer)),
        );
    Ok(Router::new()
        .route(handlers::auth::LOGIN_URI, get(login_handler))
        .nest("/_s/callback", callbacks))
}

fn micropub_api(certs_path: &str) -> Router<Arc<PageContext<'static>>> {
    let public_key_path = PathBuf::from(certs_path)
        .join("egoroffspbrupub.pem")
        .to_str()
        .unwrap_or_default()
        .to_string();
    let public_key_path = Arc::new(public_key_path);

    Router::new()
        .route(
            "/micropub/",
            get(handlers::micropub::serve_index_get)
                .post(handlers::micropub::serve_index_post)
                .layer(RequireIndieAuthorizationLayer::auth(
                    public_key_path.clone(),
                )),
        )
        .route(
            "/micropub",
            get(handlers::micropub::serve_index_get)
                .post(handlers::micropub::serve_index_post)
                .layer(RequireIndieAuthorizationLayer::auth(
                    public_key_path.clone(),
                )),
        )
        .route(
            "/micropub/media",
            get(handlers::micropub::serve_media_endpoint_get)
                .post(handlers::micropub::serve_media_endpoint_post)
                .layer(RequireIndieAuthorizationLayer::auth(public_key_path)),
        )
}

fn blog_routes() -> Router<Arc<PageContext<'static>>> {
    Router::new()
        .route("/blog/", get(handlers::blog::serve_index_default))
        .route("/news/", get(handlers::blog::redirect))
        .route("/opinions/", get(handlers::blog::serve_index_default))
        .route(
            "/blog/page/{page}",
            get(handlers::blog::serve_index_not_default),
        )
        .route(
            "/blog/page/{page}/",
            get(handlers::blog::serve_index_not_default),
        )
        .route("/blog/recent.atom", get(handlers::blog::serve_atom))
        .route("/blog/{path}", get(handlers::blog::serve_document))
        .route(
            "/opinions/{path}",
            get(handlers::blog::redirect_to_real_document),
        )
        .route("/news/rss", get(handlers::blog::serve_atom))
        .route("/news/rss/", get(handlers::blog::serve_atom))
        .route("/recent.atom", get(handlers::blog::serve_atom))
}

fn portfolio_routes() -> Router<Arc<PageContext<'static>>> {
    Router::new()
        .route("/", get(handlers::portfolio::serve_index))
        .route("/{path}", get(handlers::portfolio::serve_apache_document))
        .route(
            "/apache/{path}",
            get(handlers::portfolio::redirect_to_real_document),
        )
        .route(
            "/portfolio/{path}",
            get(handlers::portfolio::redirect_to_real_document),
        )
}

fn auth_routes() -> Router<Arc<PageContext<'static>>> {
    Router::new()
        .route("/profile", get(handlers::auth::serve_profile))
        .route(
            handlers::auth::PROFILE_URI,
            get(handlers::auth::serve_profile),
        )
        .route("/logout", get(handlers::auth::serve_logout))
        .route("/logout/", get(handlers::auth::serve_logout))
        .route(
            "/api/v2/auth/userinfo",
            get(handlers::auth::serve_user_info_api_call)
                .put(handlers::auth::serve_user_info_update),
        )
        .route(
            "/api/v2/auth/userinfo/",
            get(handlers::auth::serve_user_info_api_call)
                .put(handlers::auth::serve_user_info_update),
        )
}

fn static_resources_routes() -> Router<Arc<PageContext<'static>>> {
    Router::new()
        .route("/{path}", get(handlers::serve_root))
        .route("/js/{path}", get(handlers::serve_js))
        .route("/css/{path}", get(handlers::serve_css))
        .route("/img/{path}", get(handlers::serve_img))
        .route("/apache/{path}", get(handlers::serve_apache))
        .route("/apache/images/{path}", get(handlers::serve_apache_images))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use kernel::graph::SiteSection;
    use scraper::{Html, Selector};
    use std::sync::LazyLock;
    use tower::ServiceExt;
    use url::Url;

    #[tokio::test]
    async fn login_uses_all_oauth_providers_from_the_application_database() -> Result<()> {
        // Arrange
        static ROOT: LazyLock<SiteSection> = LazyLock::new(SiteSection::default);
        let data = tempfile::tempdir()?;
        let database_path = data.path().join(kernel::sqlite::DATABASE);
        let sqlite = Sqlite::open(&database_path, Mode::ReadWrite)?;
        let database = rusqlite::Connection::open(&database_path)?;
        let providers = [
            ("google", "accounts.google.com"),
            ("github", "github.com"),
            ("yandex", "oauth.yandex.ru"),
        ];
        for (name, _) in providers {
            database.execute(
                "INSERT INTO oauth_provider VALUES (?1, ?2, 'test', ?3)",
                rusqlite::params![
                    name,
                    format!("{name}-test"),
                    format!("https://example.test/{name}/callback")
                ],
            )?;
            database.execute(
                "INSERT INTO oauth_provider_scopes VALUES (?1, ?2)",
                rusqlite::params![name, format!("{name}-scope")],
            )?;
        }
        drop(database);

        // Act
        let http_client = reqwest::Client::new();
        let routes = oauth2_routes(&sqlite, &http_client)?;
        let storage = Database::new(sqlite);
        let sessions_path = data.path().join(crate::SESSIONS_DATABASE);
        let sessions = SqliteSessionStore::open(&sessions_path, &[0; 64])?;
        let app: Router = routes
            .layer(SessionManagerLayer::new(sessions))
            .with_state(Arc::new(PageContext {
                apache_docs: Vec::new(),
                blog: Blog::new(storage.clone()),
                downloads: Downloads::new(storage.clone()),
                users: Users::new(storage),
                site_graph: Arc::new(SiteGraph::new(&ROOT)),
                search: handlers::search::SearchService::new(database_path),
                file_store: FileStore::new("http://127.0.0.1/"),
                http_client,
                certs_path: String::new(),
                cache: Arc::new(Mutex::new(HashSet::new())),
            }));
        let response = app
            .oneshot(
                Request::builder()
                    .uri(handlers::auth::LOGIN_URI)
                    .body(Body::empty())?,
            )
            .await?;

        // Assert
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = to_bytes(response.into_body(), 64 * 1024).await?;
        let html = Html::parse_document(std::str::from_utf8(&body)?);
        let links = Selector::parse("a[href]").map_err(|error| anyhow::anyhow!("{error}"))?;
        for (name, host) in providers {
            let link = html
                .select(&links)
                .filter_map(|element| Url::parse(element.attr("href")?).ok())
                .find(|url| url.host_str() == Some(host))
                .with_context(|| format!("no authorization link for {name}"))?;
            let params: std::collections::HashMap<_, _> = link.query_pairs().collect();
            assert_eq!(params["client_id"], format!("{name}-test"));
            assert_eq!(params["scope"], format!("{name}-scope"));
            assert_eq!(
                params["redirect_uri"],
                format!("https://example.test/{name}/callback")
            );
        }
        Ok(())
    }

    #[test]
    fn search_openapi_references_registered_response_schemas() -> Result<()> {
        // Arrange and act
        let document = serde_json::to_value(ApiDoc::openapi())?;
        let success = &document["paths"]["/api/v2/search/"]["get"]["responses"]["200"]["content"];
        let schemas = &document["components"]["schemas"];

        // Assert
        assert_eq!(
            success["application/json"]["schema"]["$ref"],
            "#/components/schemas/SearchResponse"
        );
        for name in [
            "SearchResponse",
            "SearchItem",
            "SnippetSegment",
            "SourceKind",
        ] {
            assert!(schemas[name].is_object(), "missing schema {name}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn metric_layer_collapses_unmatched_paths_and_skips_metrics() -> Result<()> {
        // Arrange
        let (layer, handle) = metric_layer();
        let router = Router::new()
            .route("/known/{id}", get(|| async { "ok" }))
            .route(METRICS_PATH, get(|| async { "" }))
            .layer(layer);
        let paths = [
            "/known/1",
            "/wp-admin/setup.php",
            "/.git/config",
            METRICS_PATH,
        ];

        // Act
        for path in paths {
            let request = Request::builder().uri(path).body(Body::empty())?;
            router.clone().oneshot(request).await?;
        }
        let rendered = handle.render();

        // Assert
        assert!(rendered.contains("endpoint=\"/known/{id}\""));
        assert!(rendered.contains("endpoint=\"unmatched\""));
        assert!(!rendered.contains("wp-admin"));
        assert!(!rendered.contains(".git"));
        assert!(!rendered.contains("endpoint=\"/metrics\""));
        Ok(())
    }
}
