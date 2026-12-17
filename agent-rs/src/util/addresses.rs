use std::net::{IpAddr, Ipv4Addr};

/// Whether a host names this machine.
///
/// Decided on a parsed literal address, never on a prefix and never through DNS, so a
/// registrable name such as `127.0.0.1.evil.example` cannot pass and a rebinding answer
/// cannot change the verdict. Plain HTTP is only acceptable where this is true.
pub fn is_loopback(host: &str) -> bool {
    let bare = if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        &host[1..host.len() - 1]
    } else {
        host
    };
    if bare.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if !is_numeric_address(bare) {
        return false;
    }
    if bare.contains(':') {
        return bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    }
    parse_ipv4_shorthand(bare).is_some_and(|ip| ip.is_loopback())
}

/// A colon can only appear in an IPv6 literal, otherwise every character is a digit or a dot.
fn is_numeric_address(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    host.contains(':') || host.bytes().all(|b| b == b'.' || b.is_ascii_digit())
}

/// Accepts the same shorthands as `InetAddress`: one to four dot separated numbers, the last
/// one filling the remaining bytes. Decimal only.
fn parse_ipv4_shorthand(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    // A leading zero means octal to inet_aton and getaddrinfo, so "0127.0.0.1" is 87.0.0.1.
    // Refuse instead of guessing which reading a later resolver will apply.
    if parts.iter().any(|p| p.len() > 1 && p.starts_with('0')) {
        return None;
    }
    let numbers: Vec<u64> = parts
        .iter()
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<_>>()?;
    let (last, head) = numbers.split_last()?;
    if head.iter().any(|n| *n > 255) {
        return None;
    }
    let tail_bits = 8 * (4 - head.len() as u32);
    if tail_bits < 32 && *last >= (1u64 << tail_bits) {
        return None;
    }
    if tail_bits == 32 && *last > u32::MAX as u64 {
        return None;
    }
    let mut value = *last;
    for (i, n) in head.iter().enumerate() {
        value |= n << (8 * (3 - i as u32));
    }
    Some(Ipv4Addr::from(value as u32))
}
