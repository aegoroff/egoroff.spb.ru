use std::{collections::HashMap, path::Path, time::Duration};

use anyhow::Context;
use chrono::{DateTime, Utc};
use itertools::Itertools;
use rusqlite::{
    Connection, Error, ErrorCode, OpenFlags, Row, Transaction, TransactionBehavior, params,
};

use crate::{
    domain::{
        Download, Folder, OAuthProvider, Post, PostsRequest, SmallPost, Storage, TagAggregate, User,
    },
    search::{self, IndexedDocument},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    ReadWrite,
    ReadOnly,
}

pub const DATABASE: &str = "egoroff.db";

/// Fits every distinct statement below, so none is evicted and re-parsed.
const STATEMENT_CACHE_CAPACITY: usize = 64;
pub struct Sqlite {
    conn: Connection,
}

macro_rules! datetime_from_row {
    ($row:ident, $ix:expr) => {{
        let timespamp: i64 = $row.get($ix)?;
        DateTime::<Utc>::from_timestamp(timespamp, 0).unwrap_or_default()
    }};
}

/// The schema as it was before versioning; `IF NOT EXISTS` keeps it a no-op
/// on databases that already have these tables.
const BASELINE: &str = "
    CREATE TABLE IF NOT EXISTS post (
        id              INTEGER PRIMARY KEY,
        title           TEXT NOT NULL,
        short_text      TEXT NOT NULL,
        text            TEXT NOT NULL,
        markdown        INTEGER,
        is_public       INTEGER,
        created         INTEGER NOT NULL,
        modified        INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS created_ix ON post(created);
    CREATE TABLE IF NOT EXISTS tag (
        tag             TEXT PRIMARY KEY
    );
    CREATE TABLE IF NOT EXISTS post_tag (
        post_id         INTEGER NOT NULL,
        tag             TEXT NOT NULL,
        PRIMARY KEY (post_id, tag),
        FOREIGN KEY(post_id) REFERENCES post(id) ON UPDATE CASCADE ON DELETE CASCADE,
        FOREIGN KEY(tag) REFERENCES tag(tag)
    );
    CREATE TABLE IF NOT EXISTS post_remap (
        post_id         INTEGER NOT NULL,
        old_id          INTEGER NOT NULL,
        PRIMARY KEY (post_id),
        FOREIGN KEY(post_id) REFERENCES post(id) ON UPDATE CASCADE ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS folder (
        bucket          TEXT PRIMARY KEY,
        title           TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS file (
        id              INTEGER PRIMARY KEY,
        title           TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS user (
        created         INTEGER NOT NULL,
        email           TEXT NOT NULL,
        name            TEXT NOT NULL,
        login           TEXT NOT NULL,
        avatar_url      TEXT NOT NULL,
        federated_id    TEXT NOT NULL,
        admin           INTEGER NOT NULL,
        verified        INTEGER NOT NULL,
        provider        TEXT NOT NULL,
        PRIMARY KEY (federated_id, provider)
    );
    CREATE TABLE IF NOT EXISTS oauth_provider (
        name            TEXT PRIMARY KEY,
        clientid        TEXT NOT NULL,
        secret          TEXT NOT NULL,
        redirect_url    TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS oauth_provider_scopes (
        provider        TEXT NOT NULL,
        scope           TEXT NOT NULL,
        PRIMARY KEY (provider, scope),
        FOREIGN KEY(provider) REFERENCES oauth_provider(name)
    );
";

/// Schema changes in the order they are applied; `PRAGMA user_version` holds
/// how many of them a database has. Append only: an applied migration must
/// never change.
const MIGRATIONS: &[&str] = &[BASELINE, search::MIGRATION];

impl Storage for Sqlite {
    fn get_small_posts(
        &self,
        limit: i32,
        offset: i32,
        request: &PostsRequest,
    ) -> anyhow::Result<Vec<crate::domain::SmallPost>> {
        let files: Vec<crate::domain::SmallPost> = match &request.tag {
            Some(tag) => {
                let mut stmt = self.conn.prepare_cached("SELECT id, title, created, short_text, markdown \
                                    FROM post INNER JOIN post_tag ON post_tag.post_id = post.id 
                                    WHERE is_public = 1 AND post_tag.tag = ?3 ORDER BY created DESC LIMIT ?1 OFFSET ?2")?;
                let files =
                    stmt.query_map(params![limit, offset, tag], Sqlite::map_small_post_row)?;
                files.filter_map(std::result::Result::ok).collect()
            }
            None => {
                if let Some(period) = request.as_query_period() {
                    let mut stmt = self.conn.prepare_cached(
                        "SELECT id, title, created, short_text, markdown \
                    FROM post WHERE is_public = 1 AND created BETWEEN ?1 AND ?2 ORDER BY created DESC LIMIT ?3 OFFSET ?4",
                    )?;
                    let files = stmt.query_map(
                        [
                            period.from.timestamp(),
                            period.to.timestamp(),
                            i64::from(limit),
                            i64::from(offset),
                        ],
                        Sqlite::map_small_post_row,
                    )?;
                    files.filter_map(std::result::Result::ok).collect()
                } else {
                    let mut stmt = self.conn.prepare_cached(
                        "SELECT id, title, created, short_text, markdown \
                    FROM post WHERE is_public = 1 ORDER BY created DESC LIMIT ?1 OFFSET ?2",
                    )?;
                    let files = stmt.query_map([limit, offset], Sqlite::map_small_post_row)?;
                    files.filter_map(std::result::Result::ok).collect()
                }
            }
        };
        Ok(files)
    }

    fn get_post(&self, id: i64) -> anyhow::Result<crate::domain::Post> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tag FROM post_tag WHERE post_tag.post_id = ?1")?;
        let tags = stmt.query_map([id], |row| {
            let tag = row.get(0)?;
            Ok(tag)
        })?;

        let mut stmt = self.conn.prepare_cached(
            "SELECT title, created, short_text, markdown, text, is_public, modified FROM post WHERE id = ?1",
        )?;
        let post: Post = stmt.query_row([id], |row| {
            let post = Post {
                created: datetime_from_row!(row, 1),
                modified: datetime_from_row!(row, 6),
                id,
                title: row.get(0)?,
                short_text: row.get(2)?,
                text: row.get(4)?,
                markdown: row.get(3)?,
                is_public: row.get(5)?,
                tags: tags.filter_map(std::result::Result::ok).collect(),
            };

            Ok(post)
        })?;

        Ok(post)
    }

    fn upsert_post(&mut self, post: crate::domain::Post) -> anyhow::Result<()> {
        let document = search::prepare_post(&post);
        let items = [(post, document)];
        self.upsert(&items, Sqlite::upsert_post)?;
        Ok(())
    }

    fn upsert_download(&mut self, download: crate::domain::Download) -> anyhow::Result<()> {
        let items = vec![download];
        self.upsert(&items, Sqlite::upsert_download)?;
        Ok(())
    }

    fn delete_post(&mut self, id: i64) -> anyhow::Result<usize> {
        Ok(Sqlite::execute_with_retry(|| {
            let tx = self.conn.transaction()?;

            let deleted_count = tx
                .prepare_cached("DELETE FROM post WHERE id = ?1")?
                .execute(params![id])?;

            tx.commit()?;

            Ok(deleted_count)
        })?)
    }

    fn delete_download(&mut self, id: i64) -> anyhow::Result<usize> {
        Ok(Sqlite::execute_with_retry(|| {
            let tx = self.conn.transaction()?;

            let deleted_count = tx
                .prepare_cached("DELETE FROM file WHERE id = ?1")?
                .execute(params![id])?;

            tx.commit()?;

            Ok(deleted_count)
        })?)
    }

    fn count_posts(&self, request: &PostsRequest) -> anyhow::Result<i32> {
        let is_public = i32::from(!request.include_private.unwrap_or(false));

        match &request.tag {
            Some(tag) => {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT COUNT(1) FROM post INNER JOIN post_tag ON post_tag.post_id = post.id \
                          WHERE (is_public = 1 OR is_public = ?2) AND post_tag.tag = ?1",
                )?;
                let params = params![tag, is_public];
                Ok(stmt.query_row(params, |row| row.get(0))?)
            }
            None => {
                if let Some(period) = request.as_query_period() {
                    let mut stmt = self.conn.prepare_cached("SELECT COUNT(1) FROM post WHERE (is_public = 1 OR is_public = ?3) AND created BETWEEN ?1 AND ?2")?;
                    let params = params![period.from.timestamp(), period.to.timestamp(), is_public];
                    Ok(stmt.query_row(params, |row| row.get(0))?)
                } else {
                    let mut stmt = self.conn.prepare_cached(
                        "SELECT COUNT(1) FROM post WHERE is_public = 1 OR is_public = ?1",
                    )?;
                    Ok(stmt.query_row([is_public], |row| row.get(0))?)
                }
            }
        }
    }

    fn get_aggregate_tags(&self) -> anyhow::Result<Vec<crate::domain::TagAggregate>> {
        let mut stmt = self.conn.prepare_cached("SELECT post_tag.tag, count(1) FROM post_tag \
                                                            INNER JOIN post ON post_tag.post_id = post.id WHERE post.is_public = 1 GROUP BY tag")?;
        let files = stmt.query_map([], |row| {
            let tag = TagAggregate {
                title: row.get(0)?,
                count: row.get(1)?,
            };
            Ok(tag)
        })?;

        Ok(files.filter_map(std::result::Result::ok).collect())
    }

    fn get_posts_create_dates(&self) -> anyhow::Result<Vec<DateTime<Utc>>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT created FROM post WHERE is_public = 1 ORDER BY created DESC")?;
        let dates = stmt.query_map([], |row| Ok(datetime_from_row!(row, 0)))?;
        Ok(dates.filter_map(std::result::Result::ok).collect())
    }

    fn get_posts_ids(&self) -> anyhow::Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id FROM post WHERE is_public = 1 ORDER BY created DESC")?;
        let ids = stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            Ok(id)
        })?;
        Ok(ids.filter_map(std::result::Result::ok).collect())
    }

    fn get_user(&self, federated_id: &str, provider: &str) -> anyhow::Result<User> {
        let mut stmt = self.conn.prepare_cached(
        "SELECT created, email, name, login, avatar_url, federated_id, admin, verified, provider \
         FROM user WHERE federated_id=?1 AND provider=?2"
    )?;
        Ok(stmt.query_row([federated_id, provider], Sqlite::map_user_row)?)
    }

    fn upsert_user(&mut self, user: &crate::domain::User) -> anyhow::Result<()> {
        Sqlite::execute_with_retry(|| {
            let tx = self.conn.transaction()?;
            Sqlite::upsert_user(&tx, user)?;
            tx.commit()?;

            Ok(())
        })?;

        Ok(())
    }

    fn get_posts(&self, limit: i32, offset: i32) -> anyhow::Result<Vec<Post>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, title, created, short_text, markdown, text, is_public, modified \
                 FROM post ORDER BY created DESC LIMIT ?1 OFFSET ?2",
        )?;
        let posts_query = stmt.query_map([limit, offset], |row| {
            let post = Post {
                created: datetime_from_row!(row, 2),
                modified: datetime_from_row!(row, 7),
                id: row.get(0)?,
                title: row.get(1)?,
                short_text: row.get(3)?,
                text: row.get(5)?,
                markdown: row.get(4)?,
                is_public: row.get(6)?,
                ..Default::default()
            };

            Ok(post)
        })?;

        let mut stmt = self.conn.prepare_cached(
            "SELECT post_id, tag FROM post_tag WHERE post_id IN (SELECT id FROM post ORDER BY created DESC LIMIT ?1 OFFSET ?2)",
        )?;

        let tags_query = stmt.query_map([limit, offset], |row| Ok((row.get(0)?, row.get(1)?)))?;

        let mut post_tags: HashMap<i64, Vec<String>> = tags_query
            .filter_map(std::result::Result::ok)
            .chunk_by(|(id, _tag)| *id)
            .into_iter()
            .map(|(id, g)| (id, g.map(|(_, tag)| tag).collect()))
            .collect();

        let posts = posts_query
            .filter_map(std::result::Result::ok)
            .map(|mut post| {
                if let Some(tags) = post_tags.get_mut(&post.id) {
                    post.tags.append(tags);
                }
                post
            })
            .collect();

        Ok(posts)
    }

    fn get_new_post_id(&self, id: i64) -> anyhow::Result<i64> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT post_id FROM post_remap WHERE old_id = ?1")?;
        let params = params![id];
        let post_id = stmt.query_row(params, |row| row.get(0))?;
        Ok(post_id)
    }

    fn get_folders(&self) -> anyhow::Result<Vec<Folder>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT bucket, title FROM folder")?;
        let folders_query = stmt.query_map([], |row| {
            let post = Folder {
                bucket: row.get(0)?,
                title: row.get(1)?,
            };

            Ok(post)
        })?;
        Ok(folders_query.collect::<rusqlite::Result<_>>()?)
    }

    fn get_download(&self, id: i64) -> anyhow::Result<Download> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, title FROM file WHERE id=?1")?;
        let file: Download = stmt.query_row([id], |row| {
            let file = Download {
                id: row.get(0)?,
                title: row.get(1)?,
            };

            Ok(file)
        })?;

        Ok(file)
    }

    fn get_downloads(&self, limit: i32, offset: i32) -> anyhow::Result<Vec<Download>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, title FROM file ORDER BY id DESC LIMIT ?1 OFFSET ?2")?;
        let downloads_query = stmt.query_map([limit, offset], |row| {
            let download = Download {
                id: row.get(0)?,
                title: row.get(1)?,
            };

            Ok(download)
        })?;

        let downloads = downloads_query
            .filter_map(std::result::Result::ok)
            .collect();
        Ok(downloads)
    }

    fn count_downloads(&self) -> anyhow::Result<i32> {
        let mut stmt = self.conn.prepare_cached("SELECT COUNT(1) FROM file")?;
        Ok(stmt.query_row([], |row| row.get(0))?)
    }

    fn get_users(&self) -> anyhow::Result<Vec<User>> {
        let mut stmt = self.conn.prepare_cached(
        "SELECT created, email, name, login, avatar_url, federated_id, admin, verified, provider \
         FROM user ORDER BY created DESC"
    )?;
        let rows = stmt.query_map([], Sqlite::map_user_row)?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    fn count_users(&self) -> anyhow::Result<i32> {
        let mut stmt = self.conn.prepare_cached("SELECT COUNT(1) FROM user")?;
        Ok(stmt.query_row([], |row| row.get(0))?)
    }
}

