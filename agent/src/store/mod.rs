pub mod identity;
pub mod migrate;

use self::identity::AgentIdentity;
use self::migrate::MigrationOutcome;
use crate::logging;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::TryRng;
use rand::rngs::SysRng;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const IDENTITY_FILE: &str = "identity.json";
pub(crate) const IDENTITY_TEMP: &str = "identity.json.tmp";
pub(crate) const LEGACY_DB: &str = "agent.db";
pub(crate) const MIGRATED_DB: &str = "agent.db.migrated";

#[derive(Debug)]
pub enum StoreError {
    Io(String, io::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Io(what, e) => write!(f, "{what}: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

fn io_error(what: &str) -> impl FnOnce(io::Error) -> StoreError + '_ {
    move |e| StoreError::Io(what.to_string(), e)
}

/// The agent's paired identity, kept in `identity.json` inside the data directory.
pub struct IdentityStore {
    dir: PathBuf,
    current: Mutex<Option<AgentIdentity>>,
}

impl IdentityStore {
    /// Creates the data directory (mode 0700 on POSIX), migrates a legacy `agent.db` and loads
    /// the identity. A migration failure is logged and whatever identity file is present is
    /// used. An unreadable identity file is logged and the agent starts unpaired.
    pub fn open(data_dir: &Path) -> Result<IdentityStore, StoreError> {
        create_dir(data_dir).map_err(io_error("could not create the data directory"))?;

        if let MigrationOutcome::Failed(reason) = migrate::migrate(data_dir) {
            logging::warn(&format!(
                "Could not migrate the legacy agent database: {reason}"
            ));
        }

        let current = load(&data_dir.join(IDENTITY_FILE));
        Ok(IdentityStore {
            dir: data_dir.to_path_buf(),
            current: Mutex::new(current),
        })
    }

    pub fn identity(&self) -> Option<AgentIdentity> {
        self.current
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn is_paired(&self) -> bool {
        self.current
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Stores an identity, replacing any previous one.
    ///
    /// A plain `agent.db` still in the directory is there because its migration failed. Left
    /// alone, a later start would migrate it over this identity, so it is scrubbed and deleted,
    /// along with any migrated copy. Failing to do so is only logged, since the identity is
    /// already stored.
    pub fn save(&self, identity: &AgentIdentity) -> Result<(), StoreError> {
        let mut current = self.current.lock().unwrap_or_else(|p| p.into_inner());
        write_identity_file(&self.dir, identity)
            .map_err(io_error("could not write the identity file"))?;
        *current = Some(identity.clone());
        self.retire_unmigrated_database();
        Ok(())
    }

    fn retire_unmigrated_database(&self) {
        let legacy = self.dir.join(LEGACY_DB);
        if !legacy.exists() {
            return;
        }
        let migrated = self.dir.join(MIGRATED_DB);
        let retired = scrub_database(&migrated, MIGRATED_DB)
            .and_then(|()| scrub_database(&legacy, LEGACY_DB));
        if let Err(e) = retired {
            logging::warn(&format!(
                "Could not remove the old {LEGACY_DB}, a restart may migrate it over this pairing: {e}"
            ));
        }
    }

    /// Removes the identity and any legacy database, migrated or not, overwriting the token
    /// first. Returns whether an identity was present.
    ///
    /// A legacy database that was never migrated is there because its migration failed. It holds
    /// a token as much as a migrated copy does, and left alone it would be migrated on the next
    /// start, pairing the agent again after an operator unpaired it.
    pub fn clear(&self) -> Result<bool, StoreError> {
        let mut current = self.current.lock().unwrap_or_else(|p| p.into_inner());
        let was_paired = current.is_some();

        scrub_identity_file(&self.dir.join(IDENTITY_FILE))
            .map_err(io_error("could not remove the identity file"))?;
        *current = None;
        remove_if_present(&self.dir.join(IDENTITY_TEMP))
            .map_err(io_error("could not remove the identity temp file"))?;
        scrub_database(&self.dir.join(MIGRATED_DB), MIGRATED_DB)?;
        scrub_database(&self.dir.join(LEGACY_DB), LEGACY_DB)?;
        Ok(was_paired)
    }
}

fn create_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn load(path: &Path) -> Option<AgentIdentity> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            logging::warn(&format!(
                "Could not read {IDENTITY_FILE}, starting unpaired: {e}"
            ));
            return None;
        }
    };
    match AgentIdentity::from_json(&text) {
        Ok(identity) => Some(identity),
        Err(reason) => {
            logging::warn(&format!(
                "{IDENTITY_FILE} is not usable ({reason}), starting unpaired and leaving it in place"
            ));
            None
        }
    }
}

/// Writes through a temp file in the same directory so a crash never leaves a half written
/// identity under the real name.
pub(crate) fn write_identity_file(dir: &Path, identity: &AgentIdentity) -> io::Result<()> {
    let temp = dir.join(IDENTITY_TEMP);
    let result = write_temp(&temp, identity.to_json().as_bytes())
        .and_then(|()| fs::rename(&temp, dir.join(IDENTITY_FILE)));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    } else {
        sync_dir(dir);
    }
    result
}

