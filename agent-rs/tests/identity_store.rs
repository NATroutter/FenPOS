//! Ports the relevant tests of AgentStoreTest to the file backed identity store.

use chrono::{DateTime, Utc};
use fenpos_agent::store::IdentityStore;
use fenpos_agent::store::identity::AgentIdentity;
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "fenpos-identity-{tag}-{}-{nanos}",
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
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn paired_at() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-08-18T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn identity(agent_name: &str) -> AgentIdentity {
    AgentIdentity {
        server_url: "https://fenpos.example.com".into(),
        agent_id: "agent-1".into(),
        agent_name: agent_name.into(),
        token: "token-value".into(),
        paired_at: paired_at(),
    }
}

#[test]
fn creates_the_data_directory_and_reports_unpaired() {
    let tmp = TempDir::new("create");
    let data = tmp.path().join("state").join("data");
    let store = IdentityStore::open(&data).unwrap();
    assert!(data.is_dir());
    assert!(!store.is_paired());
    assert!(store.identity().is_none());
}

#[test]
fn stores_and_reads_back_an_identity() {
    let tmp = TempDir::new("roundtrip");
    let store = IdentityStore::open(tmp.path()).unwrap();
    store.save(&identity("kitchen")).unwrap();

    let stored = store.identity().unwrap();
    assert_eq!(stored.server_url, "https://fenpos.example.com");
    assert_eq!(stored.agent_id, "agent-1");
    assert_eq!(stored.agent_name, "kitchen");
    assert_eq!(stored.token, "token-value");
    assert_eq!(stored.paired_at, paired_at());
    assert!(store.is_paired());
}

#[test]
fn survives_reopening() {
    let tmp = TempDir::new("reopen");
    IdentityStore::open(tmp.path())
        .unwrap()
        .save(&identity("kitchen"))
        .unwrap();

    let reopened = IdentityStore::open(tmp.path()).unwrap();
    assert_eq!(reopened.identity().unwrap().agent_name, "kitchen");
}

#[test]
fn keeps_exactly_one_identity_when_paired_again() {
    let tmp = TempDir::new("twice");
    let store = IdentityStore::open(tmp.path()).unwrap();
    store.save(&identity("kitchen")).unwrap();
    store.save(&identity("bar")).unwrap();

    assert_eq!(store.identity().unwrap().agent_name, "bar");
    let reopened = IdentityStore::open(tmp.path()).unwrap();
    assert_eq!(reopened.identity().unwrap().agent_name, "bar");
    assert!(!tmp.path().join("identity.json.tmp").exists());
}

#[test]
fn clears_an_identity_and_then_reports_nothing_to_clear() {
    let tmp = TempDir::new("clear");
    let store = IdentityStore::open(tmp.path()).unwrap();
    store.save(&identity("kitchen")).unwrap();

    assert!(store.clear().unwrap());
    assert!(!store.is_paired());
    assert!(!store.clear().unwrap());
}

#[test]
fn clearing_removes_the_file_and_is_durable() {
    let tmp = TempDir::new("durable");
    let store = IdentityStore::open(tmp.path()).unwrap();
    store.save(&identity("kitchen")).unwrap();
    assert!(tmp.path().join("identity.json").exists());
    store.clear().unwrap();
    assert!(!tmp.path().join("identity.json").exists());

    let reopened = IdentityStore::open(tmp.path()).unwrap();
    assert!(!reopened.is_paired());
}

#[test]
fn does_not_put_the_token_in_its_debug_output() {
    let mut id = identity("kitchen");
    id.token = "aVeryDistinctiveTokenValue".into();
    let text = format!("{id:?}");
    assert!(!text.contains("aVeryDistinctiveTokenValue"));
    assert!(text.contains("<redacted>"));
    assert!(text.contains("kitchen"));
}

#[test]
fn leaves_none_of_the_token_in_the_directory_after_unpair() {
    let tmp = TempDir::new("scrub");
    let token = "aVeryDistinctiveTokenValueThatIsEasyToFindInBytes";
    let store = IdentityStore::open(tmp.path()).unwrap();
    let mut id = identity("kitchen");
    id.token = token.into();
    store.save(&id).unwrap();
    assert!(store.clear().unwrap());

    for entry in std::fs::read_dir(tmp.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(token),
            "the token survived unpair"
        );
    }
}

#[test]
fn a_corrupt_identity_file_opens_unpaired_and_is_left_in_place() {
    let tmp = TempDir::new("corrupt");
    std::fs::write(tmp.path().join("identity.json"), b"{\"server_url\": \"htt").unwrap();

    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
    assert!(tmp.path().join("identity.json").exists());

    store.save(&identity("kitchen")).unwrap();
    assert!(store.is_paired());
}

#[test]
fn a_file_missing_a_field_opens_unpaired() {
    let tmp = TempDir::new("missing");
    std::fs::write(tmp.path().join("identity.json"), br#"{"server_url":"x"}"#).unwrap();
    let store = IdentityStore::open(tmp.path()).unwrap();
    assert!(!store.is_paired());
}

#[test]
fn the_file_holds_paired_at_as_rfc3339_utc() {
    let tmp = TempDir::new("shape");
    let store = IdentityStore::open(tmp.path()).unwrap();
    store.save(&identity("kitchen")).unwrap();
    let text = std::fs::read_to_string(tmp.path().join("identity.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["paired_at"], "2026-08-18T10:00:00Z");
    assert_eq!(value["agent_id"], "agent-1");
}

#[cfg(unix)]
#[test]
fn creates_the_directory_and_file_unreadable_by_anyone_else() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("modes");
    let data = tmp.path().join("nested").join("data");
    let store = IdentityStore::open(&data).unwrap();
    store.save(&identity("kitchen")).unwrap();

    let dir_mode = std::fs::metadata(&data).unwrap().permissions().mode() & 0o777;
    let file_mode = std::fs::metadata(data.join("identity.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert_eq!(file_mode, 0o600);
}

#[cfg(unix)]
#[test]
fn an_existing_directory_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("keepmode");
    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o750)).unwrap();
    IdentityStore::open(tmp.path()).unwrap();
    let mode = std::fs::metadata(tmp.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750);
}
