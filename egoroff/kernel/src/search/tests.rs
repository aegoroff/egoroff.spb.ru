use std::path::{Path, PathBuf};

use rstest::{fixture, rstest};
use rusqlite::Connection;
use tempfile::TempDir;

use crate::{
    domain::{Download, Post, Storage},
    sqlite::{Mode, Sqlite},
};

use super::*;

struct FileDatabase {
    _directory: TempDir,
    path: PathBuf,
}

#[fixture]
fn database() -> anyhow::Result<FileDatabase> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("search.db");
    Sqlite::open(&path, Mode::ReadWrite)?;
    Ok(FileDatabase {
        _directory: directory,
        path,
    })
}

fn index(
    path: &Path,
    scope: SearchScope,
    sources: &[SourceDocument],
) -> Result<IndexReport, SearchError> {
    SearchIndexer::begin(path, scope)?.reconcile(sources)
}

fn refresh_static(path: &Path, sources: &[SourceDocument]) -> anyhow::Result<Option<IndexReport>> {
    let result = SearchIndexer::begin_static_if_needed(path, || Ok(sources.to_vec()))?;
    Ok(result
        .map(|(indexer, sources)| indexer.reconcile(&sources))
        .transpose()?)
}

fn source(kind: SourceKind, key: &str, title: &str, body: &str) -> SourceDocument {
    SourceDocument {
        kind,
        key: key.to_owned(),
        url: format!("/{key}.html"),
        title: title.to_owned(),
        keywords: String::new(),
        body: body.to_owned(),
        download_id: None,
    }
}

fn post(id: i64, body: &str) -> Post {
    Post {
        id,
        title: format!("Post {id}"),
        is_public: true,
        markdown: true,
        text: body.to_owned(),
        ..Post::default()
    }
}

fn check_integrity(path: &Path) -> rusqlite::Result<()> {
    Connection::open(path)?.execute(
        "INSERT INTO search_fts(search_fts, rank) VALUES ('integrity-check', 1)",
        [],
    )?;
    Ok(())
}

#[rstest]
fn migration_preserves_existing_posts_and_readiness_requires_every_source() -> anyhow::Result<()> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("legacy.db");
    let writer = Connection::open(&path)?;
    writer.execute_batch(
        "CREATE TABLE post (
             id INTEGER PRIMARY KEY,
             title TEXT NOT NULL,
             short_text TEXT NOT NULL,
             text TEXT NOT NULL,
             markdown INTEGER,
             is_public INTEGER,
             created INTEGER NOT NULL,
             modified INTEGER NOT NULL
         )",
    )?;
    writer.execute(
        "INSERT INTO post(id, title, text, short_text, is_public, created, modified)
         VALUES (1, 'Legacy', '<p>existing content</p>', '', 1, 0, 0)",
        [],
    )?;
    let mut reader = SearchReader::open(&path)?;
    let query = SearchQuery::new("existing", 1)?;

    // Act
    let before = reader.search(&query);
    Sqlite::open(&path, Mode::ReadWrite)?;
    let count: i64 =
        writer.query_row("SELECT count(*) FROM search_document", [], |row| row.get(0))?;
    let static_report = index(&path, SearchScope::Static, &[])?;
    let bootstrap = SearchIndexer::begin_bootstrap_if_needed(&path)?
        .ok_or_else(|| anyhow::anyhow!("first bootstrap must reserve a job"))?
        .reconcile(&[])?;
    let after = reader.search(&query)?;

    // Assert
    assert!(matches!(before, Err(SearchError::NotReady)));
    assert_eq!(count, 0);
    assert!(!static_report.ready);
    assert!(bootstrap.ready);
    assert!(SearchIndexer::begin_bootstrap_if_needed(&path)?.is_none());
    assert_eq!(
        after.items.first().map(|item| item.url.as_str()),
        Some("/blog/1.html")
    );
    check_integrity(&path)?;
    Ok(())
}

