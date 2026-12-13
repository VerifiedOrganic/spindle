use super::*;

#[tokio::test]
async fn pre_v0024_database_upgrades_additively() {
    // A DB migrated only through V0023 (no canon_delta table) must upgrade
    // to V0024 cleanly with its existing rows intact — the migration is a
    // pure addition (ADR reversal-cost: additions are additive).
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy.db");

    // Open a throwaway pool first so sqlite-vec's `vec0` module is
    // registered process-globally (via sqlite3_auto_extension) before we
    // run the raw-connection migration — V0002 declares a vec0 table.
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();

    // Stage 1: run migrations up to V0023 only, on a raw rusqlite conn.
    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(23))
            .run(&mut conn)
            .unwrap();
        // canon_delta does not exist yet at V0023.
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='canon_delta'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 0, "canon_delta must not exist before V0024");
        // Seed a project row so we can prove it survives the upgrade.
        let now = timestamp_to_micros(chrono::Utc::now());
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, \
                 created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "project:legacy",
                "Legacy",
                "novel",
                "fantasy",
                r#"{"promise":"p","style_notes":[],"boundaries":[]}"#,
                now,
                now
            ],
        )
        .unwrap();
    }

    // Stage 2: open through the pool, which runs the full runner (incl.
    // V0024). Must succeed and the legacy row must still be there.
    let pool = SqlitePool::open(&db_path).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::new(pool, data_dir);

    let again = repo.get_project("project:legacy").await.unwrap();
    assert_eq!(again.name, "Legacy");

    // And canon_delta now exists and is queryable (empty).
    let listed = repo
        .list_canon_deltas("project:legacy", "bible_branch:missing", None, None)
        .await
        .unwrap();
    assert!(listed.is_empty());
}

#[tokio::test]
async fn pre_v0029_database_upgrades_additively() {
    // A DB migrated only through V0028 (no plan_amendment table, no
    // chapter_plan.plan_revision column) must upgrade to V0029 cleanly with
    // its existing rows intact — the migration is a pure addition (ADR
    // reversal-cost: additions are additive).
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy29.db");

    // Warm sqlite-vec's vec0 module process-globally before the raw-conn run.
    let _warm = SqlitePool::open(&tmp.path().join("warm29.db"))
        .await
        .unwrap();

    // Stage 1: run migrations up to V0028 only, on a raw rusqlite conn.
    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(28))
            .run(&mut conn)
            .unwrap();
        // plan_amendment does not exist yet at V0028.
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='plan_amendment'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 0, "plan_amendment must not exist before V0029");
        // Seed a project row so we can prove it survives the upgrade.
        let now = timestamp_to_micros(chrono::Utc::now());
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, \
                 created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "project:legacy29",
                "Legacy29",
                "novel",
                "fantasy",
                r#"{"promise":"p","style_notes":[],"boundaries":[]}"#,
                now,
                now
            ],
        )
        .unwrap();
    }

    // Stage 2: open through the pool, which runs the full runner (incl.
    // V0029). Must succeed and the legacy row must still be there.
    let pool = SqlitePool::open(&db_path).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::new(pool, data_dir);

    let again = repo.get_project("project:legacy29").await.unwrap();
    assert_eq!(again.name, "Legacy29");

    // And plan_amendment now exists and is queryable (empty).
    let listed = repo
        .list_plan_amendments("project:legacy29", "bible_branch:missing", None, None)
        .await
        .unwrap();
    assert!(listed.is_empty());
}

