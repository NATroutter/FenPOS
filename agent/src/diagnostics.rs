//! The verbose-logging switch, read from the `FENPOS_DEBUG` environment variable.

/// Environment variable that turns verbose logging on.
pub const VARIABLE: &str = "FENPOS_DEBUG";

/// Interprets the variable's value: `1`, `true`, `yes` and `on` in any case are on,
/// anything else including unset is off.
pub fn debug_enabled(value: Option<&str>) -> bool {
    match value {
        None => false,
        Some(raw) => matches!(
            raw.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
    }
}

/// Describes a failure for the log: its message, and with verbose logging on, the chain
/// of causes beneath it.
///
/// A failure with no message is described by its type name so the line is never blank.
pub fn describe(err: &dyn std::error::Error, debug: bool) -> String {
    let message = err.to_string();
    let mut out = if message.is_empty() {
        let debug_form = format!("{err:?}");
        debug_form
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("unknown error")
            .to_string()
    } else {
        message
    };
    if debug {
        let mut cause = err.source();
        while let Some(source) = cause {
            out.push_str("\nCaused by: ");
            out.push_str(&source.to_string());
            cause = source.source();
        }
    }
    out
}
