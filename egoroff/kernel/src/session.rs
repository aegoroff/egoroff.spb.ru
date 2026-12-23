use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use async_trait::async_trait;
use chrono::Utc;
use rusqlite::{Connection, params};

use tower_sessions::session_store::{Error, Result};
use tower_sessions::{
    SessionStore,
    session::{Id, Record},
};

#[derive(Debug, Clone)]
pub struct SqliteSessionStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteSessionStore {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let conn = Self::create_connection(path)?;
        conn.execute(
            r"
                    CREATE TABLE IF NOT EXISTS session (
                        id TEXT PRIMARY KEY NOT NULL,
                        expires INTEGER NULL,
                        session BLOB NOT NULL
                    )
                 ",
            [],
        )?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn cleanup(&self) -> anyhow::Result<()> {
        let conn = self.connection();
        let mut stmt = conn.prepare(r"DELETE FROM session WHERE expires < ?1")?;

        stmt.execute(params![Utc::now().timestamp()])?;

        Ok(())
    }

    /// A poisoned lock still guards a usable connection: every statement is atomic.
    fn connection(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn create_connection(path: &Path) -> anyhow::Result<Connection> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "synchronous", "OFF")?;
        conn.pragma_update(None, "journal_mode", "MEMORY")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        Ok(conn)
    }

    fn load_impl(&self, session_id: &Id) -> anyhow::Result<Option<Record>> {
        let id = session_id.to_string();
        let conn = self.connection();

        let mut stmt = conn.prepare_cached(
            r"
            SELECT session, expires, id FROM session
              WHERE id = ?1 AND (expires IS NULL OR expires > ?2)
            ",
        )?;

        let now = Utc::now().timestamp();
        let parameters = params![id, now];
        let record = stmt.query_row(parameters, |row| {
            let data: Vec<u8> = row.get(0)?;
            let data = rmp_serde::from_slice(&data).ok();
            Ok(data)
        });

        match record {
            Ok(r) => Ok(r),
            Err(e) => match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e.into()),
            },
        }
    }

    fn delete_impl(&self, session_id: &Id) -> anyhow::Result<()> {
        let id = session_id.to_string();
        let conn = self.connection();
        let mut stmt = conn.prepare_cached("DELETE FROM session WHERE id = ?")?;

        stmt.execute(params![id])?;

        Ok(())
    }

    fn save_impl(&self, session_record: &Record) -> anyhow::Result<()> {
        let id = session_record.id.to_string();
        let data = rmp_serde::to_vec(&session_record).unwrap_or_default();
        let expiry = &session_record.expiry_date.unix_timestamp();

        let conn = self.connection();

        let mut stmt = conn.prepare_cached(
            r"
            INSERT INTO session
              (id, session, expires) VALUES (?1, ?2, ?3)
            ON CONFLICT(id) DO UPDATE SET
              expires = excluded.expires,
              session = excluded.session
            ",
        )?;
        let parameters = params![id, data, expiry];
        stmt.execute(parameters)?;
        Ok(())
    }
}

#[async_trait]
impl SessionStore for SqliteSessionStore {
    async fn load(&self, session_id: &Id) -> Result<Option<Record>> {
        let session_id = *session_id;
        self.call(move |store| store.load_impl(&session_id)).await
    }

    async fn save(&self, session_record: &Record) -> Result<()> {
        let session_record = session_record.clone();
        self.call(move |store| store.save_impl(&session_record))
            .await
    }

    async fn delete(&self, session_id: &Id) -> Result<()> {
        let session_id = *session_id;
        self.call(move |store| store.delete_impl(&session_id)).await
    }
}

impl SqliteSessionStore {
    /// SQLite calls block, so they run on the blocking thread pool.
    async fn call<T, F>(&self, action: F) -> Result<T>
    where
        F: FnOnce(&Self) -> anyhow::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || action(&store))
            .await
            .map_err(|e| Error::Backend(e.to_string()))?
            .map_err(|e| Error::Backend(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock_test;
    use rstest::{fixture, rstest};
    use tower_sessions::cookie::time::{Duration, OffsetDateTime};

    #[fixture]
    fn store() -> anyhow::Result<SqliteSessionStore> {
        SqliteSessionStore::open(Path::new(":memory:"))
    }

    fn record(expires_in: Duration) -> anyhow::Result<Record> {
        Ok(Record {
            id: Id::default(),
            data: [(String::from("user"), serde_json::json!("egr"))]
                .into_iter()
                .collect(),
            expiry_date: OffsetDateTime::now_utc().replace_nanosecond(0)? + expires_in,
        })
    }

    #[rstest]
    #[case(Duration::hours(1), true)]
    #[case(Duration::hours(-1), false)]
    #[tokio::test]
    async fn load_returns_only_unexpired_saved_record(
        store: anyhow::Result<SqliteSessionStore>,
        #[case] expires_in: Duration,
        #[case] expected_found: bool,
    ) -> anyhow::Result<()> {
        // arrange
        let store = store?;
        let saved = record(expires_in)?;
        store.save(&saved).await?;

        // act
        let loaded = store.load(&saved.id).await?;

        // assert
        assert_eq!(expected_found.then_some(saved), loaded);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn save_waiting_for_database_lock_does_not_block_runtime() -> anyhow::Result<()> {
        // arrange
        let path = lock_test::temp_db("session-lock");
        let store = SqliteSessionStore::open(&path)?;
        let saved = record(Duration::hours(1))?;

        // act
        let (stall, result) =
            lock_test::stall_while_locked(&path, async move { store.save(&saved).await }).await;

        // assert
        std::fs::remove_file(&path)?;
        assert!(result.is_ok());
        assert!(
            stall < lock_test::LOCK_TIME / 2,
            "runtime was blocked for {stall:?}"
        );
        Ok(())
    }

    #[rstest]
    #[tokio::test]
    async fn delete_removes_saved_record(
        store: anyhow::Result<SqliteSessionStore>,
    ) -> anyhow::Result<()> {
        // arrange
        let store = store?;
        let saved = record(Duration::hours(1))?;
        store.save(&saved).await?;

        // act
        store.delete(&saved.id).await?;

        // assert
        assert!(store.load(&saved.id).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn saved_session_survives_reopening_the_database() -> anyhow::Result<()> {
        // arrange
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sessions.db");
        let saved = record(Duration::hours(1))?;
        let store = SqliteSessionStore::open(&path)?;
        store.save(&saved).await?;
        drop(store);

        // act
        let reopened = SqliteSessionStore::open(&path)?;
        let loaded = reopened.load(&saved.id).await?;

        // assert
        assert_eq!(Some(saved), loaded);
        Ok(())
    }
}
