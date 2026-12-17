//! Redeems a pairing code for this agent's long-lived credential.
//!
//! Transport security is not negotiable here. The reply to this one request carries the token
//! that authorises every future connection, so in cleartext it is readable by anyone on the path.
//! Two rules follow, and neither has an override:
//!
//! - Plain `http` is refused before a socket is opened, unless the host as typed is a literal
//!   loopback address that cannot leave the machine.
//! - Certificates are validated against the operating system's trust store, or against the file
//!   or directory named by `SSL_CERT_FILE` or `SSL_CERT_DIR` when either is set, which replaces
//!   the system store rather than adding to it. There is no flag, setting or environment variable
//!   that turns validation off. An operator with a private CA installs it on the host, which is a
//!   deliberate act with a record of itself.

use crate::link::agent_info::AgentInfo;
use crate::link::frames::PROTOCOL_VERSION;
use crate::net::tls::UNTRUSTED_HINT;
use crate::pair::PairingError;
use crate::util::server_url::is_loopback_url;
use crate::util::text::{is_blank, safe, strip, trim_controls};
use crate::util::utf16;
use serde_json::{Map, Value, json};
use std::error::Error;
use std::fmt;
use std::io;
use std::time::Duration;
use url::Url;

/// Path the server exposes for redemption.
const PAIR_PATH: &str = "/api/pair";

/// How long to wait for the connection, and then for the whole exchange.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Largest response body read. The reply is four short strings.
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024;

/// Longest identifier accepted from a grant. Mirrors the server's id schema.
const MAX_GRANT_ID_CHARS: usize = 64;

/// Longest agent name accepted from a grant. Mirrors the server's agent name schema.
const MAX_GRANT_NAME_CHARS: usize = 128;

/// Longest token accepted. The server mints 32 random bytes as base64url, 43 characters, so this
/// is three times what it issues today and still far short of anything implausible.
const MAX_TOKEN_CHARS: usize = 128;

/// Longest error body quoted back into a failure message.
const BODY_EXCERPT: usize = 200;

/// What the server hands back when a pairing code is redeemed.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingGrant {
    pub agent_id: String,
    pub agent_name: String,
    /// The long-lived bearer credential. The server keeps only its hash.
    pub token: String,
}

/// Written by hand because a grant reaching a log line would put the credential on disk.
impl fmt::Debug for PairingGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingGrant")
            .field("agent_id", &self.agent_id)
            .field("agent_name", &self.agent_name)
            .field("token", &"<redacted>")
            .finish()
    }
}

pub struct PairingClient {
    /// Building the client can only fail on a broken trust store. That is reported when pairing is
    /// attempted, where the operator sees it, instead of stopping the agent at startup.
    http: Result<reqwest::Client, String>,
}

impl Default for PairingClient {
    fn default() -> PairingClient {
        PairingClient::new()
    }
}

impl PairingClient {
    pub fn new() -> PairingClient {
        let http = crate::net::tls::client_config().and_then(|tls| {
            reqwest::Client::builder()
                .use_preconfigured_tls(tls)
                // HTTP/1.1 outright. A request asking to upgrade to HTTP/2 over plain http is
                // handed to the server's upgrade listener instead of its request handler, so the
                // pairing POST would never reach the route.
                .http1_only()
                // A redirect on this request could move the credential exchange to a host the
                // operator never named.
                .redirect(reqwest::redirect::Policy::none())
                // A proxy taken from the environment would carry a loopback pairing across the
                // network in cleartext, which is the one thing the loopback exception relies on
                // not happening.
                .no_proxy()
                .connect_timeout(TIMEOUT)
                .timeout(TIMEOUT)
                .build()
                .map_err(|e| describe(&e))
        });
        PairingClient { http }
    }