#[tokio::test]
async fn main_v0047_database_applies_canon_migration() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("main47.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm47.db"))
        .await
        .unwrap();
    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(47))
            .run(&mut conn)
            .unwrap();
        let latest: i32 = conn
            .query_row(
                "SELECT MAX(version) FROM refinery_schema_history",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(latest, 47);
    }
    let pool = SqlitePool::open(&db_path).await.unwrap();
    pool.read(|conn| {
        let count: i64 =
            conn.query_row("SELECT COUNT(*) FROM relationship_scene_delta", [], |r| {
                r.get(0)
            })?;
        assert_eq!(count, 0);
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn pre_v0037_database_applies_later_migrations_with_secret_facts() {
    // HEAD already shipped V0036. This batch adds V0037 (aliases), V0038
    // (nullable canonical_fact.scene_id), and V0039 (deep_check_cache).
    // Refinery abort_missing would refuse a V0035 inserted below 36; this
    // test is the live upgrade: a V0036-era DB with a secret-linked
    // knowledge_fact must open, keep the link, and gain the new table.
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy36.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm36.db"))
        .await
        .unwrap();

    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(36))
            .run(&mut conn)
            .unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();

        let cache_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                     WHERE type='table' AND name='deep_check_cache'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cache_exists, 0, "deep_check_cache must not exist at V0036");

        let now = timestamp_to_micros(chrono::Utc::now());
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, \
                 created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "project:legacy36",
                "Legacy36",
                "novel",
                "fantasy",
                r#"{"promise":"p","style_notes":[],"boundaries":[]}"#,
                now,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bible_branch (id, project_id, name, status, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "bible_branch:legacy36",
                "project:legacy36",
                "main",
                "active",
                now
            ],
        )
        .unwrap();
        conn.execute(
            "UPDATE project SET active_branch_id = ?1 WHERE id = ?2",
            rusqlite::params!["bible_branch:legacy36", "project:legacy36"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO book (id, project_id, book_number, created_at) \
                 VALUES (?1, ?2, 1, ?3)",
            rusqlite::params!["book:legacy36", "project:legacy36", now],
        )
        .unwrap();
        conn.execute(
                "INSERT INTO chapter (id, project_id, book_id, book_number, chapter_number, created_at) \
                 VALUES (?1, ?2, ?3, 1, 1, ?4)",
                rusqlite::params!["chapter:legacy36", "project:legacy36", "book:legacy36", now],
            )
            .unwrap();
        conn.execute(
            "INSERT INTO scene (id, project_id, branch_id, book_id, chapter_id, \
                 book_number, chapter_number, scene_order, full_text, summary, \
                 content_rating, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, 1, 'prose', 'sum', 'General', ?6, ?6)",
            rusqlite::params![
                "scene:legacy36",
                "project:legacy36",
                "bible_branch:legacy36",
                "book:legacy36",
                "chapter:legacy36",
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO character (id, project_id, branch_id, name, normalized_name, \
                 summary, role, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            rusqlite::params![
                "character:legacy36",
                "project:legacy36",
                "bible_branch:legacy36",
                "Nate",
                "nate",
                "lead",
                "protagonist",
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO canonical_fact (id, project_id, branch_id, scene_id, \
                 book_number, chapter_number, subject_table, predicate, value_kind, \
                 value_text, aliases, scope, created_at, updated_at, secret) \
                 VALUES (?1, ?2, ?3, ?4, 1, 1, 'character', 'true_name', 'string', \
                         'Nathaniel', '[]', 'invariant', ?5, ?5, 1)",
            rusqlite::params![
                "canonical_fact:legacy36",
                "project:legacy36",
                "bible_branch:legacy36",
                "scene:legacy36",
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO knowledge_fact (id, project_id, branch_id, character_id, \
                 fact, normalized_fact, source_summary, tags, reader_visible, \
                 created_at, updated_at, secret_of_fact_id) \
                 VALUES (?1, ?2, ?3, ?4, 'knows the name', 'knows the name', 'reveal', \
                         '[]', 1, ?5, ?5, ?6)",
            rusqlite::params![
                "knowledge_fact:legacy36",
                "project:legacy36",
                "bible_branch:legacy36",
                "character:legacy36",
                now,
                "canonical_fact:legacy36"
            ],
        )
        .unwrap();
    }

    let pool = SqlitePool::open(&db_path).await.expect(
        "a V0036-era database with secret-linked knowledge_facts must migrate through V0038/V0039",
    );
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::new(pool, data_dir);

    let again = repo.get_project("project:legacy36").await.unwrap();
    assert_eq!(again.name, "Legacy36");

    let knowledge = repo
        .get_knowledge_fact("knowledge_fact:legacy36")
        .await
        .unwrap();
    assert_eq!(
        knowledge.secret_of_fact_id.as_deref(),
        Some("canonical_fact:legacy36"),
        "V0038 rebuild must restore secret_of_fact_id links"
    );

    let scene_id_notnull: i64 = repo
        .pool()
        .read(|conn| {
            conn.query_row(
                "SELECT \"notnull\" FROM pragma_table_info('canonical_fact') \
                     WHERE name = 'scene_id'",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(scene_id_notnull, 0, "V0038 must make scene_id nullable");

    let cache_exists: i64 = repo
        .pool()
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                     WHERE type='table' AND name='deep_check_cache'",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(cache_exists, 1, "V0039 must create deep_check_cache");
}

#[tokio::test]
async fn pre_v0051_database_upgrades_additively() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy50.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm50.db"))
        .await
        .unwrap();

    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(50))
            .run(&mut conn)
            .unwrap();
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='canon_event'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 0, "canon_event must not exist before V0051");

        let now = timestamp_to_micros(chrono::Utc::now());
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, \
                 created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "project:legacy50",
                "Legacy50",
                "novel",
                "fantasy",
                r#"{"promise":"p","style_notes":[],"boundaries":[]}"#,
                now,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bible_branch (id, project_id, name, status, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "bible_branch:legacy50",
                "project:legacy50",
                "main",
                "active",
                now
            ],
        )
        .unwrap();
    }

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::new(pool, data_dir);

    let again = repo.get_project("project:legacy50").await.unwrap();
    assert_eq!(again.name, "Legacy50");

    let events = repo
        .list_canon_events_for_lineage("project:legacy50", "bible_branch:legacy50")
        .await
        .unwrap();
    assert!(events.is_empty());
}

#[tokio::test]
async fn pre_v0059_database_upgrades_additively() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy58.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm58.db"))
        .await
        .unwrap();

    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(58))
            .run(&mut conn)
            .unwrap();
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='voice_anchor'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 0, "voice_anchor must not exist before V0059");

        let now = timestamp_to_micros(chrono::Utc::now());
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, \
                 created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "project:legacy58",
                "Legacy58",
                "novel",
                "fantasy",
                r#"{"promise":"p","style_notes":[],"boundaries":[]}"#,
                now,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bible_branch (id, project_id, name, status, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "bible_branch:legacy58",
                "project:legacy58",
                "main",
                "active",
                now
            ],
        )
        .unwrap();
    }

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::new(pool, data_dir);

    let again = repo.get_project("project:legacy58").await.unwrap();
    assert_eq!(again.name, "Legacy58");

    let anchors = repo
        .list_voice_anchors_by_project_and_branch(
            "project:legacy58",
            "bible_branch:legacy58",
            false,
        )
        .await
        .unwrap();
    assert!(anchors.is_empty());
}