#[rstest]
fn post_write_paths_update_search_across_connections(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    index(&db.path, SearchScope::All, &[])?;
    let mut reader = SearchReader::open(&db.path)?;
    let old = SearchQuery::new("obsolete", 1)?;
    let new = SearchQuery::new("replacement", 1)?;
    let tag = SearchQuery::new("indieauth", 1)?;

    // Act and Assert
    writer.upsert_post(post(1, "obsolete"))?;
    assert_eq!(reader.search(&old)?.total, 1);

    let mut updated = post(1, "replacement");
    updated.tags = vec!["IndieAuth".to_owned()];
    writer.upsert_post(updated.clone())?;
    assert_eq!(reader.search(&old)?.total, 0);
    assert_eq!(reader.search(&new)?.total, 1);
    assert_eq!(reader.search(&tag)?.total, 1);

    updated.is_public = false;
    writer.upsert_post(updated)?;
    assert_eq!(reader.search(&new)?.total, 0);
    assert_eq!(reader.search(&tag)?.total, 0);

    writer.upsert_post(post(1, "replacement"))?;
    writer.delete_post(1)?;
    assert_eq!(reader.search(&new)?.total, 0);
    check_integrity(&db.path)?;
    Ok(())
}

#[rstest]
fn indexer_reads_latest_posts_and_repairs_legacy_writes(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    writer.upsert_post(post(1, "stale"))?;
    writer.upsert_post(post(2, "draft"))?;
    let job = SearchIndexer::begin(&db.path, SearchScope::All)?;

    // Act
    writer.upsert_post(post(1, "original"))?;
    writer.upsert_post(Post {
        is_public: false,
        ..post(2, "draft")
    })?;
    job.reconcile(&[])?;
    let legacy = Connection::open(&db.path)?;
    legacy.execute("UPDATE post SET text = 'legacy edit' WHERE id = 1", [])?;
    let dirty = SearchIndexer::is_current(&db.path, SearchScope::Blog)?;
    let mut reader = SearchReader::open(&db.path)?;
    let original = SearchQuery::new("original", 1)?;
    let needs_rebuild = reader.search(&original);
    let index = SearchIndexer::begin_bootstrap_if_needed(&db.path)?
        .ok_or_else(|| anyhow::anyhow!("legacy edit must invalidate readiness"))?;
    index.reconcile(&[])?;

    // Assert
    assert!(!dirty);
    assert!(matches!(needs_rebuild, Err(SearchError::NotReady)));
    for term in ["stale", "original", "draft"] {
        assert_eq!(reader.search(&SearchQuery::new(term, 1)?)?.total, 0);
    }
    assert_eq!(
        reader.search(&SearchQuery::new("legacy edit", 1)?)?.total,
        1
    );
    check_integrity(&db.path)?;
    Ok(())
}

#[rstest]
fn scoped_refresh_fences_overlapping_snapshots_but_allows_independent_sources(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    index(&db.path, SearchScope::All, &[])?;
    let outdated = SearchIndexer::begin(&db.path, SearchScope::Static)?;
    let latest = SearchIndexer::begin(&db.path, SearchScope::Pages)?;
    let apache = SearchIndexer::begin(&db.path, SearchScope::Apache)?;

    // Act
    latest.reconcile(&[source(
        SourceKind::Page,
        "about",
        "Current",
        "current value",
    )])?;
    apache.reconcile(&[source(
        SourceKind::Apache,
        "apache",
        "Apache",
        "mod_rewrite",
    )])?;
    let rejected = outdated.reconcile(&[source(SourceKind::Page, "about", "Old", "old value")]);

    // Assert
    assert!(matches!(rejected, Err(SearchError::Superseded)));
    let mut reader = SearchReader::open(&db.path)?;
    assert_eq!(reader.search(&SearchQuery::new("current", 1)?)?.total, 1);
    assert_eq!(reader.search(&SearchQuery::new("old", 1)?)?.total, 0);
    assert_eq!(
        reader.search(&SearchQuery::new("mod_rewrite", 1)?)?.total,
        1
    );
    Ok(())
}

