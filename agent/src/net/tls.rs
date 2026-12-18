//! The TLS settings every connection to the server is made with.
//!
//! Certificates are validated against the operating system's trust store, or against the file or
//! directory named by `SSL_CERT_FILE` or `SSL_CERT_DIR` when either is set, which replaces the
//! system store rather than adding to it. There is deliberately no way to build a configuration
//! that skips validation: no flag, setting or environment variable. An operator with a private CA
//! installs it on the host, which is a deliberate act with a record of itself.

use std::sync::{Arc, Once};

use rustls::{ClientConfig, RootCertStore};

use crate::logging;

/// Appended to a certificate failure, because the error alone does not say what to do about it.
pub const UNTRUSTED_HINT: &str = " (the server's certificate was not trusted; if it is self-signed, add it to this machine's system trust store)";

/// A client configuration on the `ring` provider, trusting the system's roots.
///
/// A machine with no readable roots still gets a configuration. It trusts nothing, so every TLS
/// connection fails with a certificate error that names the fix, while plain connections to
/// loopback keep working.
pub fn client_config() -> Result<ClientConfig, String> {
    let loaded = rustls_native_certs::load_native_certs();
    if !loaded.errors.is_empty() {
        // Said once, because the settings are built again for every connection attempt.
        static REPORTED: Once = Once::new();
        REPORTED.call_once(|| {
            let reasons: Vec<String> = loaded.errors.iter().map(ToString::to_string).collect();
            logging::warn(&format!(
                "Some of this machine's trusted certificates could not be loaded: {}",
                reasons.join(", ")
            ));
        });
    }
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(loaded.certs);
    // The ring provider is marked deprecated for lacking post-quantum key exchange. It is kept on
    // purpose, because the agent is built on ring alone, with no second crypto backend linked in.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth())
}
