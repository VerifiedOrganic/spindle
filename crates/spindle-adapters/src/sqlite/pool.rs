//! SQLite connection pool: one writer, N readers, WAL.
//!
//! Writes serialize through `self.writer` (a single dedicated DB thread under
//! `tokio_rusqlite::Connection`), eliminating the `SQLITE_BUSY` error class
//! entirely. Reads dispatch round-robin across `self.readers`, which are
//! independent `tokio_rusqlite::Connection`s set to `query_only = 1` for
//! defense in depth. Concurrent reads are safe under WAL.
//!
//! Pragmas (WAL, NORMAL sync, foreign keys, 64 MB cache, 256 MB mmap) are
//! applied to every connection at open time. The `sqlite-vec` extension is
//! registered once per process via `sqlite3_auto_extension`, so every newly
//! opened connection gets `vec0` automatically.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use rusqlite::Connection;
use tokio_rusqlite::Connection as AsyncConnection;

use super::error::SqlResultExt;
use super::migration_repair::migrate_preserving_fact_links;
mod application;

tokio::task_local! {
    static SNAPSHOT_READER: (usize, AsyncConnection);
}

/// Number of dedicated reader connections. SQLite serializes writes regardless,
/// so this bounds *reader* concurrency only. Four matches a typical desktop CLI
/// workload; Phase 7 may tune this against observed read profile.
const READER_COUNT: usize = 4;

/// Embedded SQLite pool: one writer, `READER_COUNT` readers, all WAL.
///
/// Cloning is cheap (Arc bump) and a clone shares the underlying connections.
#[derive(Clone)]
pub struct SqlitePool {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SqlitePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePool").finish_non_exhaustive()
    }
}

struct Inner {
    db_path: std::path::PathBuf,
    writer: AsyncConnection,
    application_gate: Arc<tokio::sync::Mutex<()>>,
    readers: Vec<AsyncConnection>,
    next_reader: AtomicUsize,
}

impl SqlitePool {
    /// Open the database file at `path`, apply pragmas, run any pending
    /// `refinery` migrations on the writer, then open the reader connections.
    ///
    /// If `path` does not exist, SQLite creates it.
    pub async fn open(path: &Path) -> Result<Self> {
        register_sqlite_vec_once();

        let migration_lock = acquire_migration_lock(path).await?;

        let writer = open_connection(path, /* reader = */ false)
            .await
            .context("opening writer connection")?;

        // Once queued, the writer owns the file lock through migration and
        // reconciliation, even if the caller drops this open future.
        writer
            .call(move |conn| {
                let _migration_lock = migration_lock;
                migrate_preserving_fact_links(conn)
                    .map_err(|error| tokio_rusqlite::Error::Other(error.into()))
            })
            .await
            .context("running refinery migrations")?;

        let mut readers = Vec::with_capacity(READER_COUNT);
        for _ in 0..READER_COUNT {
            let reader = open_connection(path, /* reader = */ true)
                .await
                .context("opening reader connection")?;
            readers.push(reader);
        }

        let db_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

        Ok(Self {
            inner: Arc::new(Inner {
                db_path,
                writer,
                application_gate: Arc::new(tokio::sync::Mutex::new(())),
                readers,
                next_reader: AtomicUsize::new(0),
            }),
        })
    }

    /// Database file path this pool was opened against.
    pub fn db_path(&self) -> &Path {
        &self.inner.db_path
    }

    /// Run a closure with exclusive write access to the database. Closures
    /// execute on the writer connection's dedicated thread; the caller's
    /// future awaits completion.
    #[tracing::instrument(level = "trace", skip_all)]
    pub async fn write<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<R> + Send + 'static,
        R: Send + 'static,
    {
        anyhow::ensure!(
            !self.in_read_snapshot(),
            "writes are unavailable inside a pinned read snapshot"
        );
        let application = self.in_application_transaction();
        let _gate = if application {
            None
        } else {
            Some(self.inner.application_gate.lock().await)
        };
        self.inner
            .writer
            .call(move |conn| {
                if application {
                    application::require_open(conn)?;
                }
                f(conn).map_err(tokio_rusqlite::Error::from)
            })
            .await
            .with_sql_context("writer call")
    }

    pub(crate) fn in_read_snapshot(&self) -> bool {
        SNAPSHOT_READER
            .try_with(|(id, _)| *id == Arc::as_ptr(&self.inner) as usize)
            .unwrap_or(false)
    }