#[rstest]
fn source_refresh_skips_unchanged_and_rolls_back_replacements_on_failure(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let first = source(SourceKind::Page, "first", "First", "kept");
    let second = source(SourceKind::Page, "second", "Second", "removed");
    index(&db.path, SearchScope::All, &[first.clone(), second])?;
    let trigger = Connection::open(&db.path)?;
    trigger.execute_batch(
        "CREATE TRIGGER reject_document BEFORE INSERT ON search_document
         WHEN new.source_key = 'rejected' BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
    )?;
    let mut reader = SearchReader::open(&db.path)?;

    // Act
    let failed = index(
        &db.path,
        SearchScope::Pages,
        &[
            source(
                SourceKind::Page,
                "replacement",
                "Replacement",
                "uncommitted",
            ),
            source(SourceKind::Page, "rejected", "Rejected", ""),
        ],
    );
    let before = reader.search(&SearchQuery::new("removed", 1)?)?;
    let rolled_back = reader.search(&SearchQuery::new("uncommitted", 1)?)?;
    let report = index(&db.path, SearchScope::Pages, &[first])?;
    let after = reader.search(&SearchQuery::new("removed", 1)?)?;

    // Assert
    assert!(matches!(failed, Err(SearchError::Database(_))));
    assert_eq!(before.total, 1);
    assert_eq!(rolled_back.total, 0);
    assert_eq!(after.total, 0);
    assert_eq!(
        (report.changed, report.unchanged, report.removed),
        (0, 1, 1)
    );
    check_integrity(&db.path)?;
    Ok(())
}

#[rstest]
fn unchanged_static_sources_skip_while_another_connection_reserves_writes(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut apache = source(SourceKind::Apache, "shared-key", "Apache", "Rewrite guide");
    let page = source(SourceKind::Page, "shared-key", "About", "About this site");
    index(
        &db.path,
        SearchScope::Static,
        &[apache.clone(), page.clone()],
    )?;
    apache.body = " Rewrite\n  guide ".to_owned();
    let writer = Connection::open(&db.path)?;
    writer.execute_batch("BEGIN IMMEDIATE")?;

    // Act
    let current = refresh_static(&db.path, &[page, apache])?;

    // Assert
    assert!(current.is_none());
    writer.execute_batch("ROLLBACK")?;
    Ok(())
}

#[rstest]
fn static_preflight_checks_both_source_generations_and_formats(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    index(&db.path, SearchScope::Apache, &[])?;
    let initialized = refresh_static(&db.path, &[])?;
    let current = refresh_static(&db.path, &[])?;
    let active = SearchIndexer::begin(&db.path, SearchScope::Apache)?;

    // Act
    let unsettled = refresh_static(&db.path, &[])?;
    let superseded = active.reconcile(&[]);
    let writer = Connection::open(&db.path)?;
    writer.execute(
        "UPDATE search_state SET format_version = ?1 WHERE kind = 'page'",
        [FORMAT_VERSION - 1],
    )?;
    let outdated = refresh_static(&db.path, &[])?;

    // Assert
    assert!(initialized.is_some());
    assert!(current.is_none());
    assert!(unsettled.is_some());
    assert!(matches!(superseded, Err(SearchError::Superseded)));
    assert!(outdated.is_some());
    Ok(())
}

#[rstest]
fn static_preflight_detects_changed_missing_extra_and_stale_documents(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let apache = source(SourceKind::Apache, "apache", "Apache", "Rewrite guide");
    let page = source(SourceKind::Page, "about", "About", "About this site");
    let indexed = &[apache.clone(), page.clone()];
    index(&db.path, SearchScope::Static, indexed)?;
    let mut changed_page = page.clone();
    changed_page.body.push_str(" in December");

    // Act
    let changed = refresh_static(&db.path, &[apache.clone(), changed_page])?;
    let dropped_source = refresh_static(&db.path, std::slice::from_ref(&apache))?;
    let invalid = refresh_static(&db.path, &[page.clone(), page]);
    index(&db.path, SearchScope::Static, indexed)?;
    let writer = Connection::open(&db.path)?;
    writer.execute("DELETE FROM search_document WHERE source_key = 'about'", [])?;
    let missing_row = refresh_static(&db.path, indexed)?;
    writer.execute(
        "UPDATE search_document SET title_terms = 'legacy' WHERE source_key = 'apache'",
        [],
    )?;
    let repaired = refresh_static(&db.path, indexed)?;

    // Assert
    assert!(changed.is_some_and(|report| report.changed == 1));
    assert!(dropped_source.is_some_and(|report| report.removed == 1));
    assert!(invalid.is_err_and(|error| matches!(
        error.downcast_ref::<SearchError>(),
        Some(SearchError::InvalidDocument { .. })
    )));
    assert!(missing_row.is_some_and(|report| report.changed == 1));
    assert!(repaired.is_some_and(|report| report.changed == 1));
    assert!(refresh_static(&db.path, indexed)?.is_none());
    check_integrity(&db.path)?;
    Ok(())
}

