use std::path::{Path, PathBuf};

const RELATIVE: &str = "src/test/resources/markup/parity-cases.json";

/// Where the shared markup cases live.
///
/// A Docker build and the layout after the switch to Rust keep the file inside the crate. The
/// development worktree still reads it from the Java agent, which owns it.
pub fn parity_cases_path() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let inside = manifest.join(RELATIVE);
    if inside.exists() {
        return inside;
    }
    let beside = manifest.join("..").join("agent").join(RELATIVE);
    if beside.exists() {
        return beside;
    }
    panic!(
        "parity-cases.json found in neither {} nor {}",
        inside.display(),
        beside.display()
    );
}
