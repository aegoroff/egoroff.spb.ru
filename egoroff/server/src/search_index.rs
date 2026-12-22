use std::env;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use askama::Template;
use ego_tree::iter::Edge;
use kernel::{
    database::Database,
    downloads::Downloads,
    graph::{BRAND, SiteGraph, SiteSection},
    search::{IndexReport, SearchIndexer, SearchScope, SourceDocument, SourceKind, plain_html},
    sqlite::{DATABASE, Mode, Sqlite},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use scraper::{ElementRef, Html, Node, Selector};

use crate::{
    base_path, data_path,
    domain::{Apache, BlogRequest, Poster},
    file_store::{FileStore, is_safe_path_segment},
    handlers::{
        blog::filter_subtitle,
        get_keywords, get_year,
        portfolio::{PORTFOLIO_PATH, read_apache_documents, storage_path},
        template::{BlogIndex, Index, Portfolio},
    },
    read_site_map,
};

#[derive(Debug)]
pub enum ReindexOutcome {
    Current,
    Updated(IndexReport),
}

/// Logs a warning when search requests would be rejected with 503.
pub(crate) fn warn_if_unready(database: &Path) {
    match SearchIndexer::is_current(database, SearchScope::All) {
        Ok(true) => {}
        Ok(false) => tracing::warn!(
            "Search index is not ready: search responds with 503 until 'egoroff reindex' completes"
        ),
        Err(error) => tracing::warn!("Cannot check the search index: {error}"),
    }
}

/// Rebuilds the selected search sources from the data and content used by the site.
pub async fn reindex(scope: SearchScope) -> Result<ReindexOutcome> {
    let path = data_path()?.join(DATABASE);
    reindex_at(&path, &base_path(), scope).await
}

async fn reindex_at(path: &Path, base: &Path, scope: SearchScope) -> Result<ReindexOutcome> {
    if scope == SearchScope::Downloads {
        let store = FileStore::new(&env::var("EGOROFF_STORE_URI").unwrap_or_default());
        return reindex_downloads(path, &store).await;
    }

    if scope == SearchScope::Static {
        let Some((indexer, documents)) =
            SearchIndexer::begin_static_if_needed(path, || static_documents(base, scope))?
        else {
            return Ok(ReindexOutcome::Current);
        };
        return Ok(ReindexOutcome::Updated(indexer.reconcile(&documents)?));
    }

    // Reserve before collecting external data so a slower job cannot publish an
    // older snapshot over a newer job's completed refresh of the same source.
    let indexer = if scope == SearchScope::Bootstrap {
        let Some(indexer) = SearchIndexer::begin_bootstrap_if_needed(path)? else {
            return Ok(ReindexOutcome::Current);
        };
        indexer
    } else {
        SearchIndexer::begin(path, scope)?
    };
    let mut documents = static_documents(base, scope)?;
    if scope.includes(SourceKind::Download) {
        let store = FileStore::new(&env::var("EGOROFF_STORE_URI").unwrap_or_default());
        documents.extend(download_documents(path, &store).await?);
    }

    Ok(ReindexOutcome::Updated(indexer.reconcile(&documents)?))
}

fn static_documents(base: &Path, scope: SearchScope) -> Result<Vec<SourceDocument>> {
    let mut documents = Vec::new();
    if scope.includes(SourceKind::Apache) {
        for apache in read_apache_documents(base)? {
            documents.extend(apache_documents(&apache)?);
        }
    }
    if scope.includes(SourceKind::Page) {
        documents.extend(public_pages(base)?);
    }
    Ok(documents)
}

async fn reindex_downloads(path: &Path, store: &FileStore) -> Result<ReindexOutcome> {
    let scope = SearchScope::Downloads;
    if SearchIndexer::is_current(path, scope)? {
        let documents = download_documents(path, store).await?;
        if SearchIndexer::downloads_current(path, &documents)? {
            return Ok(ReindexOutcome::Current);
        }
    }

    // The preliminary inventory can only establish a no-op. A refresh must
    // reserve its generation before fetching the inventory it will publish.
    let indexer = SearchIndexer::begin(path, scope)?;
    let documents = download_documents(path, store).await?;
    Ok(ReindexOutcome::Updated(indexer.reconcile(&documents)?))
}

async fn download_documents(path: &Path, store: &FileStore) -> Result<Vec<SourceDocument>> {
    let downloads = Downloads::new(Database::new(Sqlite::open(path, Mode::ReadOnly)?));
    let mut documents = Vec::new();
    for folder in downloads.folders().await? {
        if !is_safe_path_segment(&folder.bucket) {
            continue;
        }
        let files = store
            .list(&folder.bucket)
            .await
            .with_context(|| format!("Cannot list download folder '{}'", folder.bucket))?;
        documents.extend(files.into_iter().filter_map(|file| {
            let url = storage_path(&folder.bucket, &file.path)?;
            let body = format!("{} · {}", file.path, folder.title);
            Some(SourceDocument {
                kind: SourceKind::Download,
                key: url.clone(),
                url,
                title: file.path.clone(),
                keywords: file.path,
                body,
                download_id: Some(file.id),
            })
        }));
    }
    Ok(documents)
}

struct ApacheSection<'a> {
    anchor: Option<&'a str>,
    title: String,
    body: String,
}

