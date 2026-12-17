//! The plain-transport rule for a server address, judged on the host as typed.

use fenpos_agent::util::server_url::{is_loopback_url, typed_host};

#[test]
fn typed_host_is_the_authority_host_without_userinfo_or_port() {
    assert_eq!(typed_host("http://127.0.0.1:8080"), Some("127.0.0.1"));
    assert_eq!(typed_host("http://127.0.0.1"), Some("127.0.0.1"));
    assert_eq!(
        typed_host("http://user:pw@localhost:8080/x"),
        Some("localhost")
    );
    assert_eq!(typed_host("http://[::1]:8080"), Some("[::1]"));
    assert_eq!(typed_host("http://[::1]"), Some("[::1]"));
    assert_eq!(typed_host("HTTP://Example.COM?q#f"), Some("Example.COM"));
    assert_eq!(
        typed_host("ws://127.0.0.1:3000/api/link"),
        Some("127.0.0.1")
    );
}

#[test]
fn typed_host_keeps_the_spelling_a_parser_would_normalise() {
    assert_eq!(typed_host("http://0x7f.0.0.1:1"), Some("0x7f.0.0.1"));
    assert_eq!(typed_host("http://%6Cocalhost:1"), Some("%6Cocalhost"));
    assert_eq!(
        typed_host("http://ｌｏｃａｌｈｏｓｔ:1"),
        Some("ｌｏｃａｌｈｏｓｔ")
    );
}

#[test]
fn typed_host_refuses_what_has_no_clear_host() {
    for address in [
        "fenpos.example.com",
        "localhost:8080",
        "http://",
        "http://:8080",
        "http://a@b@127.0.0.1",
        "http://127.0.0.1:80a",
        "http://[::1",
        "http://[::1]x",
        "1http://127.0.0.1",
        "://127.0.0.1",
    ] {
        assert_eq!(typed_host(address), None, "{address}");
    }
}

#[test]
fn literal_loopback_hosts_allow_plain_transport() {
    for address in [
        "http://127.0.0.1:8080",
        "http://127.0.0.2",
        "http://127.1",
        // One decimal number fills all four bytes, the same shorthand the loopback check accepts.
        "http://2130706433",
        "http://[::1]:8080",
        "http://localhost:3000",
        "http://LOCALHOST",
        "http://user@127.0.0.1:1",
        "ws://127.0.0.1:3000/api/link",
    ] {
        assert!(is_loopback_url(address), "{address}");
    }
}

#[test]
fn spellings_only_a_parser_turns_into_loopback_do_not() {
    for address in [
        "http://0x7f.0.0.1:1",
        "http://0177.0.0.1:1",
        "http://0x7f000001:1",
        "http://%6Cocalhost:1",
        "http://ｌｏｃａｌｈｏｓｔ:1",
    ] {
        assert!(!is_loopback_url(address), "{address}");
    }
}

#[test]
fn named_hosts_and_lookalikes_do_not() {
    for address in [
        "http://fenpos.example.com",
        "http://127.0.0.1.evil.example",
        "http://localhost.evil.example",
        "http://127.0.0.1@evil.example",
        "http://[::2]",
        "foo://127.0.0.1",
        "not a url",
    ] {
        assert!(!is_loopback_url(address), "{address}");
    }
}
