use std::path::{Path, PathBuf};

const RELATIVE: &str = "src/test/resources/markup/parity-cases.json";

/// Where the shared markup cases live. The server's tests read the same file.
pub fn parity_cases_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(RELATIVE)
}