fn apache_documents(doc: &Apache) -> Result<Vec<SourceDocument>> {
    let content = doc.content.as_deref().with_context(|| {
        format!(
            "Apache document '{}' has no generated HTML. Run 'just apache' before building",
            doc.id
        )
    })?;
    let parsed = Html::parse_fragment(content);
    let sections = apache_sections(&parsed, &doc.title);
    ensure!(
        sections
            .iter()
            .any(|section| !section.body.trim().is_empty()),
        "Apache document '{}' has no indexable content",
        doc.id
    );

    let url = format!("{PORTFOLIO_PATH}{}.html", encode_url_part(&doc.id));
    Ok(sections
        .into_iter()
        .map(|section| {
            let (url, keywords, body) = if let Some(anchor) = section.anchor {
                (
                    format!("{url}#{}", encode_url_part(anchor)),
                    anchor.to_owned(),
                    section.body,
                )
            } else {
                (
                    url.clone(),
                    doc.keywords.clone(),
                    format!("{} {}", doc.description, section.body),
                )
            };
            SourceDocument {
                kind: SourceKind::Apache,
                key: url.clone(),
                url,
                title: section.title,
                keywords,
                body: collapse_whitespace(&body),
                download_id: None,
            }
        })
        .collect())
}

fn encode_url_part(part: &str) -> String {
    const ENCODE: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    utf8_percent_encode(part, ENCODE).to_string()
}

fn apache_sections<'a>(parsed: &'a Html, title: &str) -> Vec<ApacheSection<'a>> {
    let mut sections = Vec::new();
    let mut current = ApacheSection {
        anchor: None,
        title: title.to_owned(),
        body: String::new(),
    };
    let mut skip = None;
    for edge in parsed.root_element().traverse() {
        let (node, opening) = match edge {
            Edge::Open(node) => (node, true),
            Edge::Close(node) => (node, false),
        };
        if let Some(skipped) = skip {
            if !opening && node.id() == skipped {
                skip = None;
            }
            continue;
        }
        let Some(element) = ElementRef::wrap(node) else {
            if opening && let Node::Text(text) = node.value() {
                current.body.push_str(text);
            }
            continue;
        };
        let name = element.value().name();
        if opening {
            if matches!(name, "script" | "style" | "template" | "noscript")
                || element.attr("hidden").is_some()
            {
                skip = Some(node.id());
                continue;
            }
            if matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                skip = Some(node.id());
                let heading = collapse_whitespace(&element.text().collect::<String>());
                if let Some(anchor) = heading_anchor(element)
                    && !heading.is_empty()
                {
                    sections.push(std::mem::replace(
                        &mut current,
                        ApacheSection {
                            anchor: Some(anchor),
                            title: heading,
                            body: String::new(),
                        },
                    ));
                } else if heading != title {
                    current.body.push(' ');
                    current.body.push_str(&heading);
                    current.body.push(' ');
                }
                continue;
            }
        }
        if matches!(
            name,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "br"
                | "caption"
                | "dd"
                | "div"
                | "dl"
                | "dt"
                | "figcaption"
                | "figure"
                | "hr"
                | "li"
                | "p"
                | "pre"
                | "section"
                | "table"
                | "td"
                | "th"
                | "tr"
        ) {
            current.body.push(' ');
        }
    }
    sections.push(current);
    sections
}