    /// Exchanges a pairing code for a credential.
    ///
    /// `server_url` is the server's base URL as the operator typed it. `info` is how this agent
    /// describes itself, recorded by the server for display.
    pub async fn redeem(
        &self,
        server_url: &str,
        code: &str,
        info: &AgentInfo,
    ) -> Result<PairingGrant, PairingError> {
        let endpoint = endpoint_for(server_url)?;
        let body = request_body(code, info)?;
        let http = self
            .http
            .as_ref()
            .map_err(|reason| PairingError::new(format!("Could not reach {endpoint}: {reason}")))?;

        let response = http
            .post(endpoint.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::USER_AGENT, info.user_agent())
            .body(body)
            .send()
            .await
            .map_err(|e| {
                PairingError::caused_by(format!("Could not reach {endpoint}: {}", describe(&e)), e)
            })?;

        let status = response.status().as_u16();
        let body = read_bounded_body(response).await?;
        read_grant(status, &body)
    }
}

/// Strips surrounding whitespace and any trailing slash, so the stored URL is a stable base.
pub(crate) fn normalise(server_url: &str) -> &str {
    trim_controls(server_url).trim_end_matches('/')
}

/// Reads at most [`MAX_RESPONSE_BYTES`] of the reply, and one byte more so that an oversized one
/// can be told apart from a full one.
///
/// Bounded as it is read rather than after, so the endpoint on the other end never chooses how
/// much this process allocates.
async fn read_bounded_body(mut response: reqwest::Response) -> Result<String, PairingError> {
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let room = MAX_RESPONSE_BYTES + 1 - bytes.len();
                bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if bytes.len() > MAX_RESPONSE_BYTES {
                    return Err(PairingError::new(
                        "The server's reply was implausibly large; check that the address points at a FenPOS server",
                    ));
                }
            }
            Ok(None) => break,
            Err(e) => {
                return Err(PairingError::caused_by(
                    format!("Could not read the server's reply: {}", describe(&e)),
                    e,
                ));
            }
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Builds and checks the redemption endpoint.
///
/// The scheme check lives here rather than at a call site so every route into pairing inherits
/// it.
fn endpoint_for(server_url: &str) -> Result<Url, PairingError> {
    if is_blank(server_url) {
        return Err(PairingError::new(
            "A server address is required, for example https://fenpos.example.com",
        ));
    }
    let invalid = || PairingError::new(format!("'{}' is not a valid address", safe(server_url)));
    let incomplete = || {
        PairingError::new(format!(
            "'{}' is not a complete address; include the scheme, for example https://fenpos.example.com",
            safe(server_url)
        ))
    };

    let trimmed = normalise(server_url);
    // The URL parser would quietly drop a tab or a line break and accept characters an address
    // never carries. Refusing them keeps the stored address exactly what was checked, and keeps
    // it safe to log.
    if !is_plain_address(trimmed) {
        return Err(invalid());
    }

    let base = match Url::parse(trimmed) {
        Ok(base) => base,
        Err(url::ParseError::RelativeUrlWithoutBase) => return Err(incomplete()),
        Err(_) => return Err(invalid()),
    };
    let scheme = base.scheme().to_ascii_lowercase();
    if base.host_str().is_none_or(str::is_empty) {
        return Err(incomplete());
    }
    // Judged on the host as typed, which is what gets stored, rather than on the parser's
    // normalised host, which would turn hex, octal and encoded spellings into 127.0.0.1.
    if scheme != "https" && !is_loopback_url(trimmed) {
        return Err(PairingError::new(format!(
            "Pairing requires https. The reply to this request carries this agent's credential, and over {scheme} anyone on the network path could read it."
        )));
    }

    let endpoint = Url::parse(&format!("{trimmed}{PAIR_PATH}")).map_err(|_| invalid())?;
    // Appending the path cannot move the host, but the check above is only worth anything if
    // the request goes exactly where it looked.
    if endpoint.scheme() != base.scheme() || endpoint.host_str() != base.host_str() {
        return Err(invalid());
    }
    Ok(endpoint)
}

