//! Migration of a Java agent's agent.db into identity.json.

use chrono::{DateTime, Utc};
use fenpos_agent::store::IdentityStore;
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

#[test]
fn an_existing_identity_file_wins() {
    let tmp = TempDir::new("exists");
    make_db(tmp.path(), "TEXT", "2026-01-01T00:00:00Z");
    std::fs::write(tmp.path().join("identity.json"), b"{}").unwrap();

    assert_eq!(migrate(tmp.path()), MigrationOutcome::NothingToDo);
    assert!(tmp.path().join("agent.db").exists());
    assert!(!tmp.path().join("agent.db.migrated").exists());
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