fn heading_anchor(heading: ElementRef<'_>) -> Option<&str> {
    heading.attr("id").filter(|id| !id.is_empty()).or_else(|| {
        heading
            .descendants()
            .filter_map(ElementRef::wrap)
            .find_map(|element| {
                element
                    .attr("id")
                    .filter(|id| !id.is_empty())
                    .or_else(|| {
                        (element.value().name() == "a")
                            .then(|| element.attr("name"))
                            .flatten()
                    })
                    .filter(|id| !id.is_empty())
            })
    })
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn public_pages(base: &Path) -> Result<Vec<SourceDocument>> {
    let root = read_site_map(base)?;
    let graph = SiteGraph::new(&root);
    let home = &root;
    let portfolio = section(&graph, "portfolio")?;
    let blog = section(&graph, "blog")?;
    let year = get_year();
    let blog_request = BlogRequest::default();
    let subtitle = filter_subtitle(&blog_request);
    let headings = Selector::parse("h1, h2").map_err(|error| anyhow::anyhow!("{error}"))?;

    let index = Index {
        title: BRAND,
        year,
        ..Index::default()
    };
    let portfolio_template = Portfolio {
        html_class: "portfolio",
        title: &portfolio.title,
        title_path: "",
        keywords: "",
        meta_description: "",
        apache_docs: &[],
        year,
    };
    let blog_template = BlogIndex {
        html_class: "blog",
        title: &blog.title,
        title_path: "",
        keywords: "",
        meta_description: "",
        poster: &Poster::default(),
        request: &blog_request,
        subtitle: &subtitle,
        year,
    };
    [
        ("/", home, BRAND, index.render()),
        (
            PORTFOLIO_PATH,
            portfolio,
            portfolio.title.as_str(),
            portfolio_template.render(),
        ),
        ("/blog/", blog, blog.title.as_str(), blog_template.render()),
    ]
    .into_iter()
    .map(|(url, section, title, rendered)| {
        let html = rendered.with_context(|| format!("Cannot render public page {url}"))?;
        let rendered = Html::parse_document(&html);
        let mut body = section.descr.clone();
        for heading in rendered.select(&headings) {
            body.push(' ');
            body.push_str(&plain_html(&heading.inner_html()));
        }
        Ok(SourceDocument {
            kind: SourceKind::Page,
            key: url.to_owned(),
            url: url.to_owned(),
            title: title.to_owned(),
            keywords: get_keywords(section).to_owned(),
            body: collapse_whitespace(&body),
            download_id: None,
        })
    })
    .collect()
}

fn section<'a>(graph: &'a SiteGraph<'_>, id: &str) -> Result<&'a SiteSection> {
    graph
        .get_section(id)
        .with_context(|| format!("Public section '{id}' is missing from static/map.json"))
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File, FileTimes},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, UNIX_EPOCH},
    };

    use axum::{Json, Router, routing::get};
    use rusqlite::Connection;
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn static_refresh_only_writes_when_the_release_content_changes() -> Result<()> {
        // Arrange
        let data = tempfile::tempdir()?;
        let base = data.path();
        let path = base.join(DATABASE);
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for directory in ["apache", "static"] {
            fs::create_dir(base.join(directory))?;
        }
        for input in ["apache/config.json", "static/map.json"] {
            fs::copy(repository.join(input), base.join(input))?;
        }
        let scope = SearchScope::Static;
        assert!(matches!(
            reindex_at(&path, base, scope).await?,
            ReindexOutcome::Updated(_)
        ));
        let connection = Connection::open(&path)?;
        let generations = |kind: &str| {
            connection.query_row(
                "SELECT requested_generation, indexed_generation
                 FROM search_state WHERE kind = ?1",
                [kind],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
        };
        let file = File::open(&path)?;
        file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(60)))?;
        let modified = file.metadata()?.modified()?;

        // Act
        let unchanged = reindex_at(&path, base, scope).await?;
        let unchanged_mtime = file.metadata()?.modified()?;
        let unchanged_generations = (generations("apache")?, generations("page")?);
        let mut home = read_site_map(base)?;
        home.descr = "Updated homepage description".to_owned();
        fs::write(base.join("static/map.json"), serde_json::to_vec(&home)?)?;
        let changed = reindex_at(&path, base, scope).await?;

        // Assert
        assert!(matches!(unchanged, ReindexOutcome::Current));
        assert_eq!(unchanged_mtime, modified);
        assert_eq!(unchanged_generations, ((1, 1), (1, 1)));
        assert!(matches!(changed, ReindexOutcome::Updated(_)));
        assert_eq!(
            (generations("apache")?, generations("page")?),
            ((2, 2), (2, 2))
        );
        let published: String = connection.query_row(
            "SELECT body FROM search_document WHERE kind = 'page' AND source_key = '/'",
            [],
            |row| row.get(0),
        )?;
        assert!(published.contains("Updated homepage description"));
        Ok(())
    }

    #[tokio::test]
    async fn downloads_skip_unchanged_inventory_and_refetch_after_reserving() -> Result<()> {
        // Arrange
        let data = tempfile::tempdir()?;
        let path = data.path().join(DATABASE);
        drop(Sqlite::open(&path, Mode::ReadWrite)?);
        let db = Connection::open(&path)?;
        db.execute_batch(
            "INSERT INTO folder VALUES ('files', 'Utilities');
             INSERT INTO file VALUES (1, 'A download');",
        )?;
        let generations = || {
            db.query_row(
                "SELECT requested_generation, indexed_generation
                 FROM search_state WHERE kind = 'download'",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let store = FileStore::new(&format!("http://{}/", listener.local_addr()?));
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_seen = Arc::clone(&requests);
        let app = Router::new().route(
            "/api/files",
            get(move || {
                let path = match requests_seen.fetch_add(1, Ordering::SeqCst) {
                    0 | 1 => "original.zip",
                    2 => "preliminary.zip",
                    _ => "published.zip",
                };
                async move { Json(json!([{"id": 1, "path": path, "size": 20}])) }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await });

        assert!(matches!(
            reindex_downloads(&path, &store).await?,
            ReindexOutcome::Updated(_)
        ));
        let initial_generations = generations()?;
        let file = File::open(&path)?;
        file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(60)))?;
        let modified = file.metadata()?.modified()?;

        // Act
        let unchanged = reindex_downloads(&path, &store).await?;
        let unchanged_generations = generations()?;
        let unchanged_mtime = file.metadata()?.modified()?;
        let unchanged_requests = requests.load(Ordering::SeqCst);
        let changed = reindex_downloads(&path, &store).await?;

        // Assert
        assert!(matches!(unchanged, ReindexOutcome::Current));
        assert_eq!(unchanged_generations, initial_generations);
        assert_eq!(unchanged_mtime, modified);
        assert_eq!(unchanged_requests, 2);
        assert!(matches!(changed, ReindexOutcome::Updated(_)));
        assert_eq!(requests.load(Ordering::SeqCst), 4);
        assert_eq!(
            generations()?,
            (initial_generations.0 + 1, initial_generations.1 + 1)
        );
        let published: String = db.query_row(
            "SELECT url FROM search_document WHERE kind = 'download'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(published, "/storage/files/published.zip");
        Ok(())
    }

    #[tokio::test]
    async fn downloads_can_initialize_a_missing_database() -> Result<()> {
        // Arrange
        let data = tempfile::tempdir()?;
        let path = data.path().join(DATABASE);
        let store = FileStore::new("http://127.0.0.1/");

        // Act
        let outcome = reindex_downloads(&path, &store).await?;

        // Assert
        assert!(matches!(outcome, ReindexOutcome::Updated(_)));
        assert!(SearchIndexer::is_current(&path, SearchScope::Downloads)?);
        Ok(())
    }

    #[test]
    fn apache_indexes_anchors_and_keeps_unanchored_content() -> Result<()> {
        // Arrange
        let apache = Apache {
            id: "mod_rewrite".to_owned(),
            title: "Apache".to_owned(),
            description: "Module overview".to_owned(),
            content: Some(
                r#"
                <h1>Apache</h1><p>Intro &amp; examples</p>
                <h2><a id="rewriterule">Директива</a>&nbsp;RewriteRule</h2>
                <p>Changes <strong>URL</strong> paths.</p><h3>Examples</h3>
                <p>Query strings</p><script>hidden_js</script>
                <h2 id="another">Another</h2><p>Next section</p>
            "#
                .to_owned(),
            ),
            ..Default::default()
        };

        // Act
        let docs = apache_documents(&apache)?;

        // Assert
        let [intro, directive, another] = docs.as_slice() else {
            anyhow::bail!("expected an introduction and two anchored sections");
        };
        assert_eq!("/portfolio/mod_rewrite.html", intro.url);
        assert_eq!("Module overview Intro & examples", intro.body);
        assert_eq!("/portfolio/mod_rewrite.html#rewriterule", directive.url);
        assert_eq!("Директива RewriteRule", directive.title);
        assert_eq!("Changes URL paths. Examples Query strings", directive.body);
        assert_eq!("Next section", another.body);
        Ok(())
    }

    #[test]
    fn apache_indexes_directives_from_the_embedded_documents() -> Result<()> {
        // Arrange
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let documents = read_apache_documents(&base)?;

        // Act
        let records = documents
            .iter()
            .map(apache_documents)
            .collect::<Result<Vec<_>>>()?;

        // Assert
        assert!(records.iter().flatten().any(|doc| {
            doc.url == "/portfolio/mod_rewrite.html#rewriterule"
                && doc.title.contains("RewriteRule")
                && doc.body.contains("преобразований")
        }));
        assert!(records.iter().flatten().any(|doc| {
            doc.url == "/portfolio/rewriteguide.html#url" && doc.body.contains("Реальные URL")
        }));
        Ok(())
    }

    #[test]
    fn public_pages_include_rendered_headings_without_site_chrome() -> Result<()> {
        // Arrange
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

        // Act
        let pages = public_pages(&base)?;

        // Assert
        assert_eq!(
            ["/", "/portfolio/", "/blog/"],
            pages
                .iter()
                .map(|p| p.url.as_str())
                .collect::<Vec<_>>()
                .as_slice()
        );
        assert!(
            pages
                .iter()
                .any(|page| page.url == "/" && page.body.contains("блог о программировании"))
        );
        assert!(
            pages
                .iter()
                .all(|page| !page.body.contains("Александр Егоров"))
        );
        Ok(())
    }
}
