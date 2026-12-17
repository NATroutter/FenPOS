//! Migration of an older agent's agent.db into identity.json.

use chrono::{DateTime, Utc};
use fenpos_agent::store::IdentityStore;
use fenpos_agent::store::identity::AgentIdentity;
use fenpos_agent::store::migrate::{MigrationOutcome, migrate};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "fenpos-migrate-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const TOKEN: &str = "aVeryDistinctiveTokenValueThatIsEasyToFindInBytes";

fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

fn make_db(dir: &Path, column_type: &str, value: impl rusqlite::ToSql) {
    let conn = Connection::open(dir.join("agent.db")).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE agent_identity(id INTEGER PRIMARY KEY, server_url TEXT NOT NULL, \
         agent_id TEXT NOT NULL, agent_name TEXT NOT NULL, token TEXT NOT NULL, \
         paired_at {column_type} NOT NULL)"
    ))
    .unwrap();
    conn.execute(
        "INSERT INTO agent_identity VALUES (1, 'https://fenpos.example.com', 'agent-1', \
         'kitchen', ?1, ?2)",
        params![TOKEN, value],
    )
    .unwrap();
}

fn migrated_paired_at(column_type: &str, value: impl rusqlite::ToSql) -> DateTime<Utc> {
    let tmp = TempDir::new("variant");
    make_db(tmp.path(), column_type, value);
    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);
    let store = IdentityStore::open(tmp.path()).unwrap();
    let id = store.identity().unwrap();
    assert_eq!(id.server_url, "https://fenpos.example.com");
    assert_eq!(id.agent_id, "agent-1");
    assert_eq!(id.agent_name, "kitchen");
    assert_eq!(id.token, TOKEN);
    id.paired_at
}

#[test]
fn migrates_iso_text() {
    assert_eq!(
        migrated_paired_at("TEXT", "2026-01-01T00:00:00Z"),
        utc("2026-01-01T00:00:00Z")
    );
}

#[test]
fn migrates_iso_text_with_fraction_and_offset() {
    assert_eq!(
        migrated_paired_at("TEXT", "2026-01-01T02:00:00.500+02:00"),
        utc("2026-01-01T00:00:00.500Z")
    );
}

#[test]
fn migrates_sqlite_style_timestamp_text_as_utc() {
    assert_eq!(
        migrated_paired_at("TIMESTAMP", "2026-01-01 00:00:00.000"),
        utc("2026-01-01T00:00:00Z")
    );
}

#[test]
fn migrates_epoch_milliseconds() {
    assert_eq!(
        migrated_paired_at("INTEGER", 1767225600000_i64),
        utc("2026-01-01T00:00:00Z")
    );
}

#[test]
fn migrates_epoch_seconds() {
    assert_eq!(
        migrated_paired_at("INTEGER", 1767225600_i64),
        utc("2026-01-01T00:00:00Z")
    );
}

#[test]
fn migrates_epoch_digits_stored_as_text() {
    assert_eq!(
        migrated_paired_at("TEXT", "1767225600000"),
        utc("2026-01-01T00:00:00Z")
    );
}

#[test]
fn an_unparsable_paired_at_falls_back_to_now() {
    let before = Utc::now();
    let at = migrated_paired_at("TEXT", "not a time");
    let after = Utc::now();
    assert!(at >= before && at <= after);
}

#[test]
fn leaves_identity_json_and_a_renamed_database() {
    let tmp = TempDir::new("files");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);

    assert!(tmp.path().join("identity.json").exists());
    assert!(tmp.path().join("agent.db.migrated").exists());
    assert!(!tmp.path().join("agent.db").exists());
}

#[test]
fn opening_the_store_runs_the_migration() {
    let tmp = TempDir::new("open");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert_eq!(store.identity().unwrap().token, TOKEN);
    assert!(tmp.path().join("agent.db.migrated").exists());
}