#[tokio::test]
async fn pre_v0060_database_upgrades_additively() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("pre_v0060.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm59.db"))
        .await
        .unwrap();
    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(59))
            .run(&mut conn)
            .unwrap();
        let has_col: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('authoring_run') WHERE name='draft_mode'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_col, 0, "draft_mode must not exist before V0060");

        let now = timestamp_to_micros(chrono::Utc::now());
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, \
                 created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "project:legacy59",
                "Legacy59",
                "novel",
                "scifi",
                r#"{"promise":"p","style_notes":[],"boundaries":[]}"#,
                now,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bible_branch (id, project_id, name, status, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "bible_branch:legacy59",
                "project:legacy59",
                "main",
                "active",
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO authoring_run (
                id, project_id, active_branch_id, book_number, start_chapter, end_chapter,
                checkpoint_interval, last_checkpoint_end_chapter, artifacts_dir,
                editorial_directives, status, created_at, updated_at
            ) VALUES (?1, ?2, ?3, 1, 1, 1, 1, 0, '../artifacts', '[]', 'active', ?4, ?4)",
            rusqlite::params![
                "authoring_run:legacy59",
                "project:legacy59",
                "bible_branch:legacy59",
                now
            ],
        )
        .unwrap();
    }

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::new(pool, data_dir);

    let (run, _, _, _) = repo
        .get_authoring_run("authoring_run:legacy59")
        .await
        .unwrap()
        .expect("legacy authoring run must load after V0060 migration");
    assert_eq!(run.draft_mode, None);
}

#[tokio::test]
async fn v37_upgrade_keeps_canon_supersession() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("legacy.db");
    let old = "canonical_fact:old";
    let new = "canonical_fact:new";
    let select = "SELECT superseded_by FROM canonical_fact WHERE id=?1";
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(37))
            .run(&mut conn)
            .unwrap();
        conn.execute_batch(r#"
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
        assert_eq!(
            conn.query_row(select, [old], |r| r.get::<_, String>(0))
                .unwrap(),
            new
        );
    }
    let upgraded = SqlitePool::open(&path).await.unwrap();
    let link: Option<String> = upgraded
        .read(move |conn| conn.query_row(select, [old], |row| row.get(0)))
        .await
        .unwrap();
    assert_eq!(
        link.as_deref(),
        Some(new),
        "Upgrade reactivated a superseded fact"
    );
}

