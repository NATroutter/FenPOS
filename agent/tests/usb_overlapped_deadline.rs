//! The deadline and cancel rules of an overlapped write, run against a scripted device so they are
//! checked on every platform and without hardware.

use std::io;
use std::time::Duration;

use fenpos_agent::serial::overlapped::{Finished, OverlappedWrite, write_with_deadline};

#[derive(Default)]
struct Script {
    start: Option<io::Error>,
    wait: Option<io::Result<bool>>,
    finish_now: Option<io::Result<Finished>>,
    finish_after_cancel: Option<io::Result<Finished>>,
    calls: Vec<String>,
}

impl OverlappedWrite for Script {
    fn start(&mut self, buf: &[u8]) -> io::Result<()> {
        self.calls.push(format!("start {}", buf.len()));
        match self.start.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
        self.calls.push(format!("wait {}", timeout.as_millis()));
        self.wait.take().expect("unscripted wait")
    }

    fn cancel(&mut self) {
        self.calls.push("cancel".to_string());
    }

    fn finish(&mut self, block: bool) -> io::Result<Finished> {
        self.calls.push(format!("finish {block}"));
        if block {
            self.finish_after_cancel.take().expect("unscripted finish")
        } else {
            self.finish_now.take().expect("unscripted finish")
        }
    }

    fn abandon(&mut self) {
        self.calls.push("abandon".to_string());
    }
}

const TIMEOUT: Duration = Duration::from_millis(250);

#[test]
fn a_write_that_completes_counts_its_bytes_and_is_not_cancelled() {
    let mut device = Script {
        wait: Some(Ok(true)),
        finish_now: Some(Ok(Finished::Bytes(10))),
        ..Script::default()
    };
    assert_eq!(
        write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap(),
        10
    );
    assert_eq!(device.calls, ["start 10", "wait 250", "finish false"]);
}

#[test]
fn a_write_still_pending_at_the_deadline_is_cancelled_and_reports_what_moved() {
    let mut device = Script {
        wait: Some(Ok(false)),
        finish_after_cancel: Some(Ok(Finished::Bytes(4))),
        ..Script::default()
    };
    assert_eq!(
        write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap(),
        4
    );
    assert_eq!(
        device.calls,
        ["start 10", "wait 250", "cancel", "finish true"]
    );
}

#[test]
fn a_cancelled_write_that_moved_nothing_is_a_timeout() {
    let mut device = Script {
        wait: Some(Ok(false)),
        finish_after_cancel: Some(Ok(Finished::Aborted)),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn a_cancel_that_zero_bytes_completed_is_a_timeout_too() {
    let mut device = Script {
        wait: Some(Ok(false)),
        finish_after_cancel: Some(Ok(Finished::Bytes(0))),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn a_write_that_finishes_in_the_race_with_the_cancel_still_counts() {
    // The deadline passed, but the transfer completed before the cancel took hold.
    let mut device = Script {
        wait: Some(Ok(false)),
        finish_after_cancel: Some(Ok(Finished::Bytes(10))),
        ..Script::default()
    };
    assert_eq!(
        write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap(),
        10
    );
}

#[test]
fn a_device_that_fails_is_a_lost_device_not_a_timeout() {
    let mut device = Script {
        wait: Some(Ok(true)),
        finish_now: Some(Err(io::Error::from(io::ErrorKind::BrokenPipe))),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn a_write_that_cannot_start_never_waits() {
    let mut device = Script {
        start: Some(io::Error::from(io::ErrorKind::NotFound)),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(device.calls, ["start 10"]);
}

#[test]
fn a_failed_wait_still_cancels_and_drains_the_write_before_returning() {
    // The buffer must not be released while the system may still be reading it.
    let mut device = Script {
        wait: Some(Err(io::Error::from(io::ErrorKind::PermissionDenied))),
        finish_after_cancel: Some(Ok(Finished::Aborted)),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        device.calls,
        ["start 10", "wait 250", "cancel", "finish true"]
    );
}

#[test]
fn a_write_that_cannot_be_drained_is_abandoned_rather_than_freed() {
    // The system may still be reading the buffer and writing the OVERLAPPED, so both must outlive
    // the call.
    let mut device = Script {
        wait: Some(Err(io::Error::from(io::ErrorKind::PermissionDenied))),
        finish_after_cancel: Some(Err(io::Error::from(io::ErrorKind::InvalidInput))),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        device.calls,
        ["start 10", "wait 250", "cancel", "finish true", "abandon"]
    );
}

#[test]
fn a_cancelled_write_that_cannot_be_collected_is_abandoned() {
    let mut device = Script {
        wait: Some(Ok(false)),
        finish_after_cancel: Some(Err(io::Error::from(io::ErrorKind::InvalidInput))),
        ..Script::default()
    };
    let error = write_with_deadline(&mut device, &[0; 10], TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        device.calls,
        ["start 10", "wait 250", "cancel", "finish true", "abandon"]
    );
}

#[test]
fn an_empty_write_does_nothing() {
    let mut device = Script::default();
    assert_eq!(write_with_deadline(&mut device, &[], TIMEOUT).unwrap(), 0);
    assert!(device.calls.is_empty());
}