#[rstest]
#[case::same_content("unchanged", true)]
#[case::different_content("newer", true)]
#[case::new_database("newer", false)]
fn newer_static_refresh_supersedes_one_that_is_still_loading(
    #[case] newer_body: &str,
    #[case] existing: bool,
) -> anyhow::Result<()> {
    // Arrange
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("search.db");
    let older = source(SourceKind::Page, "about", "About", "unchanged");
    let newer = source(SourceKind::Page, "about", "About", newer_body);
    if existing {
        index(&path, SearchScope::Static, std::slice::from_ref(&older))?;
    }

    // Act
    let overtaken = SearchIndexer::begin_static_if_needed(&path, || {
        index(&path, SearchScope::Static, std::slice::from_ref(&newer))?;
        Ok(vec![older])
    });

    // Assert
    assert!(overtaken.is_err_and(|error| matches!(
        error.downcast_ref::<SearchError>(),
        Some(SearchError::Superseded)
    )));
    assert!(refresh_static(&path, &[newer])?.is_none());
    Ok(())
}

#[rstest]
fn current_bootstrap_skips_while_another_connection_reserves_writes(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    index(&db.path, SearchScope::Bootstrap, &[])?;
    let writer = Connection::open(&db.path)?;
    writer.execute_batch("BEGIN IMMEDIATE")?;

    // Act
    let skipped = SearchIndexer::begin_bootstrap_if_needed(&db.path)?;

    // Assert
    assert!(skipped.is_none());
    writer.execute_batch("ROLLBACK")?;
    Ok(())
}

#[rstest]
fn download_visibility_and_title_follow_current_metadata(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    let latest = Download {
        id: 2,
        title: "Disk usage".to_owned(),
    };
    let mut document = source(SourceKind::Download, "download", "Dirstat-linux.zip", "");
    document.keywords.clone_from(&document.title);
    document.download_id = Some(latest.id);
    let pending = SearchIndexer::begin(&db.path, SearchScope::All)?;
    let mut reader = SearchReader::open(&db.path)?;

    // Act and Assert
    writer.upsert_download(latest.clone())?;
    pending.reconcile(std::slice::from_ref(&document))?;
    let query = SearchQuery::new("dirstat linux", 1)?;
    assert_eq!(
        reader
            .search(&query)?
            .items
            .first()
            .map(|item| item.title.as_str()),
        Some("Disk usage")
    );
    writer.delete_download(latest.id)?;
    index(&db.path, SearchScope::Downloads, &[document])?;
    assert_eq!(reader.search(&query)?.total, 0);

    writer.upsert_download(Download {
        title: "Renamed utility".to_owned(),
        ..latest
    })?;
    assert_eq!(
        reader
            .search(&query)?
            .items
            .first()
            .map(|item| item.title.as_str()),
        Some("Renamed utility")
    );
    assert_eq!(reader.search(&SearchQuery::new("disk usage", 1)?)?.total, 0);
    check_integrity(&db.path)?;
    Ok(())
}

fn download_source(id: i64, key: &str) -> SourceDocument {
    SourceDocument {
        download_id: Some(id),
        keywords: format!("{key}.zip"),
        ..source(SourceKind::Download, key, key, "Archive  for Linux")
    }
}

#[rstest]
fn unchanged_download_inventory_is_read_only_and_order_independent(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let first = download_source(1, "first");
    let second = download_source(2, "second");
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    writer.upsert_download(Download {
        id: 1,
        title: "First archive".to_owned(),
    })?;
    index(
        &db.path,
        SearchScope::Downloads,
        &[first.clone(), second.clone()],
    )?;
    let reservation = Connection::open(&db.path)?;
    reservation.execute_batch("BEGIN IMMEDIATE")?;

    // Act
    let current = SearchIndexer::downloads_current(&db.path, &[second, first])?;

    // Assert
    assert!(current);
    reservation.execute_batch("ROLLBACK")?;
    Ok(())
}