fn seed_fact_chain(conn: &rusqlite::Connection) {
    conn.execute_batch(
        r#"
        PRAGMA foreign_keys=ON;
        INSERT INTO project (id,name,project_type,genre,reader_contract,created_at,updated_at)
        VALUES ('project:t','T','novel','fantasy','{"promise":"p","style_notes":[],"boundaries":[]}',1,1);
        INSERT INTO bible_branch (id,project_id,name,status,created_at)
        VALUES ('bible_branch:t','project:t','main','active',1);
        UPDATE project SET active_branch_id='bible_branch:t' WHERE id='project:t';
        INSERT INTO book (id,project_id,book_number,created_at) VALUES ('book:t','project:t',1,1);
        INSERT INTO chapter (id,project_id,book_id,book_number,chapter_number,created_at)
        VALUES ('chapter:t','project:t','book:t',1,1,1);
        INSERT INTO scene (id,project_id,branch_id,book_id,chapter_id,book_number,chapter_number,
                           scene_order,full_text,summary,content_rating,created_at,updated_at)
        VALUES ('scene:t','project:t','bible_branch:t','book:t','chapter:t',1,1,1,'prose','sum','General',1,1);
        INSERT INTO canonical_fact (id,project_id,branch_id,scene_id,book_number,chapter_number,
                                    subject_table,predicate,value_kind,value_text,aliases,scope,
                                    superseded_by,created_at,updated_at,secret)
        VALUES ('canonical_fact:new','project:t','bible_branch:t','scene:t',1,1,
                'project','motto','string','After','[]','invariant',NULL,3,3,0),
               ('canonical_fact:mid','project:t','bible_branch:t','scene:t',1,1,
                'project','motto','string','Middle','[]','invariant','canonical_fact:new',2,3,0),
               ('canonical_fact:old','project:t','bible_branch:t','scene:t',1,1,
                'project','motto','string','Before','[]','invariant','canonical_fact:mid',1,2,1);
        INSERT INTO character (id,project_id,branch_id,name,normalized_name,summary,role,created_at,updated_at)
        VALUES ('character:t','project:t','bible_branch:t','Nate','nate','summary','lead',1,1);
        INSERT INTO knowledge_fact (id,project_id,branch_id,character_id,fact,normalized_fact,
                                    source_summary,tags,reader_visible,created_at,updated_at,secret_of_fact_id)
        VALUES ('knowledge_fact:t','project:t','bible_branch:t','character:t',
                'knows the old motto','knows the old motto','reveal','[]',1,1,1,'canonical_fact:old');
        "#,
    )
    .unwrap();
}

