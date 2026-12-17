//! The plain-transport rule for a server address: `http` and `ws` are acceptable only when the
//! address names a loopback host, judged on the host exactly as it was typed.

use crate::util::addresses::is_loopback;
use url::{Host, Url};

/// The host of an absolute address as typed, the way a strict URI parser reads it: the text after
/// `scheme://`, up to the first `/`, `?` or `#`, without any `userinfo@` and without a `:port`. A
/// bracketed IPv6 literal keeps its brackets.
///
/// Returns `None` when the address has no such host, or when the authority is ambiguous (more
/// than one `@`, or something other than digits after the port colon).
pub fn typed_host(address: &str) -> Option<&str> {
    let (scheme, rest) = address.split_once("://")?;
    let mut scheme_chars = scheme.chars();
    if !scheme_chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        || !scheme_chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }

    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host_and_port = match authority.split_once('@') {
        Some((_, after)) if after.contains('@') => return None,
        Some((_, after)) => after,
        None => authority,
    };

    let (host, port) = if host_and_port.starts_with('[') {
        let end = host_and_port.find(']')?;
        host_and_port.split_at(end + 1)
    } else {
        host_and_port.split_at(host_and_port.find(':').unwrap_or(host_and_port.len()))
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit()));
    if host.is_empty() || !port_ok {
        return None;
    }
    Some(host)
}

/// Whether plain, unencrypted transport to `address` is acceptable.
///
/// The host as typed must be a literal loopback address (see [`is_loopback`]), so hex, octal,
/// percent-encoded and fullwidth spellings that a URL parser would quietly normalise to
/// `127.0.0.1` or `localhost` are refused. The host the URL parser produces, which is where a
/// connection actually goes, must be loopback too, so the two readings cannot disagree about the
/// destination.
pub fn is_loopback_url(address: &str) -> bool {
    let Some(typed) = typed_host(address) else {
        return false;
    };
    if !is_loopback(typed) {
        return false;
    }
    match Url::parse(address).ok().as_ref().and_then(Url::host) {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}