/// Whether every character could appear in a URI as typed: no control or space characters, none
/// of the ASCII characters a URI never carries unescaped, and every `%` starting an escape.
fn is_plain_address(value: &str) -> bool {
    let bytes = value.as_bytes();
    for (i, ch) in value.char_indices() {
        let space = matches!(
            ch,
            ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
        );
        if ch.is_control() || space || "\"<>\\^`{|}".contains(ch) {
            return false;
        }
        if ch == '%'
            && !(bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
                && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit))
        {
            return false;
        }
    }
    true
}

fn request_body(code: &str, info: &AgentInfo) -> Result<String, PairingError> {
    if is_blank(code) {
        return Err(PairingError::new(
            "A pairing code is required; generate one in the panel under Agents",
        ));
    }
    Ok(json!({
        "code": trim_controls(code),
        "protocolVersion": PROTOCOL_VERSION,
        "agentVersion": info.agent_version,
        "platform": info.platform,
        "hostname": info.hostname,
    })
    .to_string())
}

/// Turns a response into a grant, or into a message the operator can act on.
///
/// The server answers every refusal identically on purpose, so the endpoint cannot tell a wrong
/// code from an expired one. That is reflected back honestly: the message lists what would
/// explain it instead of asserting a reason it was not told.
fn read_grant(status: u16, body: &str) -> Result<PairingGrant, PairingError> {
    if status == 401 {
        return Err(PairingError::new(
            "That pairing code was not accepted. It may be mistyped, expired, or already used — generate a new one in the panel under Agents.",
        ));
    }
    if status == 429 {
        return Err(PairingError::new(
            "The server is rate limiting pairing attempts. Wait a minute and try again.",
        ));
    }
    if status != 200 {
        return Err(PairingError::new(format!(
            "The server refused the pairing request with HTTP {status}{}",
            server_message(body)
        )));
    }

    // An empty document reads as no value at all, which is not an object.
    if is_blank(body) {
        return Err(not_an_object());
    }
    let json = match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(json)) => json,
        Ok(_) => return Err(not_an_object()),
        Err(e) => {
            return Err(PairingError::caused_by(
                "The server's reply was not valid JSON; check that the address points at a FenPOS server",
                e,
            ));
        }
    };

    let agent_id = bounded(&json, "agentId", MAX_GRANT_ID_CHARS)?;
    let agent_name = bounded(&json, "agentName", MAX_GRANT_NAME_CHARS)?;
    let token = bounded(&json, "token", MAX_TOKEN_CHARS)?;
    // The token goes into an Authorization header on every connection for the life of this agent.
    // One that cannot be presented would be stored anyway and retried forever, while a fresh
    // pairing code is ignored because an identity exists.
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(PairingError::new(
            "The server's reply carried a credential this agent cannot present: a token must be base64url. Check that the address points at a FenPOS server.",
        ));
    }

    if let Some(version) = protocol_version(json.get("protocolVersion"))
        && version != PROTOCOL_VERSION.to_string()
    {
        return Err(PairingError::new(format!(
            "This server speaks link protocol {version}; this agent speaks {PROTOCOL_VERSION}. Update the agent."
        )));
    }

    Ok(PairingGrant {
        agent_id: agent_id.to_string(),
        agent_name: agent_name.to_string(),
        token: token.to_string(),
    })
}

fn not_an_object() -> PairingError {
    PairingError::new(
        "The server's reply was not a JSON object; check that the address points at a FenPOS server",
    )
}