#[test]
fn a_second_migration_has_nothing_to_do() {
    let tmp = TempDir::new("again");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);
    assert_eq!(migrate(tmp.path()), MigrationOutcome::NothingToDo);
}

const STALE_TOKEN: &str = "aStaleTokenFromAnEarlierPairingThatMustNotSurvive";

fn stale_identity() -> AgentIdentity {
    AgentIdentity {
        server_url: "https://old.example.com".into(),
        agent_id: "agent-0".into(),
        agent_name: "stale".into(),
        token: STALE_TOKEN.into(),
        paired_at: utc("2025-01-01T00:00:00Z"),
    }
}

/// Whether any file in `dir` still holds `needle`.
fn any_file_holds(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        path.is_file() && String::from_utf8_lossy(&std::fs::read(path).unwrap()).contains(needle)
    })
}

/// This agent never writes an agent.db, so one with a row was written after identity.json: by an
/// older agent that ran here again after a rollback. Its identity is the current one.
#[test]
fn a_database_with_a_row_replaces_an_existing_identity_file() {
    let tmp = TempDir::new("exists");
    IdentityStore::open(tmp.path())
        .unwrap()
        .save(&stale_identity())
        .unwrap();
    // A second name for the old file, so what happens to its bytes can be seen after it is
    // replaced.
    std::fs::hard_link(
        tmp.path().join("identity.json"),
        tmp.path().join("old-identity"),
    )
    .unwrap();
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");

    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);

    let store = IdentityStore::open(tmp.path()).unwrap();
    let identity = store.identity().unwrap();
    assert_eq!(identity.token, TOKEN);
    assert_eq!(identity.agent_name, "kitchen");
    assert!(!tmp.path().join("agent.db").exists());
    assert!(tmp.path().join("agent.db.migrated").exists());
    assert!(
        !any_file_holds(tmp.path(), STALE_TOKEN),
        "the replaced identity kept its token"
    );
}

#[test]
fn a_database_without_a_row_leaves_an_existing_identity_file_alone() {
    let tmp = TempDir::new("exists-empty");
    IdentityStore::open(tmp.path())
        .unwrap()
        .save(&stale_identity())
        .unwrap();
    let conn = Connection::open(tmp.path().join("agent.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE agent_identity(id INTEGER PRIMARY KEY, server_url TEXT NOT NULL, \
         agent_id TEXT NOT NULL, agent_name TEXT NOT NULL, token TEXT NOT NULL, \
         paired_at TEXT NOT NULL)",
    )
    .unwrap();
    drop(conn);

    assert_eq!(migrate(tmp.path()), MigrationOutcome::NothingToDo);
    assert_eq!(
        IdentityStore::open(tmp.path())
            .unwrap()
            .identity()
            .unwrap()
            .token,
        STALE_TOKEN
    );
}

/// A migrated copy left by an earlier migration is replaced by the new one. Its token is scrubbed
/// first, not just unlinked.
#[test]
fn an_earlier_migrated_copy_is_scrubbed_before_it_is_replaced() {
    let tmp = TempDir::new("remigrate");
    let earlier = TempDir::new("remigrate-earlier");
    let conn = Connection::open(earlier.path().join("agent.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE agent_identity(id INTEGER PRIMARY KEY, server_url TEXT NOT NULL, \
         agent_id TEXT NOT NULL, agent_name TEXT NOT NULL, token TEXT NOT NULL, \
         paired_at TEXT NOT NULL)",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_identity VALUES (1, 'https://old.example.com', 'agent-0', 'stale', \
         ?1, '2025-01-01T00:00:00Z')",
        params![STALE_TOKEN],
    )
    .unwrap();
    drop(conn);
    std::fs::rename(
        earlier.path().join("agent.db"),
        tmp.path().join("agent.db.migrated"),
    )
    .unwrap();
    std::fs::hard_link(
        tmp.path().join("agent.db.migrated"),
        tmp.path().join("old-migrated"),
    )
    .unwrap();
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");

    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);

    assert!(tmp.path().join("agent.db.migrated").exists());
    assert!(
        !any_file_holds(tmp.path(), STALE_TOKEN),
        "the earlier migrated copy kept its token"
    );
}

/// An agent that stopped part way through a write leaves a hot journal beside the database.
/// Opening it read-only cannot roll that back, so the migration would fail on every start.
#[test]
fn a_hot_journal_beside_the_database_does_not_stop_the_migration() {
    let tmp = TempDir::new("hotjournal");
    let source = TempDir::new("hotjournal-source");
    make_db(source.path(), "TEXT", "2026-01-01T00:00:00Z");

    let writer = Connection::open(source.path().join("agent.db")).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=DELETE; PRAGMA synchronous=OFF; BEGIN IMMEDIATE; \
             UPDATE agent_identity SET agent_name = 'half-written';",
        )
        .unwrap();
    // Copied mid-transaction, as a crash would leave them.
    std::fs::copy(source.path().join("agent.db"), tmp.path().join("agent.db")).unwrap();
    std::fs::copy(
        source.path().join("agent.db-journal"),
        tmp.path().join("agent.db-journal"),
    )
    .unwrap();
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);

    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert_eq!(store.identity().unwrap().agent_name, "kitchen");
    assert_eq!(store.identity().unwrap().token, TOKEN);
}

