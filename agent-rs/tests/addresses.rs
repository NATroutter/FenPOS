use fenpos_agent::util::addresses::is_loopback;

#[test]
fn accepts_loopback_names_and_literals() {
    for host in [
        "localhost",
        "LocalHost",
        "127.0.0.1",
        "::1",
        "[::1]",
        "127.1",
        "127.0.1",
    ] {
        assert!(is_loopback(host), "{host}");
    }
}

#[test]
fn rejects_everything_else() {
    for host in [
        "127.evil.com",
        "127.0.0.1.evil.example",
        "0127.0.0.1",
        "127.0.0.01",
        "00127.1",
        "example.com",
        "10.0.0.1",
        "",
        "[",
        "::2",
    ] {
        assert!(!is_loopback(host), "{host}");
    }
}