/// The reply's protocol version as the integer it names, rendered for comparison and for the
/// message. Absent, null and structured values are not a version claim and are ignored. A
/// fractional number counts as its whole part.
fn protocol_version(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Number(n) => Some(match n.as_i64() {
            Some(whole) => whole.to_string(),
            None => match n.as_f64() {
                Some(f) => format!("{}", f.trunc()),
                None => safe(&summarise(&n.to_string())),
            },
        }),
        Value::String(s) => Some(match s.parse::<i32>() {
            Ok(whole) => whole.to_string(),
            Err(_) => safe(&summarise(s)),
        }),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Extracts the server's own explanation from an error body.
///
/// A body that is not the server's JSON is usually a proxy answering in its place, and its text
/// is the only thing that says so, so it is quoted, trimmed to one line's worth. Both the
/// `message` field and a raw body are as untrusted as each other, since this endpoint answers
/// before the code is checked, and both are escaped before they reach a terminal.
fn server_message(body: &str) -> String {
    if let Ok(Value::Object(json)) = serde_json::from_str::<Value>(body)
        && let Some(message) = string(&json, "message")
    {
        return format!(": {}", safe(&summarise(message)));
    }
    if is_blank(body) {
        String::new()
    } else {
        format!(": {}", safe(&summarise(body)))
    }
}

/// Flattens a body to one line and caps it, so a whole HTML page cannot become the message.
fn summarise(body: &str) -> String {
    let mut flattened = String::with_capacity(body.len());
    let mut in_space = false;
    for ch in strip(body).chars() {
        if matches!(ch, ' ' | '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r') {
            if !in_space {
                flattened.push(' ');
            }
            in_space = true;
        } else {
            flattened.push(ch);
            in_space = false;
        }
    }
    if utf16::len(&flattened) <= BODY_EXCERPT {
        return flattened;
    }
    let mut excerpt = String::new();
    let mut units = 0;
    for ch in flattened.chars() {
        units += ch.len_utf16();
        if units > BODY_EXCERPT {
            break;
        }
        excerpt.push(ch);
    }
    excerpt.push('…');
    excerpt
}

/// Reads a required string from a grant, refusing an absent, blank or over-long one. The value
/// itself never appears in the message.
fn bounded<'a>(
    json: &'a Map<String, Value>,
    field: &str,
    max: usize,
) -> Result<&'a str, PairingError> {
    let Some(value) = string(json, field) else {
        return Err(PairingError::new(
            "The server's reply was missing the credential",
        ));
    };
    let len = utf16::len(value);
    if len > max {
        return Err(PairingError::new(format!(
            "The server's reply carried a '{field}' of {len} characters, and at most {max} is plausible; check that the address points at a FenPOS server"
        )));
    }
    Ok(value)
}

fn string<'a>(json: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    match json.get(field) {
        Some(Value::String(value)) if !is_blank(value) => Some(value),
        _ => None,
    }
}

/// Describes a transport failure in terms of what the operator should check.
///
/// The kind of failure carries the diagnosis: a certificate problem is a different action from a
/// name that does not resolve, and the error's own text often does not say which.
fn describe(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        return "the server did not answer in time".to_string();
    }
    let chain = causes(err);
    if let Some(tls) = chain
        .iter()
        .find_map(|cause| cause.downcast_ref::<rustls::Error>())
    {
        return format!("{tls}{UNTRUSTED_HINT}");
    }
    if chain.iter().any(|cause| cause.to_string() == "dns error") {
        return "the host name could not be resolved".to_string();
    }
    if chain.iter().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io| io.kind() == io::ErrorKind::ConnectionRefused)
    }) {
        return "the connection was refused; check the address and that the server is running"
            .to_string();
    }
    chain
        .iter()
        .rev()
        .map(|cause| cause.to_string())
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown error".to_string())
}

/// The error and every cause beneath it, looking inside I/O errors too: an I/O error that wraps
/// another error reports only that error's causes as its source, skipping the error itself.
fn causes<'a>(err: &'a (dyn Error + 'static)) -> Vec<&'a (dyn Error + 'static)> {
    let mut chain = Vec::new();
    let mut next = Some(err);
    while let Some(cause) = next {
        if chain.len() >= 32 {
            break;
        }
        chain.push(cause);
        next = match cause
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
        {
            Some(inner) => Some(inner),
            None => cause.source(),
        };
    }
    chain
}