#[rstest]
#[case(|doc: &mut SourceDocument| doc.key.push('x'))]
#[case(|doc: &mut SourceDocument| doc.url.push('x'))]
#[case(|doc: &mut SourceDocument| doc.title.push('x'))]
#[case(|doc: &mut SourceDocument| doc.keywords.push('x'))]
#[case(|doc: &mut SourceDocument| doc.body.push('x'))]
#[case(|doc: &mut SourceDocument| doc.download_id = Some(2))]
fn changed_manifest_fields_prevent_download_skip(
    database: anyhow::Result<FileDatabase>,
    #[case] change: fn(&mut SourceDocument),
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut document = download_source(1, "file");
    index(
        &db.path,
        SearchScope::Downloads,
        std::slice::from_ref(&document),
    )?;
    change(&mut document);

    // Act
    let current = SearchIndexer::downloads_current(&db.path, &[document])?;

    // Assert
    assert!(!current);
    Ok(())
}

#[rstest]
fn download_preflight_detects_missing_extra_and_duplicate_inventory_entries(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let document = download_source(1, "file");
    let extra = download_source(2, "another");
    index(
        &db.path,
        SearchScope::Downloads,
        std::slice::from_ref(&document),
    )?;

    // Act and Assert
    assert!(!SearchIndexer::downloads_current(&db.path, &[])?);
    assert!(!SearchIndexer::downloads_current(
        &db.path,
        &[document.clone(), extra]
    )?);
    assert!(matches!(
        SearchIndexer::downloads_current(&db.path, &[document.clone(), document]),
        Err(SearchError::InvalidDocument { .. })
    ));
    Ok(())
}