fn fact_link_map(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    conn.prepare("SELECT id, superseded_by FROM canonical_fact ORDER BY id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

fn expected_fact_link_map() -> Vec<(String, Option<String>)> {
    vec![
        (
            "canonical_fact:mid".into(),
            Some("canonical_fact:new".into()),
        ),
        ("canonical_fact:new".into(), None),
        (
            "canonical_fact:old".into(),
            Some("canonical_fact:mid".into()),
        ),
    ]
}

fn migration_history(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<(u32, String, String)>> {
    conn.prepare("SELECT version, name, checksum FROM refinery_schema_history ORDER BY version")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect()
}

fn open_legacy_fact_chain(path: &std::path::Path, version: u32) -> rusqlite::Connection {
    let mut conn = rusqlite::Connection::open(path).unwrap();
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(version))
        .run(&mut conn)
        .unwrap();
    seed_fact_chain(&conn);
    assert_eq!(fact_link_map(&conn).unwrap(), expected_fact_link_map());
    conn
}

fn apply_canonical_fact_rebuild(conn: &mut rusqlite::Connection) {
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(38))
        .run(conn)
        .unwrap();
    assert_eq!(migration_history(conn).unwrap().last().unwrap().0, 38);
    assert!(
        fact_link_map(conn)
            .unwrap()
            .into_iter()
            .all(|(_, successor)| successor.is_none())
    );
}

fn seed_pending_fact_link_journal(conn: &rusqlite::Connection) {
    // Construct the on-disk state of an interrupted opener without relying on
    // its recovery logic or keeping the original connection alive.
    conn.execute_batch(
        "BEGIN;
         CREATE TABLE spindle_v38_fact_link_status (
             singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
             source_version INTEGER NOT NULL CHECK (source_version = 0 OR source_version >= 37),
             pending_pairs INTEGER CHECK (
                 pending_pairs IS NULL OR (source_version = 37 AND pending_pairs >= 0)
             )
         ) STRICT;
         CREATE TABLE spindle_v38_fact_link_journal (
             old_id TEXT PRIMARY KEY NOT NULL,
             new_id TEXT NOT NULL
         ) STRICT;
         INSERT INTO spindle_v38_fact_link_status VALUES (1, 37, 2);
         INSERT INTO spindle_v38_fact_link_journal
         VALUES ('canonical_fact:old', 'canonical_fact:mid'),
                ('canonical_fact:mid', 'canonical_fact:new');
         COMMIT;",
    )
    .unwrap();
}

fn fact_link_repair_state(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<(u32, Option<usize>, bool)> {
    conn.query_row(
        "SELECT source_version, pending_pairs, EXISTS (
             SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'spindle_v38_fact_link_journal'
         ) FROM spindle_v38_fact_link_status WHERE singleton = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

#[tokio::test]
async fn pending_v38_journal_requires_valid_refinery_history() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();

    for (name, edit, expected_error) in [
        (
            "divergent",
            "UPDATE refinery_schema_history SET checksum = '0' WHERE version = 37",
            "is different than filesystem one",
        ),
        (
            "missing",
            "DELETE FROM refinery_schema_history WHERE version = 36",
            "is missing from the filesystem",
        ),
    ] {
        let path = tmp.path().join(format!("{name}.db"));
        let history = {
            let conn = open_legacy_fact_chain(&path, 37);
            seed_pending_fact_link_journal(&conn);
            assert_eq!(conn.execute(edit, []).unwrap(), 1);
            migration_history(&conn).unwrap()
        };
        let error = SqlitePool::open(&path).await.unwrap_err();
        assert!(format!("{error:#}").contains(expected_error));

        let conn = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(migration_history(&conn).unwrap(), history);
        assert_eq!(fact_link_map(&conn).unwrap(), expected_fact_link_map());
        assert_eq!(fact_link_repair_state(&conn).unwrap(), (37, Some(2), true));
    }
}

#[tokio::test]
async fn resume_v38_after_rebuild_before_link_restore() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("interrupted.db");
    let history_at_v38;
    {
        let mut conn = open_legacy_fact_chain(&path, 37);
        seed_pending_fact_link_journal(&conn);
        apply_canonical_fact_rebuild(&mut conn);
        history_at_v38 = migration_history(&conn).unwrap();
        // One pair was already present. Its equal successor must be accepted.
        conn.execute(
            "UPDATE canonical_fact SET superseded_by = 'canonical_fact:new' WHERE id = 'canonical_fact:mid'",
            [],
        )
        .unwrap();
    }

    let mut previous_history = history_at_v38;
    for _ in 0..2 {
        let pool = SqlitePool::open(&path).await.unwrap();
        assert_eq!(
            pool.read(|conn| fact_link_map(conn)).await.unwrap(),
            expected_fact_link_map()
        );
        let repo = Repository::new(pool, tmp.path().join("data"));
        let active = repo
            .list_active_canonical_facts_by_project("project:t")
            .await
            .unwrap();
        assert_eq!(
            active
                .iter()
                .map(|fact| fact.id.as_str())
                .collect::<Vec<_>>(),
            ["canonical_fact:new"]
        );
        let knowledge = repo.get_knowledge_fact("knowledge_fact:t").await.unwrap();
        assert_eq!(
            knowledge.secret_of_fact_id.as_deref(),
            Some("canonical_fact:old")
        );
        let history = repo
            .pool()
            .read(|conn| migration_history(conn))
            .await
            .unwrap();
        assert!(history.starts_with(&previous_history));
        previous_history = history;
        assert_eq!(
            repo.pool()
                .read(|conn| fact_link_repair_state(conn))
                .await
                .unwrap(),
            (37, None, false)
        );
    }
    let mut expected_history: Vec<_> = crate::sqlite::migrations::runner()
        .get_migrations()
        .iter()
        .map(|entry| {
            (
                entry.version(),
                entry.name().to_string(),
                entry.checksum().to_string(),
            )
        })
        .collect();
    expected_history.sort_unstable_by_key(|entry| entry.0);
    assert_eq!(previous_history, expected_history);
}

#[tokio::test]
async fn v38_recovery_refuses_a_divergent_successor_and_retains_evidence() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("divergent.db");
    let before;
    {
        let mut conn = open_legacy_fact_chain(&path, 37);
        seed_pending_fact_link_journal(&conn);
        apply_canonical_fact_rebuild(&mut conn);
        conn.execute(
            "UPDATE canonical_fact SET superseded_by = 'canonical_fact:old' WHERE id = 'canonical_fact:mid'",
            [],
        )
        .unwrap();
        before = fact_link_map(&conn).unwrap();
    }
    let error = SqlitePool::open(&path).await.unwrap_err();
    assert!(format!("{error:#}").contains("divergent successor"));

    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(fact_link_map(&conn).unwrap(), before);
    assert_eq!(fact_link_repair_state(&conn).unwrap(), (37, Some(2), true));
    let retained_pairs: u32 = conn
        .query_row(
            "SELECT count(*) FROM spindle_v38_fact_link_journal",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained_pairs, 2);
}

#[tokio::test]
async fn v38_rebuild_rolls_back_if_history_write_fails() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("history-failure.db");
    let history;
    {
        let conn = open_legacy_fact_chain(&path, 37);
        history = migration_history(&conn).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_v38_history
             BEFORE INSERT ON refinery_schema_history WHEN NEW.version = 38
             BEGIN
                 SELECT RAISE(ABORT, 'injected history write failure');
             END;",
        )
        .unwrap();
    }
    let error = SqlitePool::open(&path).await.unwrap_err();
    assert!(format!("{error:#}").contains("injected history write failure"));

    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(migration_history(&conn).unwrap(), history);
        assert_eq!(fact_link_map(&conn).unwrap(), expected_fact_link_map());
        assert_eq!(fact_link_repair_state(&conn).unwrap(), (37, Some(2), true));
        let scene_required: bool = conn.query_row(
            "SELECT \"notnull\" FROM pragma_table_info('canonical_fact') WHERE name = 'scene_id'",
            [],
            |row| row.get(0),
        ).unwrap();
        assert!(scene_required);
        conn.execute_batch("DROP TRIGGER reject_v38_history;")
            .unwrap();
    }
    let pool = SqlitePool::open(&path).await.unwrap();
    assert_eq!(
        pool.read(|conn| fact_link_map(conn)).await.unwrap(),
        expected_fact_link_map()
    );
    assert_eq!(
        pool.read(|conn| fact_link_repair_state(conn))
            .await
            .unwrap(),
        (37, None, false)
    );
}