impl Sqlite {
    /// Opens the database; in read-write mode also brings its schema up to date.
    pub fn open<P: AsRef<Path>>(path: P, mode: Mode) -> Result<Sqlite, Error> {
        let c = match mode {
            Mode::ReadWrite => Connection::open(path),
            Mode::ReadOnly => Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY),
        };
        let mut conn = c?;
        // Set once: a flag pragma expires every prepared statement of the connection
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
        if mode == Mode::ReadWrite {
            apply_migrations(&mut conn, MIGRATIONS)?;
        }
        Ok(Self { conn })
    }

    /// Reads the named providers and their scopes in one SQLite snapshot.
    pub fn oauth_providers(
        &self,
        [first, second, third]: [&str; 3],
    ) -> anyhow::Result<[OAuthProvider; 3]> {
        let tx = self.conn.unchecked_transaction()?;
        let read = |name| {
            Self::read_oauth_provider(&tx, name)
                .with_context(|| format!("Failed to create {name} authorizer"))
        };
        let providers = [read(first)?, read(second)?, read(third)?];
        tx.commit()?;
        Ok(providers)
    }

    fn read_oauth_provider(conn: &Connection, name: &str) -> rusqlite::Result<OAuthProvider> {
        let mut scope_statement =
            conn.prepare_cached("SELECT scope FROM oauth_provider_scopes WHERE provider = ?1")?;
        let scopes = scope_statement.query_map([name], |row| row.get(0))?;
        let mut provider_statement = conn.prepare_cached(
            "SELECT name, clientid, secret, redirect_url FROM oauth_provider WHERE name=?1",
        )?;
        provider_statement.query_row([name], |row| {
            Ok(OAuthProvider {
                name: row.get(0)?,
                client_id: row.get(1)?,
                secret: row.get(2)?,
                redirect_url: row.get(3)?,
                scopes: scopes.filter_map(std::result::Result::ok).collect(),
            })
        })
    }

    pub(crate) fn into_connection(self) -> Connection {
        self.conn
    }

    pub(crate) fn create_post(&mut self, make: impl FnOnce(i64) -> Post) -> Result<i64, Error> {
        // SQLite's write reservation makes allocation and insertion atomic
        // across application instances using different connections.
        let conn = &self.conn;
        let tx = Self::execute_with_retry(|| {
            Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        })?;
        let id = tx
            .prepare_cached("SELECT COALESCE(MAX(id), 0) + 1 FROM post")?
            .query_row([], |row| row.get(0))?;
        let post = Post { id, ..make(id) };
        let document = search::prepare_post(&post);
        Self::upsert_post(&tx, &(post, document))?;
        tx.commit()?;
        Ok(id)
    }

    #[cfg(test)]
    pub(crate) fn execute(&self, sql: &str) -> Result<usize, Error> {
        self.conn.execute(sql, [])
    }

    fn map_small_post_row<E: std::convert::From<Error>>(row: &Row<'_>) -> Result<SmallPost, E> {
        let post = SmallPost {
            id: row.get(0)?,
            title: row.get(1)?,
            created: datetime_from_row!(row, 2),
            short_text: row.get(3)?,
            markdown: row.get(4)?,
        };
        Ok(post)
    }

    fn map_user_row(row: &Row<'_>) -> Result<User, Error> {
        Ok(User {
            created: datetime_from_row!(row, 0),
            email: row.get(1)?,
            name: row.get(2)?,
            login: row.get(3)?,
            avatar_url: row.get(4)?,
            federated_id: row.get(5)?,
            admin: row.get(6)?,
            verified: row.get(7)?,
            provider: row.get(8)?,
        })
    }

    fn execute_with_retry<T, F>(mut action: F) -> Result<T, Error>
    where
        F: FnMut() -> Result<T, Error>,
    {
        let mut attempts = 0u32;
        loop {
            match action() {
                Err(Error::SqliteFailure(e, _))
                    if e.code == ErrorCode::DatabaseBusy && attempts < 5 =>
                {
                    std::thread::sleep(Duration::from_millis(50 * 2u64.pow(attempts)));
                    attempts += 1;
                }
                other => return other,
            }
        }
    }

    fn upsert_post(
        tx: &Transaction,
        item: &(Post, Option<IndexedDocument>),
    ) -> Result<usize, Error> {
        let (p, document) = item;
        let now = Utc::now();
        let result = tx.prepare_cached(
            "INSERT INTO post (id, title, short_text, text, created, modified, is_public, markdown) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(id) DO UPDATE SET title=?2, short_text=?3, text=?4, created=?5, modified=?6, is_public=?7, markdown=?8",
        )?
        .execute(params![p.id, p.title, p.short_text, p.text, p.created.timestamp(), now.timestamp(), p.is_public, p.markdown])?;

        let mut tag_statement = tx.prepare_cached(
            "INSERT INTO tag (tag) VALUES (?1)
                ON CONFLICT(tag) DO UPDATE SET tag=?1",
        )?;

        let mut delete_post_tags_statement =
            tx.prepare_cached("DELETE FROM post_tag WHERE post_id=?1")?;
        delete_post_tags_statement.execute(params![p.id])?;

        let mut post_tag_statement = tx.prepare_cached(
            "INSERT INTO post_tag (post_id, tag) VALUES (?1, ?2)
                ON CONFLICT(post_id, tag) DO UPDATE SET post_id=?1, tag=?2",
        )?;

        for t in &p.tags {
            tag_statement.execute(params![t])?;
            post_tag_statement.execute(params![p.id, t])?;
        }

        let mut cleanup_tags_statement = tx.prepare_cached(
            "DELETE FROM tag WHERE tag NOT IN (SELECT DISTINCT tag FROM post_tag)",
        )?;
        cleanup_tags_statement.execute([])?;

        if let Some(document) = document {
            document.store_post(tx)?;
        }

        Ok(result)
    }

    fn upsert_user(tx: &Transaction, u: &User) -> Result<usize, Error> {
        let result = tx.prepare_cached(
            "INSERT INTO user (created, email, name, login, avatar_url, federated_id, admin, verified, provider) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                ON CONFLICT(federated_id, provider) DO UPDATE SET email=?2, name=?3, login=?4, avatar_url=?5",
        )?
        .execute(params![u.created.timestamp(), u.email, u.name, u.login, u.avatar_url, u.federated_id, u.admin, u.verified, u.provider])?;

        Ok(result)
    }

    fn upsert_download(tx: &Transaction, d: &Download) -> Result<usize, Error> {
        let result = tx
            .prepare_cached(
                "INSERT INTO file (id, title) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET title=?2",
            )?
            .execute(params![d.id, d.title,])?;

        search::refresh_download(tx, d.id)?;

        Ok(result)
    }

    fn upsert<T>(
        &mut self,
        items: &[T],
        fn_execute: fn(&Transaction, &T) -> Result<usize, Error>,
    ) -> Result<usize, Error> {
        Sqlite::execute_with_retry(|| {
            let mut result: usize = 0;
            let tx = self.conn.transaction()?;
            for item in items {
                let res = fn_execute(&tx, item)?;
                result += res;
            }
            tx.commit()?;

            Ok(result)
        })
    }
}