fn write_temp(temp: &Path, bytes: &[u8]) -> io::Result<()> {
    // A leftover from an earlier crash could have looser permissions than a fresh file.
    remove_if_present(temp)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(handle) = fs::File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Same-length base64url noise, so an overwrite never changes how much of the file is touched.
fn noise(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    // Failing to gather randomness degrades to a constant fill, which still destroys the token.
    let _ = SysRng.try_fill_bytes(&mut bytes);
    let mut text = URL_SAFE_NO_PAD.encode(&bytes);
    text.truncate(len);
    text
}

/// Overwrites the file in place before deleting it. A file that does not parse is overwritten
/// whole, since it may still hold the token.
pub(crate) fn scrub_identity_file(path: &Path) -> io::Result<()> {
    let original = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let scrubbed = std::str::from_utf8(&original)
        .ok()
        .and_then(|text| AgentIdentity::from_json(text).ok())
        .map(|mut identity| {
            identity.token = noise(identity.token.chars().count());
            identity.to_json().into_bytes()
        })
        .unwrap_or_else(|| noise(original.len()).into_bytes());
    overwrite(path, &scrubbed, original.len())?;
    fs::remove_file(path)
}

fn overwrite(path: &Path, bytes: &[u8], original_len: usize) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.write_all(bytes)?;
    // A shorter replacement must not leave the tail of the old contents behind.
    let mut padding = original_len.saturating_sub(bytes.len());
    while padding > 0 {
        let chunk = padding.min(4096);
        file.write_all(&vec![b' '; chunk])?;
        padding -= chunk;
    }
    file.sync_all()
}

/// Limits a file to its owner, on systems with POSIX permissions.
#[cfg(unix)]
pub(crate) fn restrict_to_owner(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
pub(crate) fn restrict_to_owner(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Overwrites the token in a legacy database `name` at `path` and deletes the file. Does nothing
/// when there is no such file.
pub(crate) fn scrub_database(path: &Path, name: &str) -> Result<(), StoreError> {
    if !path.exists() {
        return Ok(());
    }
    if let Err(reason) = scrub_with_sqlite(path) {
        logging::warn(&format!(
            "Could not scrub {name} through SQLite, overwriting the file instead: {reason}"
        ));
        let len = fs::metadata(path)
            .map_err(io_error("could not inspect the legacy database"))?
            .len() as usize;
        overwrite(path, noise(len).as_bytes(), len)
            .map_err(io_error("could not overwrite the legacy database"))?;
    }
    fs::remove_file(path).map_err(io_error("could not remove the legacy database"))
}

fn scrub_with_sqlite(path: &Path) -> Result<(), String> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|e| e.to_string())?;
    // Leaving write-ahead logging first folds any log back into the main file. The journal then
    // lives in memory, so the page as it was before the overwrite, token and all, is never
    // copied into a journal file on disk. Secure delete zeroes the freed row as well.
    conn.pragma_update(None, "journal_mode", "delete")
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "journal_mode", "memory")
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "secure_delete", "ON")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(i64, usize)> = {
        let mut statement = conn
            .prepare("SELECT id, length(token) FROM agent_identity")
            .map_err(|e| e.to_string())?;
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as usize)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };
    for (id, len) in rows {
        conn.execute(
            "UPDATE agent_identity SET token = ?1 WHERE id = ?2",
            rusqlite::params![noise(len), id],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute("DELETE FROM agent_identity", [])
        .map_err(|e| e.to_string())?;
    conn.close().map_err(|(_, e)| e.to_string())
}