    /// Pin a group of async reads to one WAL snapshot. The connection is
    /// dedicated to this request and drops on cancellation.
    pub(crate) async fn read_snapshot<T>(
        &self,
        action: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let reader = open_connection(self.db_path(), true).await?;
        reader
            .call(|conn| {
                conn.execute_batch("BEGIN DEFERRED")?;
                Ok(())
            })
            .await?;
        SNAPSHOT_READER
            .scope((Arc::as_ptr(&self.inner) as usize, reader), action)
            .await
    }

    /// Run a closure with read-only access. Round-robin over the reader pool;
    /// `query_only = 1` is set on every reader connection so writes attempted
    /// here will error rather than silently mutate. The internal application
    /// unit of work pins readbacks to its writer for read-your-writes semantics.
    #[tracing::instrument(level = "trace", skip_all)]
    pub async fn read<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<R> + Send + 'static,
        R: Send + 'static,
    {
        if self.in_application_transaction() {
            return self
                .inner
                .writer
                .call(move |conn| {
                    application::require_open(conn)?;
                    f(conn).map_err(tokio_rusqlite::Error::from)
                })
                .await
                .with_sql_context("transaction readback");
        }
        let snapshot_reader = SNAPSHOT_READER
            .try_with(|(id, reader)| {
                (*id == Arc::as_ptr(&self.inner) as usize).then(|| reader.clone())
            })
            .ok()
            .flatten();
        if let Some(reader) = snapshot_reader {
            return reader
                .call(move |conn| f(conn).map_err(tokio_rusqlite::Error::from))
                .await
                .with_sql_context("read snapshot");
        }
        let idx = self.inner.next_reader.fetch_add(1, Ordering::Relaxed) % self.inner.readers.len();
        self.inner.readers[idx]
            .call(move |conn| f(conn).map_err(tokio_rusqlite::Error::from))
            .await
            .with_sql_context("reader call")
    }
}

struct MigrationLockGuard {
    file: std::fs::File,
}

impl Drop for MigrationLockGuard {
    fn drop(&mut self) {
        // The lock file stays on disk intentionally: deleting it after unlock
        // would let a concurrent opener create a new inode and bypass a waiter
        // that still holds the old one. It is runtime-only and covered by the
        // workspace .gitignore written by init/startup.
        let _ = self.file.unlock();
    }
}

pub(crate) fn migration_lock_path(db_path: &Path) -> std::path::PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(".migration.lock");
    std::path::PathBuf::from(os)
}

async fn acquire_migration_lock(db_path: &Path) -> Result<Option<MigrationLockGuard>> {
    if db_path.as_os_str().is_empty() || db_path == Path::new(":memory:") {
        return Ok(None);
    }
    let lock_path = migration_lock_path(db_path);
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("creating parent directory for {}", lock_path.display())
            })?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("opening migration lock file {}", lock_path.display()))?;
        file.lock()
            .with_context(|| format!("acquiring migration lock {}", lock_path.display()))?;
        Ok(Some(MigrationLockGuard { file }))
    })
    .await
    .context("joining migration lock task")?
}

async fn open_connection(path: &Path, reader: bool) -> Result<AsyncConnection> {
    let conn = AsyncConnection::open(path).await?;
    conn.call(move |c| apply_pragmas(c, reader).map_err(tokio_rusqlite::Error::from))
        .await?;
    Ok(conn)
}

fn apply_pragmas(conn: &mut Connection, reader: bool) -> rusqlite::Result<()> {
    // Set busy_timeout first so concurrent connections opening WAL mode wait
    // instead of failing immediately with SQLITE_BUSY.
    conn.execute_batch(
        "PRAGMA busy_timeout       = 5000;\n\
         PRAGMA journal_mode       = WAL;\n\
         PRAGMA synchronous        = NORMAL;\n\
         PRAGMA cache_size         = -65536;\n\
         PRAGMA mmap_size          = 268435456;\n\
         PRAGMA temp_store         = MEMORY;\n\
         PRAGMA foreign_keys       = ON;\n\
         PRAGMA wal_autocheckpoint = 1000;",
    )?;
    if reader {
        conn.execute_batch("PRAGMA query_only = 1;")?;
    }
    Ok(())
}