/// Applies the migrations the database does not have yet, each in its own
/// transaction together with the version bump. The write lock is taken before
/// the version is read, so replicas starting at once apply each migration once.
fn apply_migrations(conn: &mut Connection, migrations: &[&str]) -> Result<(), Error> {
    let version_at_open: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for (version, sql) in (1_i64..).zip(migrations) {
        if version <= version_at_open {
            continue;
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let applied: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if applied < version {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn user_version(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT COUNT(1) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    }

    #[test]
    fn open_brings_new_database_to_latest_version() {
        // arrange

        // act
        let storage = Sqlite::open(":memory:", Mode::ReadWrite).unwrap();

        // assert
        let expected = i64::try_from(MIGRATIONS.len()).unwrap();
        assert_eq!(expected, user_version(&storage.conn));
        assert!(table_exists(&storage.conn, "user"));
        assert!(table_exists(&storage.conn, "oauth_provider_scopes"));
    }

    #[test]
    fn oauth_providers_return_configuration_and_scopes_in_requested_order() -> anyhow::Result<()> {
        // Arrange
        let store = Sqlite::open(":memory:", Mode::ReadWrite)?;
        store.conn.execute_batch(
            "INSERT INTO oauth_provider VALUES
                 ('first', 'id-1', 'secret-1', 'https://example.test/first'),
                 ('second', 'id-2', 'secret-2', 'https://example.test/second'),
                 ('third', 'id-3', 'secret-3', 'https://example.test/third');
             INSERT INTO oauth_provider_scopes VALUES
                 ('first', 'read'), ('third', 'email'), ('third', 'profile');",
        )?;

        // Act
        let providers = store.oauth_providers(["third", "first", "second"])?;
        let missing = store.oauth_providers(["first", "absent", "third"]);

        // Assert
        assert_eq!(
            providers.each_ref().map(|provider| provider.name.as_str()),
            ["third", "first", "second"]
        );
        assert_eq!(providers[0].client_id, "id-3");
        assert_eq!(providers[0].secret, "secret-3");
        assert_eq!(providers[0].redirect_url, "https://example.test/third");
        assert_eq!(providers[0].scopes, ["email", "profile"]);
        assert_eq!(providers[1].scopes, ["read"]);
        assert_eq!(providers[2].scopes, Vec::<String>::new());
        assert!(
            missing.is_err_and(|error| error.to_string() == "Failed to create absent authorizer")
        );
        assert!(store.conn.is_autocommit());
        Ok(())
    }

    #[test]
    fn already_migrated_database_opens_during_another_connection_write() -> anyhow::Result<()> {
        // Arrange
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("site.db");
        let mut writer = Sqlite::open(&path, Mode::ReadWrite)?;
        let transaction = writer
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Act
        let second = Sqlite::open(&path, Mode::ReadWrite)?;

        // Assert
        assert_eq!(i64::try_from(MIGRATIONS.len())?, user_version(&second.conn));
        transaction.rollback()?;
        Ok(())
    }

    #[test]
    fn create_post_retries_while_another_connection_writes() -> anyhow::Result<()> {
        // Arrange
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("site.db");
        let mut store = Sqlite::open(&path, Mode::ReadWrite)?;
        store.conn.busy_timeout(Duration::ZERO)?;
        let mut writer = Sqlite::open(&path, Mode::ReadWrite)?;
        let transaction = writer
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Act
        let created = std::thread::scope(|scope| {
            let created = scope.spawn(|| {
                store.create_post(|id| Post {
                    id,
                    ..Post::default()
                })
            });
            std::thread::sleep(Duration::from_millis(100));
            transaction.rollback()?;
            created
                .join()
                .map_err(|_| anyhow::anyhow!("post writer panicked"))
        })?;

        // Assert
        assert_eq!(created?, 1);
        Ok(())
    }

    #[test]
    fn migrations_applied_twice_change_nothing() {
        // arrange
        let mut conn = Connection::open_in_memory().unwrap();
        apply_migrations(&mut conn, &["CREATE TABLE a (x)"]).unwrap();

        // act
        let result = apply_migrations(&mut conn, &["CREATE TABLE a (x)"]);

        // assert
        assert!(result.is_ok());
        assert_eq!(1, user_version(&conn));
    }

    #[test]
    fn failed_migration_is_rolled_back_and_not_counted() {
        // arrange
        let mut conn = Connection::open_in_memory().unwrap();
        let migrations = ["CREATE TABLE a (x)", "CREATE TABLE b (x); NOT SQL"];

        // act
        let result = apply_migrations(&mut conn, &migrations);

        // assert
        assert!(result.is_err());
        assert_eq!(1, user_version(&conn));
        assert!(table_exists(&conn, "a"));
        assert!(!table_exists(&conn, "b"));
    }

    #[test]
    fn baseline_keeps_data_of_database_created_before_versioning() {
        // arrange
        let path = crate::lock_test::temp_db("baseline");
        let legacy = Connection::open(&path).unwrap();
        legacy.execute_batch(BASELINE).unwrap();
        legacy
            .execute("INSERT INTO file (id, title) VALUES (1, 'Kept')", [])
            .unwrap();
        drop(legacy);

        // act
        let storage = Sqlite::open(&path, Mode::ReadWrite).unwrap();

        // assert
        let download = storage.get_download(1).unwrap();
        let version = user_version(&storage.conn);
        drop(storage);
        std::fs::remove_file(&path).unwrap();
        assert_eq!("Kept", download.title);
        assert_eq!(i64::try_from(MIGRATIONS.len()).unwrap(), version);
    }
}