#[tokio::test]
async fn failed_v39_history_write_leaves_a_retryable_database() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("v39-history-failure.db");
    {
        let conn = open_legacy_fact_chain(&path, 37);
        conn.execute_batch(
            "CREATE TRIGGER reject_v39_history
             BEFORE INSERT ON refinery_schema_history WHEN NEW.version = 39
             BEGIN
                 SELECT RAISE(ABORT, 'injected V39 history write failure');
             END;",
        )
        .unwrap();
    }

    let error = SqlitePool::open(&path).await.unwrap_err();
    assert!(format!("{error:#}").contains("injected V39 history write failure"));

    let cache_exists = |conn: &mut rusqlite::Connection| {
        conn.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'deep_check_cache'
             )",
            [],
            |row| row.get::<_, bool>(0),
        )
    };
    let failed_history;
    let unrecorded_cache_exists;
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        failed_history = migration_history(&conn).unwrap();
        assert_eq!(failed_history.last().unwrap().0, 38);
        assert_eq!(fact_link_map(&conn).unwrap(), expected_fact_link_map());
        assert_eq!(fact_link_repair_state(&conn).unwrap(), (37, None, false));
        unrecorded_cache_exists = cache_exists(&mut conn).unwrap();
        conn.execute_batch("DROP TRIGGER reject_v39_history;")
            .unwrap();
    }
    let pool = SqlitePool::open(&path)
        .await
        .expect("V39 should apply cleanly after the transient history failure clears");
    assert!(!unrecorded_cache_exists);
    assert!(pool.read(cache_exists).await.unwrap());
    assert_eq!(
        pool.read(|conn| fact_link_map(conn)).await.unwrap(),
        expected_fact_link_map()
    );
    let history = pool.read(|conn| migration_history(conn)).await.unwrap();
    assert!(history.starts_with(&failed_history));
    assert_eq!(history[failed_history.len()].0, 39);
}

#[tokio::test]
async fn v36_upgrade_preserves_the_complete_fact_chain() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("legacy36.db");
    let history_at_v36 = {
        let conn = open_legacy_fact_chain(&path, 36);
        migration_history(&conn).unwrap()
    };

    for _ in 0..2 {
        let pool = SqlitePool::open(&path).await.unwrap();
        assert_eq!(
            pool.read(|conn| fact_link_map(conn)).await.unwrap(),
            expected_fact_link_map()
        );
        assert!(
            pool.read(|conn| migration_history(conn))
                .await
                .unwrap()
                .starts_with(&history_at_v36)
        );
        assert_eq!(
            pool.read(|conn| fact_link_repair_state(conn))
                .await
                .unwrap(),
            (37, None, false)
        );
    }
}

#[tokio::test]
async fn post_v38_without_journal_records_exposure_without_guessing_links() {
    let tmp = TempDir::new().unwrap();
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let path = tmp.path().join("without-evidence.db");
    let current;
    {
        let mut conn = open_legacy_fact_chain(&path, 37);
        apply_canonical_fact_rebuild(&mut conn);
        conn.execute(
            "UPDATE canonical_fact SET superseded_by = 'canonical_fact:new' WHERE id = 'canonical_fact:mid'",
            [],
        )
        .unwrap();
        current = fact_link_map(&conn).unwrap();
    }

    for _ in 0..2 {
        let pool = SqlitePool::open(&path).await.unwrap();
        assert_eq!(
            pool.read(|conn| fact_link_map(conn)).await.unwrap(),
            current
        );
        assert_eq!(
            pool.read(|conn| fact_link_repair_state(conn))
                .await
                .unwrap(),
            (38, None, false)
        );
    }
}

