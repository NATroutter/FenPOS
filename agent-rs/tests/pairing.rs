//! Ports PairingTest: pairing end to end over a real loopback socket and into a real identity
//! store, plus the hostile replies and transport failures the port has to survive.

mod support;

use fenpos_agent::link::agent_info::AgentInfo;
use fenpos_agent::pair::client::{PairingClient, PairingGrant};
use fenpos_agent::pair::environment;
use fenpos_agent::pair::service::PairingService;
use fenpos_agent::store::IdentityStore;
use fenpos_agent::util::text::safe;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use support::fake_pair_server::{FakePairServer, start_untrusted_tls_server};

const CODE: &str = "AG7K-2M9P";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("fenpos-pairing-{}-{nanos}-{n}", std::process::id()));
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

fn info() -> AgentInfo {
    AgentInfo {
        agent_version: "1.0.0-test".to_string(),
        platform: "TestOS x64".to_string(),
        hostname: "test-host".to_string(),
    }
}

struct Fixture {
    server: FakePairServer,
    store: Arc<IdentityStore>,
    pairing: PairingService,
    _dir: TempDir,
}

impl Fixture {
    async fn new() -> Fixture {
        let dir = TempDir::new();
        let store = Arc::new(IdentityStore::open(dir.path()).unwrap());
        let pairing = PairingService::with_info(store.clone(), PairingClient::new(), info());
        Fixture {
            server: FakePairServer::start().await,
            store,
            pairing,
            _dir: dir,
        }
    }

    fn base_url(&self) -> String {
        self.server.base_url()
    }

    fn respond_with_grant(&self) {
        self.server
            .respond_with_grant("agent-1", "Kitchen agent", "secret-token");
    }

    async fn pair_error(&self, url: &str, code: &str) -> String {
        match self.pairing.pair(url, code).await {
            Ok(identity) => panic!("{url} paired unexpectedly as {identity:?}"),
            Err(e) => e.to_string(),
        }
    }

    async fn pair_default_error(&self) -> String {
        self.pair_error(&self.base_url(), CODE).await
    }
}

async fn resolve(values: &[(&str, &str)], pairing: &PairingService) -> Option<String> {
    let map: HashMap<String, String> = values
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let env = move |name: &str| map.get(name).cloned();
    environment::resolve(&env, pairing)
        .await
        .map(|identity| identity.agent_name)
}

// ---------------------------------------------------------------------------------------------
// Transport security
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn refuses_plain_http_to_a_named_host() {
    let f = Fixture::new().await;
    let message = f.pair_error("http://fenpos.example.com", CODE).await;
    assert!(message.contains("https"), "{message}");
}

#[tokio::test]
async fn allows_plain_http_to_loopback_because_nothing_can_observe_it() {
    let f = Fixture::new().await;
    f.respond_with_grant();

    let identity = f.pairing.pair(&f.base_url(), CODE).await.unwrap();

    assert_eq!(identity.agent_name, "Kitchen agent");
}

#[tokio::test]
async fn refuses_plain_http_to_a_name_that_merely_begins_like_a_loopback_address() {
    let f = Fixture::new().await;
    for host in [
        "127.0.0.1.evil.example",
        "127.attacker.example",
        "127.example.com",
        "localhost.evil.example",
    ] {
        let message = f.pair_error(&format!("http://{host}"), CODE).await;
        assert!(message.contains("https"), "{host}: {message}");
    }
}

#[tokio::test]
async fn refuses_plain_http_to_loopback_spelled_in_a_form_only_a_parser_normalises() {
    let f = Fixture::new().await;
    // Each of these reaches 127.0.0.1 or localhost once a URL parser has normalised it, but none
    // is a literal loopback address as typed, and the stored address is the typed one.
    for host in [
        "0x7f.0.0.1",
        "0177.0.0.1",
        "0x7f000001",
        "%6Cocalhost",
        "ｌｏｃａｌｈｏｓｔ",
    ] {
        let message = f.pair_error(&format!("http://{host}:1"), CODE).await;
        assert!(message.contains("requires https"), "{host}: {message}");
    }
}