/// The migrated copy still holds the token until an unpair scrubs it.
#[cfg(unix)]
#[test]
fn the_migrated_database_is_readable_only_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("migratedmode");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    std::fs::set_permissions(
        tmp.path().join("agent.db"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    assert_eq!(migrate(tmp.path()), MigrationOutcome::Migrated);

    let mode = std::fs::metadata(tmp.path().join("agent.db.migrated"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn the_most_negative_epoch_falls_back_to_now() {
    let before = Utc::now();
    let at = migrated_paired_at("INTEGER", i64::MIN);
    let after = Utc::now();
    assert!(at >= before && at <= after);
}

/// A plain agent.db is left when its migration failed. It holds the token as much as a migrated
/// copy does, so an unpair scrubs it too.
#[test]
fn clear_scrubs_a_plain_database_that_was_never_migrated() {
    let tmp = TempDir::new("scrubplain");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    // A directory where the temp file goes makes the identity write, and so the migration, fail.
    std::fs::create_dir(tmp.path().join("identity.json.tmp")).unwrap();
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
    std::fs::remove_dir(tmp.path().join("identity.json.tmp")).unwrap();
    std::fs::hard_link(tmp.path().join("agent.db"), tmp.path().join("old-db")).unwrap();

    store.clear().unwrap();

    assert!(!tmp.path().join("agent.db").exists());
    assert!(
        !any_file_holds(tmp.path(), TOKEN),
        "the plain database kept its token"
    );
}

/// A failed migration leaves agent.db behind. Pairing fresh afterwards must not be undone by the
/// next start migrating that old row over the new identity.
#[test]
fn a_fresh_pairing_survives_a_restart_after_a_failed_migration() {
    let tmp = TempDir::new("freshpair");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    std::fs::create_dir(tmp.path().join("identity.json.tmp")).unwrap();
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
    assert!(tmp.path().join("agent.db").exists());
    std::fs::remove_dir(tmp.path().join("identity.json.tmp")).unwrap();

    store.save(&stale_identity()).unwrap();
    drop(store);

    let restarted = IdentityStore::open(tmp.path()).unwrap();
    assert_eq!(restarted.identity().unwrap().token, STALE_TOKEN);
    assert!(!tmp.path().join("agent.db").exists());
    assert!(
        !any_file_holds(tmp.path(), TOKEN),
        "the old database kept its token"
    );
}

/// Replacing identity.json comes after every step that can fail, so a failure scrubbing the
/// earlier migrated copy leaves the current identity alone.
#[test]
fn a_failed_scrub_of_the_migrated_copy_leaves_the_identity_file_intact() {
    let tmp = TempDir::new("scrubfail");
    IdentityStore::open(tmp.path())
        .unwrap()
        .save(&stale_identity())
        .unwrap();
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    // A directory cannot be scrubbed as a database, so this step fails.
    std::fs::create_dir(tmp.path().join("agent.db.migrated")).unwrap();

    assert!(matches!(migrate(tmp.path()), MigrationOutcome::Failed(_)));

    assert!(tmp.path().join("agent.db").exists());
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert_eq!(store.identity().unwrap().token, STALE_TOKEN);
}

#[test]
fn no_database_means_nothing_to_do() {
    let tmp = TempDir::new("none");
    assert_eq!(migrate(tmp.path()), MigrationOutcome::NothingToDo);
}

#[test]
fn a_database_without_an_identity_row_means_nothing_to_do() {
    let tmp = TempDir::new("emptydb");
    let conn = Connection::open(tmp.path().join("agent.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE agent_identity(id INTEGER PRIMARY KEY, server_url TEXT NOT NULL, \
         agent_id TEXT NOT NULL, agent_name TEXT NOT NULL, token TEXT NOT NULL, \
         paired_at TEXT NOT NULL)",
    )
    .unwrap();
    drop(conn);
    assert_eq!(migrate(tmp.path()), MigrationOutcome::NothingToDo);
    assert!(!tmp.path().join("identity.json").exists());
}

#[test]
fn a_corrupt_database_fails_and_the_store_opens_unpaired() {
    let tmp = TempDir::new("corruptdb");
    std::fs::write(tmp.path().join("agent.db"), vec![0x41u8; 4096]).unwrap();

    match migrate(tmp.path()) {
        MigrationOutcome::Failed(reason) => assert!(!reason.contains(TOKEN)),
        other => panic!("expected Failed, got {other:?}"),
    }
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
    assert!(tmp.path().join("agent.db").exists());
}

#[test]
fn a_database_with_the_wrong_schema_fails() {
    let tmp = TempDir::new("schema");
    let conn = Connection::open(tmp.path().join("agent.db")).unwrap();
    conn.execute_batch("CREATE TABLE other(x INTEGER)").unwrap();
    drop(conn);
    assert!(matches!(migrate(tmp.path()), MigrationOutcome::Failed(_)));
    assert!(tmp.path().join("agent.db").exists());
}

#[cfg(windows)]
#[test]
fn a_failed_identity_write_leaves_the_database_untouched() {
    let tmp = TempDir::new("blocked");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    std::fs::create_dir(tmp.path().join("identity.json.tmp")).unwrap();

    assert!(matches!(migrate(tmp.path()), MigrationOutcome::Failed(_)));
    assert!(tmp.path().join("agent.db").exists());
    assert!(!tmp.path().join("agent.db.migrated").exists());
    assert!(!tmp.path().join("identity.json").exists());

    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
}

#[cfg(unix)]
#[test]
fn a_failed_identity_write_leaves_the_database_untouched() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("readonly");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o500)).unwrap();

    // A superuser writes into a read-only directory anyway, so there is nothing to observe.
    if std::fs::File::create(tmp.path().join("probe")).is_ok() {
        eprintln!("skipped: running with privileges that bypass directory permissions");
        return;
    }

    assert!(matches!(migrate(tmp.path()), MigrationOutcome::Failed(_)));
    assert!(tmp.path().join("agent.db").exists());
    assert!(!tmp.path().join("agent.db.migrated").exists());
    assert!(!tmp.path().join("identity.json").exists());
    assert!(!tmp.path().join("identity.json.tmp").exists());

    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
}

#[test]
fn clear_after_a_migration_scrubs_and_deletes_the_migrated_database() {
    let tmp = TempDir::new("scrubdb");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(tmp.path().join("agent.db.migrated").exists());

    assert!(store.clear().unwrap());
    assert!(!tmp.path().join("agent.db.migrated").exists());
    assert!(!tmp.path().join("identity.json").exists());
    for entry in std::fs::read_dir(tmp.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(TOKEN));
    }
}
