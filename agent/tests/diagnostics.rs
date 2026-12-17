use fenpos_agent::diagnostics::{debug_enabled, describe};
use std::error::Error;
use std::fmt;

#[derive(Debug)]
struct Failure {
    message: String,
    cause: Option<Box<dyn Error + 'static>>,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause.as_deref()
    }
}

fn failure_with_cause() -> Failure {
    Failure {
        message: "connection refused".into(),
        cause: Some(Box::new(Failure {
            message: "root".into(),
            cause: None,
        })),
    }
}

#[test]
fn parses_the_usual_spellings_of_on() {
    assert!(debug_enabled(Some("1")));
    assert!(debug_enabled(Some("true")));
    assert!(debug_enabled(Some(" TRUE ")));
    assert!(debug_enabled(Some("yes")));
    assert!(debug_enabled(Some("On")));
}

#[test]
fn anything_else_is_off() {
    assert!(!debug_enabled(None));
    assert!(!debug_enabled(Some("")));
    assert!(!debug_enabled(Some("0")));
    assert!(!debug_enabled(Some("false")));
    assert!(!debug_enabled(Some("debug")));
}

#[test]
fn describes_a_failure_by_its_message_alone_when_off() {
    assert_eq!("connection refused", describe(&failure_with_cause(), false));
}

#[test]
fn falls_back_to_the_type_when_a_failure_has_no_message() {
    let described = describe(
        &Failure {
            message: String::new(),
            cause: None,
        },
        false,
    );
    assert_eq!("Failure", described);
}

#[test]
fn appends_the_causes_when_on() {
    let described = describe(&failure_with_cause(), true);
    assert!(described.starts_with("connection refused\n"), "{described}");
    assert!(described.contains("Caused by: root"), "{described}");
}