#[tokio::test]
async fn still_allows_plain_http_to_the_addresses_that_are_actually_loopback() {
    let f = Fixture::new().await;
    // Port 1 has no listener, so the failure is a refused connection rather than a scheme
    // refusal, which is what proves the scheme check passed.
    for host in [
        "127.0.0.1",
        "127.0.0.2",
        "127.1",
        "[::1]",
        "localhost",
        "LOCALHOST",
        "user@127.0.0.1",
    ] {
        let message = f.pair_error(&format!("http://{host}:1"), CODE).await;
        assert!(
            !message.contains("requires https"),
            "{host} must pass the scheme check: {message}"
        );
    }
}

#[tokio::test]
async fn refuses_an_address_with_no_scheme() {
    let f = Fixture::new().await;
    let message = f.pair_error("fenpos.example.com", CODE).await;
    assert!(message.contains("scheme"), "{message}");
}

#[tokio::test]
async fn refuses_an_empty_address() {
    let f = Fixture::new().await;
    let message = f.pair_error("  ", CODE).await;
    assert!(message.contains("server address is required"), "{message}");
}

#[tokio::test]
async fn refuses_an_empty_code_without_calling_the_server() {
    let f = Fixture::new().await;
    let message = f.pair_error(&f.base_url(), " ").await;
    assert!(message.contains("pairing code is required"), "{message}");
    assert!(f.server.last_request().is_none());
}

#[tokio::test]
async fn refuses_an_address_carrying_a_control_character_without_echoing_it() {
    let f = Fixture::new().await;
    let url = format!("{}\n:{}", "http://127.0.0.1", f.server.port());
    let message = f.pair_error(&url, CODE).await;
    assert!(message.contains("is not a valid address"), "{message}");
    assert!(!message.contains('\n'), "{message}");
    assert!(f.server.last_request().is_none());
}

#[tokio::test]
async fn refuses_a_certificate_no_trust_store_vouches_for() {
    let f = Fixture::new().await;
    let port = start_untrusted_tls_server();
    let message = f
        .pair_error(&format!("https://127.0.0.1:{port}"), CODE)
        .await;
    assert!(
        message.contains("the server's certificate was not trusted"),
        "{message}"
    );
    assert!(message.contains("system trust store"), "{message}");
    assert!(!message.contains("Java"), "{message}");
}

#[tokio::test]
async fn reports_a_tls_failure_when_the_server_does_not_speak_tls() {
    let f = Fixture::new().await;
    // The fake answers in plain HTTP, never with a TLS record.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            // Read the client hello first and keep the socket open until the client gives up,
            // so the client sees the bytes rather than a reset.
            let mut hello = [0u8; 4096];
            let _ = stream.read(&mut hello);
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
            let _ = stream.read(&mut hello);
        }
    });
    let message = f
        .pair_error(&format!("https://127.0.0.1:{port}"), CODE)
        .await;
    assert!(message.contains("system trust store"), "{message}");
}