#[rstest]
fn download_preflight_requires_migrated_initialized_current_format() -> anyhow::Result<()> {
    // Arrange
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("search.db");

    // Act and Assert
    assert!(!SearchIndexer::downloads_current(&path, &[])?);
    assert!(!path.try_exists()?);
    let writer = Connection::open(&path)?;
    assert!(!SearchIndexer::downloads_current(&path, &[])?);
    drop(Sqlite::open(&path, Mode::ReadWrite)?);
    assert!(!SearchIndexer::downloads_current(&path, &[])?);
    index(&path, SearchScope::Downloads, &[])?;
    assert!(SearchIndexer::downloads_current(&path, &[])?);
    let set_version = |version| {
        writer.execute(
            "UPDATE search_state SET format_version = ?1 WHERE kind = 'download'",
            [version],
        )
    };
    set_version(FORMAT_VERSION - 1)?;
    assert!(!SearchIndexer::downloads_current(&path, &[])?);
    set_version(FORMAT_VERSION + 1)?;
    assert!(!SearchIndexer::downloads_current(&path, &[])?);
    assert!(matches!(
        SearchIndexer::begin(&path, SearchScope::Downloads),
        Err(SearchError::Superseded)
    ));
    let (requested, indexed): (i64, i64) = writer.query_row(
        "SELECT requested_generation, indexed_generation FROM search_state WHERE kind = 'download'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(requested, indexed);
    Ok(())
}

#[rstest]
fn download_preflight_does_not_skip_an_in_flight_or_abandoned_reservation(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let supplied = &[download_source(1, "file")];
    index(&db.path, SearchScope::Downloads, supplied)?;
    let older = SearchIndexer::begin(&db.path, SearchScope::Downloads)?;

    // Act
    let in_flight = SearchIndexer::downloads_current(&db.path, supplied)?;
    let newer = SearchIndexer::begin(&db.path, SearchScope::Downloads)?;
    let superseded = older.reconcile(&[]);
    drop(newer);
    let abandoned = SearchIndexer::downloads_current(&db.path, supplied)?;
    index(&db.path, SearchScope::Downloads, supplied)?;

    // Assert
    assert!(!in_flight);
    assert!(matches!(superseded, Err(SearchError::Superseded)));
    assert!(!abandoned);
    assert!(SearchIndexer::downloads_current(&db.path, supplied)?);
    Ok(())
}

#[rstest]
fn download_preflight_distinguishes_current_metadata_from_legacy_changes_and_missing_index_rows(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let supplied = &[download_source(1, "file")];
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    index(&db.path, SearchScope::Downloads, supplied)?;
    let legacy = Connection::open(&db.path)?;

    // Act
    writer.upsert_download(Download {
        id: 1,
        title: "Updated  from admin".to_owned(),
    })?;
    let admin_current = SearchIndexer::downloads_current(&db.path, supplied)?;
    legacy.execute(
        "UPDATE file SET title = 'Updated by a legacy writer' WHERE id = 1",
        [],
    )?;
    let legacy_current = SearchIndexer::downloads_current(&db.path, supplied)?;
    index(&db.path, SearchScope::Downloads, supplied)?;
    legacy.execute(
        "UPDATE search_document SET title = 'Drifted' WHERE source_key = 'file'",
        [],
    )?;
    let stale = SearchIndexer::downloads_current(&db.path, supplied)?;
    index(&db.path, SearchScope::Downloads, supplied)?;
    legacy.execute(
        "UPDATE search_document SET keyword_terms = 'legacy' WHERE source_key = 'file'",
        [],
    )?;
    let legacy_terms = SearchIndexer::downloads_current(&db.path, supplied)?;
    let repaired = index(&db.path, SearchScope::Downloads, supplied)?;
    legacy.execute("DELETE FROM search_document WHERE source_key = 'file'", [])?;
    let missing = SearchIndexer::downloads_current(&db.path, supplied)?;
    index(&db.path, SearchScope::Downloads, supplied)?;

    // Assert
    assert!(admin_current);
    assert!(!legacy_current);
    assert!(!stale);
    assert!(!legacy_terms);
    assert_eq!(repaired.changed, 1);
    assert!(!missing);
    assert!(SearchIndexer::downloads_current(&db.path, supplied)?);
    check_integrity(&db.path)?;
    Ok(())
}

#[rstest]
#[case("C++")]
#[case("C#")]
#[case(".NET")]
#[case("mod_rewrite")]
#[case(".htaccess")]
#[case("rust-embed")]
#[case("редиректами")]
fn finds_technical_and_inflected_terms(
    database: anyhow::Result<FileDatabase>,
    #[case] phrase: &str,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let wanted = source(
        SourceKind::Apache,
        "wanted",
        "Terms",
        "C++, C#, .NET, mod_rewrite, .htaccess, rust-embed, редиректы.",
    );
    let decoy = source(
        SourceKind::Page,
        "decoy",
        "Keywords",
        "C NET mod rewrite htaccess rust embed",
    );
    index(&db.path, SearchScope::All, &[wanted, decoy])?;

    // Act
    let matches = SearchReader::open(&db.path)?.search(&SearchQuery::new(phrase, 1)?)?;

    // Assert
    assert_eq!(matches.total, 1);
    assert_eq!(
        matches.items.first().map(|item| item.url.as_str()),
        Some("/wanted.html")
    );
    assert!(
        matches
            .items
            .first()
            .is_some_and(|item| item.snippet.iter().any(|part| part.matched))
    );
    Ok(())
}

#[rstest]
fn weighted_ranking_and_pagination_are_stable(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut sources: Vec<_> = (0..20)
        .rev()
        .map(|number| {
            source(
                SourceKind::Page,
                &format!("page-{number:02}"),
                "Example",
                "redirect",
            )
        })
        .collect();
    sources.push(source(SourceKind::Page, "primary", "Redirect", "Example"));
    index(&db.path, SearchScope::All, &sources)?;
    let mut reader = SearchReader::open(&db.path)?;

    // Act
    let first = reader.search(&SearchQuery::new("redirect", 1)?)?;
    let second = reader.search(&SearchQuery::new("redirect", 11)?)?;
    let beyond = reader.search(&SearchQuery::new("redirect", 42)?)?;

    // Assert
    assert_eq!((first.total, first.page, first.pages), (21, 1, 3));
    assert_eq!(
        first.items.first().map(|item| item.url.as_str()),
        Some("/primary.html")
    );
    assert_eq!(
        second.items.first().map(|item| item.url.as_str()),
        Some("/page-09.html")
    );
    assert_eq!(beyond.page, 5);
    assert!(beyond.items.is_empty());
    assert_eq!(beyond.total, 21);
    Ok(())
}

