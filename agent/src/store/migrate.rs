use super::identity::AgentIdentity;
use super::{
    IDENTITY_FILE, LEGACY_DB, MIGRATED_DB, restrict_to_owner, scrub_database, scrub_identity_file,
    write_identity_file,
};
use crate::logging;
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    NothingToDo,
    Migrated,
    /// The reason never contains the token.
    Failed(String),
}

/// Values at or above this magnitude are epoch milliseconds, anything below is epoch seconds.
/// As seconds it is the year 5138 and as milliseconds it is 1973, so no real pairing time is
/// ambiguous.
const MILLIS_THRESHOLD: i64 = 100_000_000_000;

/// Moves a legacy `agent.db` identity into `identity.json`, and the database aside as
/// `agent.db.migrated`.
///
/// This agent never writes `agent.db`, so one that holds an identity was written after any
/// `identity.json` here, by an older agent run again after a rollback. Its identity is the
/// current one and replaces the file. Any earlier migrated copy is scrubbed first and then the
/// replaced file, so their tokens do not linger on disk.
///
/// Any failure leaves `agent.db` where it was and leaves no `identity.json` it wrote, so the next
/// start tries again and the old database stays usable.
pub fn migrate(data_dir: &Path) -> MigrationOutcome {
    let legacy = data_dir.join(LEGACY_DB);
    if !legacy.exists() {
        return MigrationOutcome::NothingToDo;
    }

    let identity = match read_legacy(&legacy) {
        Ok(Some(identity)) => identity,
        Ok(None) => return MigrationOutcome::NothingToDo,
        Err(reason) => return MigrationOutcome::Failed(reason),
    };

    // Nothing here destroys the current identity until the earlier migrated copy is gone, so a
    // failure in that step never costs a working identity.
    let migrated = data_dir.join(MIGRATED_DB);
    if let Err(e) = scrub_database(&migrated, MIGRATED_DB) {
        return MigrationOutcome::Failed(e.to_string());
    }
    let identity_file = data_dir.join(IDENTITY_FILE);
    if let Err(e) = scrub_identity_file(&identity_file) {
        return MigrationOutcome::Failed(format!("could not remove the old {IDENTITY_FILE}: {e}"));
    }
    if let Err(e) = write_identity_file(data_dir, &identity) {
        return MigrationOutcome::Failed(format!("could not write {IDENTITY_FILE}: {e}"));
    }
    if let Err(e) = std::fs::rename(&legacy, &migrated) {
        let _ = std::fs::remove_file(&identity_file);
        return MigrationOutcome::Failed(format!("could not rename {LEGACY_DB}: {e}"));
    }
    // The copy keeps the token until an unpair scrubs it, so nobody else may read it meanwhile.
    if let Err(e) = restrict_to_owner(&migrated) {
        logging::warn(&format!(
            "Could not make {MIGRATED_DB} readable by this user only: {e}"
        ));
    }
    MigrationOutcome::Migrated
}

fn read_legacy(path: &Path) -> Result<Option<AgentIdentity>, String> {
    // Read-write, so a hot journal left by an agent that stopped mid-write can be rolled back,
    // which a read-only connection refuses to do. Never created: a missing file is not a
    // database to migrate.
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("could not open {LEGACY_DB}: {e}"))?;
    let mut statement = conn
        .prepare(
            "SELECT server_url, agent_id, agent_name, token, paired_at \
             FROM agent_identity ORDER BY id LIMIT 1",
        )
        .map_err(|e| format!("could not read {LEGACY_DB}: {e}"))?;
    let mut rows = statement
        .query([])
        .map_err(|e| format!("could not read {LEGACY_DB}: {e}"))?;
    let Some(row) = rows
        .next()
        .map_err(|e| format!("could not read {LEGACY_DB}: {e}"))?
    else {
        return Ok(None);
    };
    let text = |index: usize| -> Result<String, String> {
        row.get::<_, String>(index)
            .map_err(|e| format!("could not read {LEGACY_DB}: {e}"))
    };
    let paired_at = paired_at_from(
        row.get_ref(4)
            .map_err(|e| format!("could not read {LEGACY_DB}: {e}"))?,
    );
    Ok(Some(AgentIdentity {
        server_url: text(0)?,
        agent_id: text(1)?,
        agent_name: text(2)?,
        token: text(3)?,
        paired_at,
    }))
}

fn paired_at_from(value: ValueRef<'_>) -> DateTime<Utc> {
    let parsed = match value {
        ValueRef::Integer(n) => from_epoch(n),
        ValueRef::Real(f) if f.is_finite() && f.abs() < 9.0e15 => from_epoch(f as i64),
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().and_then(from_text),
        _ => None,
    };
    parsed.unwrap_or_else(|| {
        logging::warn("The stored pairing time could not be read, so the current time is used");
        Utc::now()
    })
}

fn from_epoch(n: i64) -> Option<DateTime<Utc>> {
    if n.unsigned_abs() >= MILLIS_THRESHOLD.unsigned_abs() {
        DateTime::from_timestamp_millis(n)
    } else {
        DateTime::from_timestamp(n, 0)
    }
}

fn from_text(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(n) = text.parse::<i64>() {
        return from_epoch(n);
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Some(parsed.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format) {
            return Some(naive.and_utc());
        }
    }
    DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z")
        .ok()
        .map(|d| d.with_timezone(&Utc))
}