/// Older schema fixtures need vec0 before opening a raw connection. Opening
/// the pool here would also migrate the fixture past the version under test.
#[cfg(test)]
pub(super) fn open_legacy_database(path: &Path) -> rusqlite::Result<Connection> {
    register_sqlite_vec_once();
    Connection::open(path)
}

/// Register `sqlite-vec` as a SQLite auto-extension exactly once per process.
///
/// `sqlite3_auto_extension` installs an entry-point hook that runs on every
/// subsequent connection open, registering the `vec0` virtual-table module
/// and the `vec_*` functions. Connections opened *before* this call do not
/// get the extension, so this must run before any pool connection opens —
/// which is why `SqlitePool::open` calls it first thing.
fn register_sqlite_vec_once() {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| unsafe {
        type SqliteExtensionInit = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;
        let init = sqlite_vec::sqlite3_vec_init as *const ();
        let init = std::mem::transmute::<*const (), SqliteExtensionInit>(init);
        rusqlite::ffi::sqlite3_auto_extension(Some(init));
    });
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn intensity_keeps_existing_v78_databases_upgradeable() {
        register_sqlite_vec_once();
        let mut db = Connection::open_in_memory().unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(78))
            .run(&mut db)
            .unwrap();
        let triggers = |db: &Connection| -> Vec<String> {
            db.prepare(
                "SELECT name FROM sqlite_schema WHERE type='trigger'
                   AND (name LIKE 'scene_prose_revision_%' OR name='scene_intensity_source_on_rewrite')
                   ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        // Checkouts from the feature branch may have already applied this
        // exact migration. Replacing it in place breaks refinery validation.
        assert_eq!(triggers(&db), ["scene_intensity_source_on_rewrite"]);
        crate::sqlite::migrations::runner().run(&mut db).unwrap();
        assert_eq!(
            triggers(&db),
            [
                "scene_prose_revision_on_insert",
                "scene_prose_revision_on_rewrite"
            ]
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM pragma_table_info('scene') WHERE name='prose_revision'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert!(
            crate::sqlite::migrations::runner()
                .run(&mut db)
                .unwrap()
                .applied_migrations()
                .is_empty()
        );
    }

    /// Phase 2 exit criterion: a minimal test opens the pool, runs the
    /// migration, and round-trips a row.
    #[tokio::test]
    async fn pool_opens_runs_migrations_and_round_trips() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("spindle.db");
        let pool = SqlitePool::open(&path).await.expect("open pool");

        // Round-trip a project row through writer.
        pool.write(|conn| {
            conn.execute(
                "INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    "project:01HJX0",
                    "smoke",
                    "novel",
                    "fantasy",
                    "{}",
                    1_000_000_i64,
                    1_000_000_i64,
                ],
            )?;
            Ok(())
        })
        .await
        .expect("insert");

        let name: String = pool
            .read(|conn| {
                conn.query_row(
                    "SELECT name FROM project WHERE id = ?1",
                    rusqlite::params!["project:01HJX0"],
                    |row| row.get(0),
                )
            })
            .await
            .expect("read");
        assert_eq!(name, "smoke");

        // Verify sqlite-vec is loaded by calling one of its functions.
        let version: String = pool
            .read(|conn| conn.query_row("SELECT vec_version()", [], |r| r.get(0)))
            .await
            .expect("vec_version");
        assert!(!version.is_empty(), "vec_version returned empty");

        // Verify reader pragmas (query_only=1): writes from a reader should fail.
        let write_via_reader = pool
            .read(|conn| {
                conn.execute(
                    "INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at) \
                     VALUES ('project:NOPE', 'x', 'novel', 'fantasy', '{}', 1, 1)",
                    [],
                )
            })
            .await;
        assert!(
            write_via_reader.is_err(),
            "writes through reader must fail (query_only=1)"
        );

        // Verify FK cascade by deleting the project and asserting bible_branch goes too.
        pool.write(|conn| {
            conn.execute(
                "INSERT INTO bible_branch (id, project_id, name, status, created_at) \
                 VALUES ('bible_branch:01HJX0', 'project:01HJX0', 'main', 'active', 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("insert branch");

        pool.write(|conn| {
            conn.execute("DELETE FROM project WHERE id = 'project:01HJX0'", [])?;
            Ok(())
        })
        .await
        .expect("delete project");

        let branches: i64 = pool
            .read(|conn| conn.query_row("SELECT COUNT(*) FROM bible_branch", [], |r| r.get(0)))
            .await
            .expect("count branches");
        assert_eq!(branches, 0, "cascade should have removed the branch");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_fresh_starts_serialize_migrations_without_race() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("race.db");
        let barrier = Arc::new(tokio::sync::Barrier::new(4));

        let mut handles = Vec::new();
        for _ in 0..4 {
            let db_path = path.clone();
            let b = barrier.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                SqlitePool::open(&db_path).await
            }));
        }

        let mut pools = Vec::with_capacity(4);
        for handle in handles {
            let pool = handle.await.expect("join opener task").expect(
                "concurrent SqlitePool::open must not fail with table project already exists",
            );
            pools.push(pool);
        }

        // All 4 pools can read the migrated schema.
        for pool in &pools {
            let count: i64 = pool
                .read(|conn| conn.query_row("SELECT COUNT(*) FROM project", [], |r| r.get(0)))
                .await
                .expect("query project table");
            assert_eq!(count, 0);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migration_lock_blocks_until_external_holder_releases() {
        let tmp = TempDir::new().expect("tempdir");
        let db_path = tmp.path().join("locked.db");
        let lock_path = migration_lock_path(&db_path);

        let external_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .expect("open lock file");
        external_file.lock().expect("acquire external lock");

        let db_path_clone = db_path.clone();
        let mut open_task = tokio::spawn(async move { SqlitePool::open(&db_path_clone).await });

        // While the external lock is held, SqlitePool::open must block.
        let blocked =
            tokio::time::timeout(std::time::Duration::from_millis(150), &mut open_task).await;
        assert!(
            blocked.is_err(),
            "SqlitePool::open must wait while migration lock is held"
        );

        external_file.unlock().expect("release external lock");
        drop(external_file);

        let pool = tokio::time::timeout(std::time::Duration::from_secs(30), open_task)
            .await
            .expect("SqlitePool::open should finish once lock is released")
            .expect("join open task")
            .expect("open pool");
        let count: i64 = pool
            .read(|conn| conn.query_row("SELECT COUNT(*) FROM project", [], |r| r.get(0)))
            .await
            .expect("query project");
        assert_eq!(count, 0);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MigrationPauseAt {
        Staged,
        Rebuilt,
    }

    struct MigrationPause {
        path: std::path::PathBuf,
        at: MigrationPauseAt,
        reached: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    static MIGRATION_PAUSES: std::sync::Mutex<Vec<MigrationPause>> =
        std::sync::Mutex::new(Vec::new());

    pub(in crate::sqlite) fn pause_after_staging_fact_links(conn: &Connection) {
        pause_migration(conn, MigrationPauseAt::Staged);
    }

    pub(in crate::sqlite) fn pause_after_v38_rebuild(conn: &Connection) {
        pause_migration(conn, MigrationPauseAt::Rebuilt);
    }

    fn pause_migration(conn: &Connection, at: MigrationPauseAt) {
        let pause = {
            let mut pauses = MIGRATION_PAUSES.lock().unwrap();
            let position = pauses.iter().position(|pause| {
                pause.at == at && conn.path().map(Path::new) == Some(pause.path.as_path())
            });
            position.map(|position| pauses.swap_remove(position))
        };
        if let Some(pause) = pause {
            let _ = pause.reached.send(());
            let _ = pause.release.recv();
        }
    }

    fn hold_migration_at(
        path: &Path,
        at: MigrationPauseAt,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        MIGRATION_PAUSES.lock().unwrap().push(MigrationPause {
            path: path.to_path_buf(),
            at,
            reached: reached_tx,
            release: release_rx,
        });
        (reached_rx, release_tx)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn canceled_opener_keeps_migration_lock_until_writer_finishes() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().canonicalize().unwrap().join("canceled.db");
        register_sqlite_vec_once();
        {
            let mut legacy = Connection::open(&path).unwrap();
            crate::sqlite::migrations::runner()
                .set_target(refinery::Target::Version(37))
                .run(&mut legacy)
                .unwrap();
        }
        let (reached_rx, release_tx) = hold_migration_at(&path, MigrationPauseAt::Staged);

        let first = tokio::spawn({
            let path = path.clone();
            async move { SqlitePool::open(&path).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), reached_rx)
            .await
            .expect("writer staged the V37 links")
            .unwrap();
        {
            let observer = Connection::open(&path).unwrap();
            let (version, pending): (u32, u32) = observer
                .query_row(
                    "SELECT source_version, pending_pairs FROM spindle_v38_fact_link_status",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!((version, pending), (37, 0));
        }
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());

        let probe = std::fs::File::options()
            .read(true)
            .write(true)
            .open(migration_lock_path(&path))
            .unwrap();
        assert!(
            matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "canceling the opener released the lock while its writer was still migrating"
        );

        let (starting_tx, starting_rx) = tokio::sync::oneshot::channel();
        let mut second = tokio::spawn(async move {
            starting_tx.send(()).unwrap();
            SqlitePool::open(&path).await
        });
        starting_rx.await.unwrap();
        let waiting =
            tokio::time::timeout(std::time::Duration::from_millis(150), &mut second).await;
        assert!(waiting.is_err(), "second opener must wait for the writer");
        release_tx.send(()).unwrap();
        let pool = tokio::time::timeout(std::time::Duration::from_secs(10), second)
            .await
            .expect("second opener completes after migration")
            .unwrap()
            .unwrap();
        let count: u32 = pool
            .read(|conn| conn.query_row("SELECT count(*) FROM project", [], |r| r.get(0)))
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    async fn legacy_writer_fixture(
        name: &str,
    ) -> (
        TempDir,
        std::path::PathBuf,
        Connection,
        tokio::task::JoinHandle<Result<SqlitePool>>,
        std::sync::mpsc::Sender<()>,
    ) {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().canonicalize().unwrap().join(name);
        register_sqlite_vec_once();
        let mut legacy = Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(37))
            .run(&mut legacy)
            .unwrap();
        legacy.execute_batch(r#"
    PRAGMA foreign_keys=ON;
    INSERT INTO project (id,name,project_type,genre,reader_contract,created_at,updated_at)
    VALUES ('project:t','T','novel','fantasy','{"promise":"p","style_notes":[],"boundaries":[]}',1,1);
    INSERT INTO bible_branch (id,project_id,name,status,created_at)
    VALUES ('bible_branch:t','project:t','main','active',1);
    UPDATE project SET active_branch_id='bible_branch:t' WHERE id='project:t';
    INSERT INTO book (id,project_id,book_number,created_at) VALUES ('book:t','project:t',1,1);
    INSERT INTO chapter (id,project_id,book_id,book_number,chapter_number,created_at)
    VALUES ('chapter:t','project:t','book:t',1,1,1);
    INSERT INTO scene (id,project_id,branch_id,book_id,chapter_id,book_number,chapter_number,scene_order,full_text,summary,content_rating,created_at,updated_at)
    VALUES ('scene:t','project:t','bible_branch:t','book:t','chapter:t',1,1,1,'prose','sum','General',1,1);
    INSERT INTO canonical_fact (id,project_id,branch_id,scene_id,book_number,chapter_number,subject_table,predicate,value_kind,value_text,aliases,scope,superseded_by,created_at,updated_at)
    VALUES ('canonical_fact:new','project:t','bible_branch:t','scene:t',1,1,'project','motto','string','After','[]','invariant',NULL,2,2),
    ('canonical_fact:old','project:t','bible_branch:t','scene:t',1,1,'project','motto','string','Before','[]','invariant','canonical_fact:new',1,2);
    "#).unwrap();

        let (reached_rx, release_tx) = hold_migration_at(&path, MigrationPauseAt::Staged);
        let opener = tokio::spawn({
            let path = path.clone();
            async move { SqlitePool::open(&path).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), reached_rx)
            .await
            .expect("writer staged the V37 links")
            .unwrap();
        let snapshot: (u32, u32) = legacy
            .query_row(
                "SELECT source_version, pending_pairs FROM spindle_v38_fact_link_status",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(snapshot, (37, 1));
        (tmp, path, legacy, opener, release_tx)
    }

    fn successor(conn: &Connection, id: &str) -> Option<String> {
        conn.query_row(
            "SELECT superseded_by FROM canonical_fact WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn commit_fact_supersession(legacy: &Connection) {
        legacy.execute_batch(
            "BEGIN IMMEDIATE;
             INSERT INTO canonical_fact (id, project_id, branch_id, scene_id, book_number, chapter_number,
                                         subject_table, predicate, value_kind, value_text, aliases, scope,
                                         superseded_by, created_at, updated_at)
             SELECT 'canonical_fact:newest', project_id, branch_id, scene_id, book_number, chapter_number,
                    subject_table, predicate, value_kind, 'Latest', aliases, scope, NULL, 3, 3
             FROM canonical_fact WHERE id = 'canonical_fact:new';
             UPDATE canonical_fact SET superseded_by = 'canonical_fact:newest' WHERE id = 'canonical_fact:new';
             COMMIT;",
        ).unwrap();
        assert_eq!(
            successor(legacy, "canonical_fact:new").as_deref(),
            Some("canonical_fact:newest"),
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v38_preserves_supersession_committed_after_initial_capture() {
        let (_tmp, path, mut legacy, opener, release) =
            legacy_writer_fixture("concurrent-writer.db").await;
        let (rebuilt, reconcile) = hold_migration_at(&path, MigrationPauseAt::Rebuilt);
        // This is a committed supersession by a workspace connection opened at V37,
        // after the capture transaction and before the V38 rebuild transaction.
        commit_fact_supersession(&legacy);
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(30), rebuilt)
            .await
            .expect("writer applied the V38 rebuild")
            .unwrap();
        legacy.busy_timeout(std::time::Duration::ZERO).unwrap();
        let error = legacy
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .expect_err("an existing writer must wait through reconciliation");
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        reconcile.send(()).unwrap();
        let pool = opener.await.unwrap().unwrap();
        legacy
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .expect("the existing writer can run after the repair commits")
            .rollback()
            .unwrap();
        drop(pool);
        let reopened = Connection::open(&path).unwrap();
        assert_eq!(
            successor(&reopened, "canonical_fact:old").as_deref(),
            Some("canonical_fact:new"),
        );
        let (version, pending): (u32, Option<u32>) = reopened
            .query_row(
                "SELECT source_version, pending_pairs FROM spindle_v38_fact_link_status",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((version, pending), (37, None));
        assert_eq!(
            successor(&reopened, "canonical_fact:new").as_deref(),
            Some("canonical_fact:newest"),
            "V38 silently erased a supersession committed after the snapshot",
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupted_v38_repair_rolls_back_and_retry_captures_new_writes() {
        let (_tmp, path, legacy, opener, release) =
            legacy_writer_fixture("interrupted-replay.db").await;
        legacy
            .execute_batch(
                "CREATE TRIGGER reject_repair_commit
             BEFORE UPDATE OF pending_pairs ON spindle_v38_fact_link_status
             WHEN NEW.pending_pairs IS NULL BEGIN
                 SELECT RAISE(ABORT, 'injected interruption at reconciliation');
             END;",
            )
            .unwrap();
        release.send(()).unwrap();
        let err = opener.await.unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("injected interruption at reconciliation"));

        let version: u32 = legacy
            .query_row(
                "SELECT max(version) FROM refinery_schema_history",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(version, 37);
        assert_eq!(
            successor(&legacy, "canonical_fact:old").as_deref(),
            Some("canonical_fact:new")
        );
        let pair: (String, String) = legacy
            .query_row(
                "SELECT old_id, new_id FROM spindle_v38_fact_link_journal",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            pair,
            ("canonical_fact:old".into(), "canonical_fact:new".into())
        );
        legacy
            .execute_batch("DROP TRIGGER reject_repair_commit;")
            .unwrap();
        drop(legacy);
        let restarted_writer = Connection::open(&path).unwrap();
        restarted_writer
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        commit_fact_supersession(&restarted_writer);
        restarted_writer.execute(
            "UPDATE canonical_fact SET superseded_by = 'canonical_fact:newest' WHERE id = 'canonical_fact:old'",
            [],
        ).unwrap();

        for _ in 0..2 {
            let pool = SqlitePool::open(&path).await.unwrap();
            assert_eq!(
                pool.read(|conn| Ok(successor(conn, "canonical_fact:old")))
                    .await
                    .unwrap()
                    .as_deref(),
                Some("canonical_fact:newest")
            );
            assert_eq!(
                pool.read(|conn| Ok(successor(conn, "canonical_fact:new")))
                    .await
                    .unwrap()
                    .as_deref(),
                Some("canonical_fact:newest")
            );
            let state: (Option<u32>, bool) = pool
                .read(|conn| {
                    conn.query_row(
                        "SELECT pending_pairs, EXISTS (
                        SELECT 1 FROM sqlite_schema WHERE name = 'spindle_v38_fact_link_journal'
                    ) FROM spindle_v38_fact_link_status",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                })
                .await
                .unwrap();
            assert_eq!(state, (None, false));
        }
    }
}