#[rstest]
#[case("что такое mod_rewrite", &["mod_rewrite"])]
#[case("Настройки mod_rewrite в Apache", &["Настройка", "mod_rewrite", "Apache"])]
#[case("how to use the mod_rewrite", &["use", "mod_rewrite"])]
#[case("для", &["для"])]
fn stop_words_are_ignored_unless_the_query_has_nothing_else(
    database: anyhow::Result<FileDatabase>,
    #[case] phrase: &str,
    #[case] highlighted: &[&str],
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let document = source(
        SourceKind::Apache,
        "guide",
        "Guide",
        "Настройка для сервера: use mod_rewrite, Apache",
    );
    index(&db.path, SearchScope::All, &[document])?;

    // Act
    let matches = SearchReader::open(&db.path)?.search(&SearchQuery::new(phrase, 1)?)?;

    // Assert
    assert_eq!(matches.total, 1);
    let marked: Vec<_> = matches
        .items
        .iter()
        .flat_map(|item| &item.snippet)
        .filter(|segment| segment.matched)
        .map(|segment| segment.text.as_str())
        .collect();
    assert_eq!(marked, highlighted);
    Ok(())
}

#[rstest]
#[case("   ")]
#[case("\"*()")]
#[case("token ".repeat(17))]
#[case("я".repeat(201))]
fn query_rejects_empty_or_unbounded_input(#[case] input: impl AsRef<str>) {
    // Act
    let parsed = SearchQuery::new(input.as_ref(), 1);

    // Assert
    assert!(matches!(parsed, Err(SearchError::InvalidQuery)));
}

#[test]
fn html_extraction_decodes_entities_and_preserves_inline_words() {
    // Arrange
    let input = "<p>mod_<b>rewrite</b> &amp; C&#43;&#43;</p><script>hidden</script><div hidden>omitted</div> visible";

    // Act
    let output = plain_html(input);

    // Assert
    assert_eq!(output, "mod_rewrite & C++ visible");
}

#[rstest]
fn snippets_return_literal_text_and_ignore_fts_syntax(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    writer.upsert_post(post(1, "`<mark>mod_rewrite</mark>` OR docs"))?;
    writer.upsert_post(post(2, "mod_rewrite"))?;
    index(&db.path, SearchScope::All, &[])?;

    // Act
    let data =
        SearchReader::open(&db.path)?.search(&SearchQuery::new("\"mod_rewrite\" OR docs*", 1)?)?;

    // Assert
    assert_eq!(data.total, 1);
    let text: String = data
        .items
        .into_iter()
        .flat_map(|item| item.snippet.into_iter().map(|segment| segment.text))
        .collect();
    assert_eq!(text, "<mark>mod_rewrite</mark> OR docs");
    Ok(())
}

#[rstest]
#[case("mod_rewrite", "mod_rewrite", "Documentation index")]
#[case("RewriteRule", "mod_rewrite#rewriterule", "Rule syntax")]
#[case("RewriteCond", "mod_rewrite#rewritecond", "Condition syntax")]
#[case("C++", "examples#C%2B%2B", "Language example")]
fn exact_canonical_identifiers_outrank_mentions(
    database: anyhow::Result<FileDatabase>,
    #[case] phrase: &str,
    #[case] identifier: &str,
    #[case] title: &str,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let (page, anchor) = identifier
        .split_once('#')
        .map_or((identifier, None), |(page, anchor)| (page, Some(anchor)));
    let url = anchor.map_or_else(
        || format!("/{page}.html"),
        |anchor| format!("/{page}.html#{anchor}"),
    );
    let target = SourceDocument {
        url: url.clone(),
        ..source(SourceKind::Apache, identifier, title, "Official reference")
    };
    let other = source(
        SourceKind::Apache,
        "guide",
        phrase,
        &format!("{phrase} {phrase} {phrase}"),
    );
    index(&db.path, SearchScope::All, &[target, other])?;

    // Act
    let matches = SearchReader::open(&db.path)?.search(&SearchQuery::new(phrase, 1)?)?;

    // Assert
    assert_eq!(matches.total, 2);
    assert_eq!(
        matches.items.first().map(|item| item.url.as_str()),
        Some(url.as_str())
    );
    Ok(())
}