#[tokio::test]
async fn reports_a_refused_connection_in_terms_the_operator_can_act_on() {
    let f = Fixture::new().await;
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let message = f
        .pair_error(&format!("http://127.0.0.1:{port}"), CODE)
        .await;
    assert!(
        message.contains(&format!("Could not reach http://127.0.0.1:{port}/api/pair")),
        "{message}"
    );
    assert!(
        message.contains(
            "the connection was refused; check the address and that the server is running"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn reports_a_host_name_that_does_not_resolve() {
    let f = Fixture::new().await;
    let message = f
        .pair_error("https://fenpos-pairing-test.invalid", CODE)
        .await;
    assert!(
        message.contains("the host name could not be resolved"),
        "{message}"
    );
}

// ---------------------------------------------------------------------------------------------
// Redemption
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn sends_the_code_the_protocol_version_and_its_own_description() {
    let f = Fixture::new().await;
    f.respond_with_grant();

    f.pairing
        .pair(&f.base_url(), "  AG7K-2M9P  ")
        .await
        .unwrap();

    let request = f.server.last_request().unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/pair");
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(
        request.header("user-agent"),
        Some("FenPOS-Agent/1.0.0-test")
    );
    let sent: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(sent["code"], "AG7K-2M9P");
    assert_eq!(sent["protocolVersion"], 4);
    assert_eq!(sent["agentVersion"], "1.0.0-test");
    assert_eq!(sent["platform"], "TestOS x64");
    assert_eq!(sent["hostname"], "test-host");
}

#[tokio::test]
async fn persists_the_credential_as_part_of_pairing() {
    let f = Fixture::new().await;
    f.respond_with_grant();

    f.pairing.pair(&f.base_url(), CODE).await.unwrap();

    let stored = f.store.identity().unwrap();
    assert_eq!(stored.agent_id, "agent-1");
    assert_eq!(stored.token, "secret-token");

    let reopened = IdentityStore::open(f._dir.path()).unwrap();
    assert_eq!(reopened.identity().unwrap().token, "secret-token");
}

#[tokio::test]
async fn stores_the_address_without_a_trailing_slash() {
    let f = Fixture::new().await;
    f.respond_with_grant();

    let identity = f
        .pairing
        .pair(&format!("{}/", f.base_url()), CODE)
        .await
        .unwrap();

    assert_eq!(identity.server_url, f.base_url());
}

#[tokio::test]
async fn reports_a_refused_code_in_terms_the_operator_can_act_on() {
    let f = Fixture::new().await;
    f.server.respond(
        401,
        r#"{"error":"invalid_key","message":"That pairing code is not valid."}"#,
    );

    let message = f.pair_error(&f.base_url(), "WRONG-CODE").await;

    assert!(message.contains("mistyped"), "{message}");
    assert!(message.contains("expired"), "{message}");
    assert!(!message.contains("WRONG-CODE"), "{message}");
}

#[tokio::test]
async fn escapes_control_characters_and_braces_in_the_servers_error_message() {
    let f = Fixture::new().await;
    f.server.respond(400, r#"{"message":"forged\nline {RED}"}"#);

    let message = f.pair_default_error().await;

    assert!(message.contains(&safe("forged line {RED}")), "{message}");
    assert!(!message.contains('\n'), "{message}");
}

#[tokio::test]
async fn reports_rate_limiting_separately_from_a_refusal() {
    let f = Fixture::new().await;
    f.server.respond(429, r#"{"error":"rate_limited"}"#);

    let message = f.pair_default_error().await;

    assert!(message.contains("rate limiting"), "{message}");
}

#[tokio::test]
async fn quotes_an_error_body_that_is_not_the_servers_json() {
    let f = Fixture::new().await;
    f.server.respond(
        502,
        "<html><head><title>502 Bad Gateway</title></head>\n\
         <body><center><h1>502 Bad Gateway</h1></center><hr><center>nginx</center></body></html>",
    );

    let message = f.pair_default_error().await;

    assert!(message.contains("502"), "{message}");
    assert!(message.contains("nginx"), "{message}");
    assert!(!message.contains('\n'), "{message}");
}

#[tokio::test]
async fn trims_a_long_error_body_rather_than_printing_the_whole_page() {
    let f = Fixture::new().await;
    f.server.respond(503, "x".repeat(5_000));

    let message = f.pair_default_error().await;

    assert!(
        message.encode_utf16().count() < 400,
        "message was {}",
        message.len()
    );
    assert!(message.ends_with('…'), "{message}");
}

#[tokio::test]
async fn does_not_follow_a_redirect_to_another_origin() {
    let f = Fixture::new().await;
    f.server
        .respond_with_redirect(307, "https://elsewhere.invalid/api/pair");

    let message = f.pair_default_error().await;

    assert!(message.contains("307"), "{message}");
}

#[tokio::test]
async fn does_not_follow_a_302_even_to_a_host_that_would_answer() {
    let f = Fixture::new().await;
    let elsewhere = FakePairServer::start().await;
    elsewhere.respond_with_grant("agent-1", "Kitchen agent", "secret-token");
    f.server
        .respond_with_redirect(302, &format!("{}/api/pair", elsewhere.base_url()));

    let message = f.pair_default_error().await;

    assert!(message.contains("302"), "{message}");
    assert!(elsewhere.requests().is_empty());
    assert!(f.store.identity().is_none());
}

#[tokio::test]
async fn refuses_a_server_on_a_different_protocol_version() {
    let f = Fixture::new().await;
    f.server.respond(
        200,
        r#"{"agentId":"a1","agentName":"n","token":"t","protocolVersion":99}"#,
    );

    let message = f.pair_default_error().await;

    assert!(message.contains("99"), "{message}");
    assert!(message.contains("Update the agent"), "{message}");
    assert!(f.store.identity().is_none());
}

#[tokio::test]
async fn refuses_a_reply_that_is_missing_the_credential() {
    let f = Fixture::new().await;
    f.server.respond(200, r#"{"agentId":"a1","agentName":"n"}"#);

    let message = f.pair_default_error().await;

    assert!(message.contains("missing the credential"), "{message}");
}

#[tokio::test]
async fn refuses_a_reply_that_is_not_json() {
    let f = Fixture::new().await;
    f.server.respond(200, "<html>not a fenpos server</html>");

    let message = f.pair_default_error().await;

    assert!(message.contains("FenPOS server"), "{message}");
}

#[tokio::test]
async fn refuses_a_reply_larger_than_the_cap_without_buffering_it() {
    let f = Fixture::new().await;
    f.server.respond(200, "A".repeat(4 * 1024 * 1024));

    let message = f.pair_default_error().await;

    assert!(message.contains("implausibly large"), "{message}");
}

#[tokio::test]
async fn reads_a_reply_of_exactly_the_cap_and_refuses_one_byte_more() {
    let f = Fixture::new().await;
    let grant = r#"{"agentId":"agent-1","agentName":"Kitchen agent","token":"secret-token","protocolVersion":4}"#;
    let padded = |len: usize| format!("{grant}{}", " ".repeat(len - grant.len()));

    f.server.respond(200, padded(8192));
    let identity = f.pairing.pair(&f.base_url(), CODE).await.unwrap();
    assert_eq!(identity.agent_name, "Kitchen agent");

    f.pairing.unpair().unwrap();
    f.server.respond(200, padded(8193));
    let message = f.pair_default_error().await;
    assert!(message.contains("implausibly large"), "{message}");
}

#[tokio::test]
async fn refuses_a_token_that_could_not_go_in_a_header() {
    let f = Fixture::new().await;
    let tokens = [
        "abc\r\ndef".to_string(),
        "abc def".to_string(),
        "abc\u{0000}".to_string(),
        "abc/def".to_string(),
        "abc+def=".to_string(),
        String::new(),
        "t".repeat(129),
    ];
    let expected = [
        "base64url",
        "base64url",
        "base64url",
        "base64url",
        "base64url",
        "missing the credential",
        "is plausible",
    ];

    for (token, fragment) in tokens.iter().zip(expected) {
        f.server.respond_with_grant("agent-1", "Kitchen", token);
        let message = f.pair_default_error().await;
        assert!(message.contains(fragment), "{token:?}: {message}");
        if !token.is_empty() {
            assert!(!message.contains(token.as_str()), "{token:?}: {message}");
        }
    }
    assert!(f.store.identity().is_none());
}

#[tokio::test]
async fn accepts_a_token_of_exactly_the_longest_plausible_length() {
    let f = Fixture::new().await;
    f.server
        .respond_with_grant("agent-1", "Kitchen", &"t".repeat(128));

    let identity = f.pairing.pair(&f.base_url(), CODE).await.unwrap();

    assert_eq!(identity.token.len(), 128);
}

#[tokio::test]
async fn refuses_a_grant_whose_identifiers_are_outside_their_bounds() {
    let f = Fixture::new().await;

    f.server
        .respond_with_grant(&"a".repeat(65), "Kitchen", "abc");
    let oversized_id = f.pair_default_error().await;
    assert!(oversized_id.contains("'agentId'"), "{oversized_id}");
    assert!(oversized_id.contains("of 65 characters"), "{oversized_id}");

    f.server
        .respond_with_grant("agent-1", &"n".repeat(129), "abc");
    let oversized_name = f.pair_default_error().await;
    assert!(oversized_name.contains("'agentName'"), "{oversized_name}");
}

#[tokio::test]
async fn measures_identifier_bounds_in_utf16_code_units() {
    let f = Fixture::new().await;
    // 64 characters, but 128 UTF-16 code units, because each one is a surrogate pair.
    f.server
        .respond_with_grant(&"😀".repeat(64), "Kitchen", "abc");
    let message = f.pair_default_error().await;
    assert!(message.contains("of 128 characters"), "{message}");
}

#[tokio::test]
async fn accepts_the_token_the_server_actually_issues() {
    let f = Fixture::new().await;
    f.server.respond_with_grant(
        "agent-1",
        "Kitchen",
        "dGhpcy1pcy1hLWJhc2U2NHVybC10b2tlbi1zYW1wbGUtb2s",
    );

    let identity = f.pairing.pair(&f.base_url(), CODE).await.unwrap();

    assert_eq!(identity.agent_name, "Kitchen");
}

#[tokio::test]
async fn never_puts_the_code_or_the_token_in_an_error() {
    let f = Fixture::new().await;
    let replies: [(u16, String); 4] = [
        (401, r#"{"error":"invalid_key"}"#.to_string()),
        (
            200,
            r#"{"agentId":"a1","agentName":"n","token":"secret-token","protocolVersion":99}"#
                .to_string(),
        ),
        (
            200,
            r#"{"agentId":"a1","agentName":"n","token":"secret token"}"#.to_string(),
        ),
        (500, String::new()),
    ];
    for (status, body) in replies {
        f.server.respond(status, body.clone());
        let error = f.pairing.pair(&f.base_url(), CODE).await.unwrap_err();
        let text = format!("{error} {error:?}");
        assert!(!text.contains(CODE), "{body}: {text}");
        assert!(!text.contains("secret"), "{body}: {text}");
    }
}

#[test]
fn a_grant_never_renders_its_token() {
    let grant = PairingGrant {
        agent_id: "agent-1".to_string(),
        agent_name: "Kitchen".to_string(),
        token: "secret-token".to_string(),
    };
    let rendered = format!("{grant:?}");
    assert!(!rendered.contains("secret-token"), "{rendered}");
    assert!(rendered.contains("agent-1"), "{rendered}");
}

// ---------------------------------------------------------------------------------------------
// Unpairing
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn unpairing_clears_the_stored_credential() {
    let f = Fixture::new().await;
    f.respond_with_grant();
    f.pairing.pair(&f.base_url(), CODE).await.unwrap();

    let cleared = f.pairing.unpair().unwrap();

    assert!(cleared);
    assert!(f.store.identity().is_none());
}

#[tokio::test]
async fn unpairing_when_not_paired_reports_nothing_to_clear() {
    let f = Fixture::new().await;
    assert!(!f.pairing.unpair().unwrap());
}

// ---------------------------------------------------------------------------------------------
// Environment bootstrap
// ---------------------------------------------------------------------------------------------

/// Console lines from every test in this binary. Shared because the sink is process wide, so a
/// test only ever asserts on lines its own values make unique, or on what no line may contain.
fn console() -> Arc<Mutex<Vec<String>>> {
    static LINES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    LINES
        .get_or_init(|| {
            let lines = Arc::new(Mutex::new(Vec::new()));
            let sink = lines.clone();
            fenpos_agent::logging::set_console_sink(Box::new(move |line| {
                sink.lock().unwrap().push(line.to_string());
            }));
            lines
        })
        .clone()
}

fn logged(fragment: &str) -> bool {
    console()
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.contains(fragment))
}

#[tokio::test]
async fn pairs_from_the_environment_on_first_boot() {
    let lines = console();
    let f = Fixture::new().await;
    f.server
        .respond_with_grant("agent-1", "Env first boot agent", "secret-token");

    let name = resolve(
        &[("FENPOS_SERVER", &f.base_url()), ("FENPOS_PAIR_CODE", CODE)],
        &f.pairing,
    )
    .await;

    assert_eq!(name.as_deref(), Some("Env first boot agent"));
    assert!(logged(&format!(
        "Paired as 'Env first boot agent' to {}",
        f.base_url()
    )));
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .all(|line| !line.contains("secret-token") && !line.contains(CODE)),
        "a console line carried the token or the code"
    );
}

#[tokio::test]
async fn ignores_the_code_once_already_paired() {
    console();
    let f = Fixture::new().await;
    f.server
        .respond_with_grant("agent-1", "Already paired agent", "secret-token");
    f.pairing.pair(&f.base_url(), CODE).await.unwrap();
    f.server.clear_requests();

    let name = resolve(
        &[
            ("FENPOS_SERVER", &f.base_url()),
            ("FENPOS_PAIR_CODE", "A-DIFFERENT-CODE"),
        ],
        &f.pairing,
    )
    .await;

    assert_eq!(name.as_deref(), Some("Already paired agent"));
    assert!(f.server.requests().is_empty());
    assert!(logged(
        "Already paired as 'Already paired agent'; ignoring FENPOS_PAIR_CODE. Run 'unpair' first to pair with a different server."
    ));
}

#[tokio::test]
async fn keeps_the_stored_identity_when_the_environment_names_another_server() {
    let f = Fixture::new().await;
    f.respond_with_grant();
    f.pairing.pair(&f.base_url(), CODE).await.unwrap();
    let other = FakePairServer::start().await;
    other.respond_with_grant("agent-2", "Other", "other-token");

    let name = resolve(
        &[
            ("FENPOS_SERVER", &other.base_url()),
            ("FENPOS_PAIR_CODE", "A-DIFFERENT-CODE"),
        ],
        &f.pairing,
    )
    .await;

    assert_eq!(name.as_deref(), Some("Kitchen agent"));
    assert!(other.requests().is_empty());
    assert_eq!(f.store.identity().unwrap().server_url, f.base_url());
}

#[tokio::test]
async fn idles_when_there_is_neither_an_identity_nor_a_code() {
    console();
    let f = Fixture::new().await;
    assert!(resolve(&[], &f.pairing).await.is_none());
    assert!(logged(
        "Not paired, and no pairing details in the environment. Set FENPOS_SERVER and FENPOS_PAIR_CODE and restart, or run 'pair <server-url> <code>' on this console. Generate a code in the panel under Agents."
    ));
}

#[tokio::test]
async fn idles_when_only_one_of_the_two_variables_is_set() {
    let f = Fixture::new().await;
    f.respond_with_grant();
    assert!(
        resolve(&[("FENPOS_SERVER", &f.base_url())], &f.pairing)
            .await
            .is_none()
    );
    assert!(
        resolve(&[("FENPOS_PAIR_CODE", CODE)], &f.pairing)
            .await
            .is_none()
    );
    assert!(f.server.requests().is_empty());
}

#[tokio::test]
async fn treats_a_blank_variable_as_absent() {
    let f = Fixture::new().await;
    assert!(
        resolve(
            &[("FENPOS_SERVER", "   "), ("FENPOS_PAIR_CODE", "   ")],
            &f.pairing
        )
        .await
        .is_none()
    );
}

#[tokio::test]
async fn does_not_stop_the_agent_when_the_code_is_refused() {
    console();
    let f = Fixture::new().await;
    f.server.respond(401, r#"{"error":"invalid_key"}"#);

    let name = resolve(
        &[
            ("FENPOS_SERVER", &f.base_url()),
            ("FENPOS_PAIR_CODE", "EXPIRED"),
        ],
        &f.pairing,
    )
    .await;

    assert!(name.is_none());
    assert!(logged(
        "Pairing from the environment failed: That pairing code was not accepted."
    ));
}

// ---------------------------------------------------------------------------------------------
// Agent description
// ---------------------------------------------------------------------------------------------

#[test]
fn the_user_agent_names_the_product_and_its_version() {
    assert_eq!(info().user_agent(), "FenPOS-Agent/1.0.0-test");
}

#[test]
fn detect_takes_the_hostname_from_the_environment_first() {
    let detected =
        AgentInfo::detect_with(&|name| (name == "HOSTNAME").then(|| "box-7".to_string()));
    assert_eq!(detected.hostname, "box-7");
    assert_eq!(detected.agent_version, fenpos_agent::VERSION);
}

#[test]
fn detect_falls_back_to_the_machine_name_when_the_variable_is_blank() {
    let detected = AgentInfo::detect_with(&|name| (name == "HOSTNAME").then(|| "  ".to_string()));
    assert!(!detected.hostname.trim().is_empty());
    assert_ne!(detected.hostname, "  ");
    assert_eq!(detected, AgentInfo::detect_with(&|_| None));
}

#[test]
fn detect_describes_the_platform_as_capitalised_os_then_architecture() {
    let detected = AgentInfo::detect_with(&|_| None);
    let (os, arch) = detected.platform.split_once(' ').unwrap();
    assert_eq!(arch, std::env::consts::ARCH);
    assert_eq!(os.to_lowercase(), std::env::consts::OS);
    assert!(os.chars().next().unwrap().is_uppercase(), "{os}");
    if cfg!(target_os = "linux") {
        assert_eq!(os, "Linux");
    }
    if cfg!(windows) {
        assert_eq!(os, "Windows");
    }
}