#[tokio::test]
async fn fresh_and_current_opens_keep_a_verified_receipt_without_a_journal() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("fresh.db");
    let history;
    {
        let pool = SqlitePool::open(&path).await.unwrap();
        assert!(
            pool.read(|conn| fact_link_map(conn))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            pool.read(|conn| fact_link_repair_state(conn))
                .await
                .unwrap(),
            (0, None, false)
        );
        history = pool.read(|conn| migration_history(conn)).await.unwrap();
        pool.write(|conn| {
            seed_fact_chain(conn);
            Ok(())
        })
        .await
        .unwrap();
    }

    let pool = SqlitePool::open(&path).await.unwrap();
    assert_eq!(
        pool.read(|conn| fact_link_map(conn)).await.unwrap(),
        expected_fact_link_map()
    );
    assert_eq!(
        pool.read(|conn| migration_history(conn)).await.unwrap(),
        history
    );
    assert_eq!(
        pool.read(|conn| fact_link_repair_state(conn))
            .await
            .unwrap(),
        (0, None, false)
    );
}

#[tokio::test]
async fn refresh_queue_upgrade_keeps_legacy_bytes_and_distinct_entity_tables() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("legacy.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let project = "project:legacy";
    let main = "bible_branch:main";
    let child = "bible_branch:child";
    {
        let mut db = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(66))
            .run(&mut db)
            .unwrap();
        db.execute_batch(
            r#"INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at)
                  VALUES ('project:legacy', 'Legacy', 'novel', 'fantasy',
                          '{"promise":"a","style_notes":[],"boundaries":[]}', 1,1);
              INSERT INTO bible_branch (id, project_id, parent_branch_id, name, status, created_at)
                  VALUES ('bible_branch:main','project:legacy',NULL,'main','active',1),
                         ('bible_branch:child','project:legacy','bible_branch:main','child','active',2);
              UPDATE project SET active_branch_id='bible_branch:main' WHERE id='project:legacy';"#
        ).unwrap();
        db.execute_batch(
            "INSERT INTO planning_embedding_refresh
             (project_id, branch_id, entity_id, entity_table, title, excerpt, content, source_kind, source_branch_id)
             VALUES ('project:legacy','bible_branch:main','rule','field_notes','Original','Memo','Independently published','independent',NULL),
                    ('project:legacy','bible_branch:child','rule','world_rule','A','B','Original text','authored','bible_branch:main'),
                    ('project:legacy','bible_branch:child','unknown','unknown','X','Y','Literal legacy','legacy',NULL);",
        ).unwrap();
    }
    let pool = SqlitePool::open(&path).await.unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let doc = crate::ai::SearchDocument::from_entity("custom", "Other", "First version", &[]);
    repo.queue_planning_embedding(project, main, "rule", &doc)
        .await
        .unwrap();
    let edited = crate::ai::SearchDocument::from_entity("custom", "Other", "Revised", &[]);
    repo.queue_planning_embedding(project, main, "rule", &edited)
        .await
        .unwrap();
    drop(repo);
    let _pool = SqlitePool::open(&path).await.unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut stmt = db
        .prepare(
            "SELECT branch_id, entity_table, content, source_kind, source_branch_id
           FROM planning_embedding_refresh ORDER BY entity_table",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            (
                main.into(),
                "custom".into(),
                edited.content,
                "independent".into(),
                None
            ),
            (
                main.into(),
                "field_notes".into(),
                "Independently published".into(),
                "independent".into(),
                None
            ),
            (
                child.into(),
                "unknown".into(),
                "Literal legacy".into(),
                "legacy".into(),
                None
            ),
            (
                child.into(),
                "world_rule".into(),
                "Original text".into(),
                "authored".into(),
                Some(main.into())
            ),
        ]
    );
    assert!(
        !db.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}

#[tokio::test]
async fn voice_anchor_upgrade_keeps_independent_legacy_rows_without_guessing_origins() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("legacy.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    let project = "project:legacy";
    let main = "bible_branch:main";
    let child = "bible_branch:child";
    {
        let mut db = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(66))
            .run(&mut db)
            .unwrap();
        db.execute_batch(
            r#"INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at)
                  VALUES ('project:legacy', 'Legacy', 'novel', 'fantasy',
                          '{"promise":"a","style_notes":[],"boundaries":[]}', 1,1);
              INSERT INTO bible_branch (id, project_id, parent_branch_id, name, status, created_at)
                  VALUES ('bible_branch:main','project:legacy',NULL,'main','active',1),
                         ('bible_branch:child','project:legacy','bible_branch:main','child','active',2);
              UPDATE project SET active_branch_id='bible_branch:main' WHERE id='project:legacy';"#
        ).unwrap();
        for (id, branch, text, hash) in [
            ("root", main, "First sample", "one"),
            ("local", child, "Maybe a revision", "two"),
            ("same", main, "Shared", "three"),
            ("same-copy", child, "Shared", "three"),
        ] {
            db.execute(
                "INSERT INTO voice_anchor (id, project_id, branch_id, kind, excerpt, source_sha256, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'narrator_voice', ?4, ?5, 1, 1)",
                [id,project,branch,text,hash],
            ).unwrap();
        }
    }
    for _ in 0..2 {
        let pool = SqlitePool::open(&path).await.unwrap();
        let repo = Repository::new(pool, tmp.path().join("data"));
        let rows = repo
            .list_voice_anchors_by_project_and_branch(project, child, true)
            .await
            .unwrap();
        let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["local", "root", "same-copy"]);
        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM voice_anchor WHERE origin_anchor_id IS NULL",
                [],
                |row| row.get::<_, usize>(0),
            )
            .unwrap(),
            4
        );
        assert!(
            !db.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }
}