#[rstest]
#[case("redirect")]
#[case("Redirects")]
#[case("redirected")]
#[case("redirecting")]
fn stems_english_words(
    database: anyhow::Result<FileDatabase>,
    #[case] query: &str,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let document = source(SourceKind::Apache, "guide", "Guide", "External redirects");
    index(&db.path, SearchScope::All, &[document])?;

    // Act
    let matches = SearchReader::open(&db.path)?.search(&SearchQuery::new(query, 1)?)?;

    // Assert
    assert_eq!(matches.total, 1);
    assert!(matches.items.first().is_some_and(|item| {
        item.snippet
            .iter()
            .any(|segment| segment.matched && segment.text == "redirects")
    }));
    Ok(())
}

#[rstest]
#[case("веб-сервер")]
#[case("сервер")]
#[case("веб сервер")]
fn stems_russian_compounds(
    database: anyhow::Result<FileDatabase>,
    #[case] query: &str,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    let document = source(
        SourceKind::Apache,
        "guide",
        "Работа с приложениями",
        "Работа с веб-сервером",
    );
    index(&db.path, SearchScope::All, &[document])?;

    // Act
    let matches = SearchReader::open(&db.path)?.search(&SearchQuery::new(query, 1)?)?;

    // Assert
    assert_eq!(matches.total, 1);
    assert!(matches.items.first().is_some_and(|item| {
        item.snippet
            .iter()
            .any(|segment| segment.matched && segment.text == "веб-сервером")
    }));
    Ok(())
}

#[rstest]
fn simultaneous_creates_allocate_distinct_posts_and_index_both(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    use std::{sync::Barrier, thread, time::Duration};

    // Arrange
    let db = database?;
    index(&db.path, SearchScope::All, &[])?;
    let mut first = Sqlite::open(&db.path, Mode::ReadWrite)?;
    let mut second = Sqlite::open(&db.path, Mode::ReadWrite)?;
    let allocated = Barrier::new(2);

    // Act
    let ids = thread::scope(|scope| -> anyhow::Result<[i64; 2]> {
        let first = scope.spawn(|| {
            first.create_post(|id| {
                allocated.wait();
                thread::sleep(Duration::from_millis(100));
                post(id, "first concurrent article")
            })
        });
        let second = scope.spawn(|| {
            allocated.wait();
            second.create_post(|id| post(id, "second concurrent article"))
        });
        let join =
            |handle: thread::ScopedJoinHandle<'_, rusqlite::Result<i64>>| -> anyhow::Result<i64> {
                Ok(handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("post writer panicked"))??)
            };
        Ok([join(first)?, join(second)?])
    })?;
    let mut reader = SearchReader::open(&db.path)?;
    let matches = reader.search(&SearchQuery::new("concurrent", 1)?)?;

    // Assert
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        first.count_posts(&crate::domain::PostsRequest::default())?,
        2
    );
    assert_eq!(matches.total, 2);
    check_integrity(&db.path)?;
    Ok(())
}

#[rstest]
fn legacy_private_replace_and_orphan_cleanup_remove_old_snippets(
    database: anyhow::Result<FileDatabase>,
) -> anyhow::Result<()> {
    // Arrange
    let db = database?;
    index(&db.path, SearchScope::All, &[])?;
    let mut writer = Sqlite::open(&db.path, Mode::ReadWrite)?;
    writer.upsert_post(post(1, "stale snippet"))?;
    writer.upsert_post(post(2, "orphan snippet"))?;
    let legacy = Connection::open(&db.path)?;
    legacy.pragma_update(None, "recursive_triggers", "OFF")?;
    let mut reader = SearchReader::open(&db.path)?;

    // Act
    legacy.execute(
        "INSERT OR REPLACE INTO post(id, title, short_text, text, is_public, created, modified)
         VALUES (1, 'Private', '', 'private snippet', 0, 0, 0)",
        [],
    )?;
    let replacement = reader.search(&SearchQuery::new("snippet", 1)?)?;
    legacy.execute_batch("DROP TRIGGER search_post_delete; DELETE FROM post WHERE id = 2;")?;
    let report = index(&db.path, SearchScope::Blog, &[])?;
    let after_reconcile = reader.search(&SearchQuery::new("snippet", 1)?)?;

    // Assert
    assert_eq!(replacement.total, 1);
    assert_eq!(
        replacement.items.first().map(|item| item.url.as_str()),
        Some("/blog/2.html")
    );
    assert_eq!(report.removed, 1);
    assert_eq!(after_reconcile.total, 0);
    check_integrity(&db.path)?;
    Ok(())
}
