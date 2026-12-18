//! What the TLS settings say about trusted certificates they could not load.
//!
//! This sets a process-wide environment variable, so it is a test binary of its own with a single
//! test in it.

use std::sync::{Arc, Mutex};

use fenpos_agent::net::tls::client_config;

/// A trust store that cannot be read leaves every TLS connection failing on certificates, and the
/// reason belongs in the log. Once is enough: the settings are rebuilt on every connection
/// attempt, and a line per attempt would bury everything else.
#[test]
fn certificates_that_could_not_be_loaded_are_reported_once() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = lines.clone();
    fenpos_agent::logging::set_console_sink(Box::new(move |line| {
        sink.lock().unwrap().push(line.to_string());
    }));
    let missing = std::env::temp_dir().join(format!(
        "fenpos-no-such-trust-store-{}.pem",
        std::process::id()
    ));
    // SAFETY: this binary runs one test on one thread, and nothing else reads the environment
    // while it is being changed.
    unsafe { std::env::set_var("SSL_CERT_FILE", &missing) };

    client_config().unwrap();
    client_config().unwrap();

    let reported: Vec<String> = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains("trusted certificates could not be loaded"))
        .cloned()
        .collect();
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].contains("[WARN]"), "{reported:?}");
}