#[tokio::test]
async fn redraft_upgrade_preserves_legacy_run_scene_and_manuscript_stamp() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("pre-replacement.db");
    let _warm = SqlitePool::open(&tmp.path().join("warm.db")).await.unwrap();
    {
        let mut db = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(71))
            .run(&mut db)
            .unwrap();
        db.execute_batch(
            r#"INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at)
                   VALUES ('project:legacy', 'Legacy', 'novel', 'fantasy',
                           '{"promise":"p","style_notes":[],"boundaries":[]}', 1, 1);
               INSERT INTO bible_branch (id, project_id, name, status, created_at)
                   VALUES ('bible_branch:legacy','project:legacy','main','active',1);
               UPDATE project SET active_branch_id = 'bible_branch:legacy' WHERE id = 'project:legacy';
               INSERT INTO book (id, project_id, book_number, created_at)
                   VALUES ('book:legacy', 'project:legacy', 1, 1);
               INSERT INTO chapter (id, project_id, book_id, book_number, chapter_number, created_at)
                   VALUES ('chapter:legacy', 'project:legacy', 'book:legacy', 1, 1, 1);
               INSERT INTO authoring_run (
                   id, project_id, active_branch_id, book_number, start_chapter, end_chapter,
                   checkpoint_interval, last_checkpoint_end_chapter, artifacts_dir,
                   editorial_directives, status, created_at, updated_at
               ) VALUES ('authoring_run:legacy','project:legacy','bible_branch:legacy',
                         1,1,1,1,0,'artifacts','[]','active',1,1);
               INSERT INTO authoring_run_chapter (
                   authoring_run_id, chapter_number, planned, synopsis, status, summary_saved
               ) VALUES ('authoring_run:legacy',1,1,'Old watch','in_progress',0);
               INSERT INTO scene (
                   id, project_id, branch_id, book_id, chapter_id, book_number, chapter_number,
                   scene_order, full_text, summary, content_rating, created_at, updated_at
               ) VALUES ('scene:legacy','project:legacy','bible_branch:legacy','book:legacy',
                         'chapter:legacy',1,1,1,'Original prose','Old watch','General',1,1);
               INSERT INTO authoring_run_scene (
                   authoring_run_id, chapter_number, scene_order, character_ids, location_id,
                   content_rating, phase, scene_id, scene_artifact_path
               ) VALUES ('authoring_run:legacy',1,1,'[]','location:legacy','general',
                         'draft_saved','scene:legacy','legacy.json');
               UPDATE authoring_scene_revision SET revision = 'legacy-stamp', run_id = 'authoring_run:legacy'
                   WHERE scene_id = 'scene:legacy';"#,
        ).unwrap();
    }
    let repo = Repository::new(
        SqlitePool::open(&path).await.unwrap(),
        tmp.path().to_path_buf(),
    );
    let (_, _, scenes, _) = repo
        .get_authoring_run("authoring_run:legacy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "draft_saved");
    assert_eq!(scenes[0].replacement_for_revision, None);
    assert_eq!(
        scenes[0].scene_artifact_path.as_deref(),
        Some("legacy.json")
    );
    assert_eq!(
        repo.get_scene("scene:legacy").await.unwrap().full_text,
        "Original prose"
    );
    repo.verify_authoring_manuscript_revision(
        "authoring_run:legacy",
        "scene:legacy",
        Some("legacy-stamp"),
    )
    .await
    .unwrap();
    let sources = repo
        .list_authoring_scene_sources("project:legacy", "bible_branch:legacy", 1)
        .await
        .unwrap();
    assert_eq!(sources[0].revision, 1);
    repo.pool()
        .write(|conn| {
            conn.execute(
                "UPDATE scene SET full_text = 'Human edit' WHERE id = 'scene:legacy'",
                [],
            )
        })
        .await
        .unwrap();
    drop(repo);

    let repo = Repository::new(
        SqlitePool::open(&path).await.unwrap(),
        tmp.path().to_path_buf(),
    );
    let sources = repo
        .list_authoring_scene_sources("project:legacy", "bible_branch:legacy", 1)
        .await
        .unwrap();
    assert_eq!(sources[0].revision, 2);
    assert_eq!(sources[0].run_id, None);
    assert_eq!(
        repo.get_scene("scene:legacy").await.unwrap().full_text,
        "Human edit"
    );
}
