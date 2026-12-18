//! The print queues follow the device set the server pushes.
//!
//! Ports are fakes registered by name, standing in for the serial layer that would have
//! reconciled first. What these pin down is which queues survive a snapshot: a queue that is
//! rebuilt loses the jobs waiting in it, so keeping an unchanged one is the difference between a
//! link blip being invisible and it dropping receipts.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings, SerialSettings};
use fenpos_agent::enums::{Codepage, Connection, FlowControl, JobState, Parity};
use fenpos_agent::markup::images::NoImages;
use fenpos_agent::print::CompiledJob;
use fenpos_agent::print::job::{PayloadReleased, PrintJob};
use fenpos_agent::print::queue::QueueRejected;
use fenpos_agent::print::service::{AcceptError, PortLookup, PrintService, SubmitError};
use fenpos_agent::print::settings::JobSettings;
use fenpos_agent::serial::port::PrinterPort;

use support::fake_printer::FakePrinterPort;

type Ports = Arc<Mutex<HashMap<String, Arc<FakePrinterPort>>>>;

struct Fixture {
    ports: Ports,
    service: PrintService,
}

impl Fixture {
    fn new() -> Fixture {
        let ports: Ports = Arc::new(Mutex::new(HashMap::new()));
        let lookup: PortLookup = {
            let ports = ports.clone();
            Arc::new(move |name: &str| {
                ports
                    .lock()
                    .unwrap()
                    .get(name)
                    .map(|port| port.clone() as Arc<dyn PrinterPort>)
            })
        };
        let service = PrintService::new(
            JobSettings {
                retention: Duration::from_secs(600),
                max_records: 500,
                shutdown_grace: Duration::from_millis(200),
            },
            lookup,
            Arc::new(Utc::now),
        );
        Fixture { ports, service }
    }

    fn port(&self, name: &str) -> Arc<FakePrinterPort> {
        let port = FakePrinterPort::named(name, 1);
        self.ports
            .lock()
            .unwrap()
            .insert(name.to_string(), port.clone());
        port
    }

    fn apply(&self, devices: &[Device]) {
        self.service.apply_devices(devices);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.service.shutdown(Duration::from_secs(2));
    }
}

fn device(name: &str, max_queue_depth: u32, paused: bool) -> Device {
    Device {
        name: name.to_string(),
        serial: SerialSettings {
            port: "COM3".to_string(),
            connection: Connection::Serial,
            baud_rate: 19200,
            data_bits: 8,
            stop_bits: 1,
            parity: Parity::None,
            flow_control: FlowControl::None,
            auto_connect: false,
            auto_reconnect: false,
            reconnect_delay_seconds: 5,
            write_timeout_ms: 5000,
        },
        print: PrintSettings::local(32, Codepage::Cp858).unwrap(),
        limits: LimitSettings::DEFAULTS.with_max_queue_depth(max_queue_depth),
        paused,
    }
}

fn compiled() -> CompiledJob {
    CompiledJob {
        payload: vec![1, 2, 3],
        lines: 1,
    }
}

#[test]
fn holds_no_queues_until_the_server_pushes_devices() {
    let f = Fixture::new();

    assert!(f.service.find_queue("kitchen").is_none());
    let missing = f.service.queue("kitchen").unwrap_err();
    assert_eq!(missing.to_string(), "No queue for device kitchen");
}

#[test]
fn builds_a_queue_for_each_device_with_a_port() {
    let f = Fixture::new();
    f.port("kitchen");

    f.apply(&[device("kitchen", 10, false)]);

    assert_eq!(f.service.queue("kitchen").unwrap().capacity(), 10);
}

#[test]
fn skips_a_device_with_no_port_rather_than_failing_the_whole_snapshot() {
    let f = Fixture::new();
    f.port("kitchen");

    f.apply(&[device("bar", 10, false), device("kitchen", 10, false)]);

    assert!(f.service.find_queue("bar").is_none());
    assert!(f.service.find_queue("kitchen").is_some());
}

#[test]
fn keeps_the_queue_when_the_snapshot_repeats_unchanged() {
    let f = Fixture::new();
    f.port("kitchen");
    f.apply(&[device("kitchen", 10, false)]);
    let first = f.service.queue("kitchen").unwrap();

    f.apply(&[device("kitchen", 10, false)]);

    assert!(Arc::ptr_eq(&first, &f.service.queue("kitchen").unwrap()));
}

#[test]
fn rebuilds_the_queue_when_the_depth_changes() {
    let f = Fixture::new();
    f.port("kitchen");
    f.apply(&[device("kitchen", 10, false)]);
    let first = f.service.queue("kitchen").unwrap();

    f.apply(&[device("kitchen", 3, false)]);

    let second = f.service.queue("kitchen").unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(second.capacity(), 3);
}

#[test]
fn drops_queues_for_devices_the_server_no_longer_lists() {
    let f = Fixture::new();
    f.port("bar");
    f.port("kitchen");
    f.apply(&[device("bar", 10, false), device("kitchen", 10, false)]);

    f.apply(&[device("kitchen", 10, false)]);

    assert!(f.service.find_queue("bar").is_none());
}

#[test]
fn applies_the_paused_flag_from_the_snapshot() {
    let f = Fixture::new();
    f.port("kitchen");

    f.apply(&[device("kitchen", 10, true)]);

    assert!(f.service.queue("kitchen").unwrap().is_paused());
}

#[test]
fn resumes_a_queue_the_operator_unpaused() {
    let f = Fixture::new();
    f.port("kitchen");
    f.apply(&[device("kitchen", 10, true)]);

    f.apply(&[device("kitchen", 10, false)]);

    assert!(!f.service.queue("kitchen").unwrap().is_paused());
}

#[test]
fn starts_queues_that_arrive_after_the_service_is_running() {
    let f = Fixture::new();
    f.service.start();
    let port = f.port("kitchen");
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));

    f.service
        .submit(&kitchen, r#"{"data":"hello"}"#, &NoImages)
        .unwrap();

    assert!(port.await_writes(Duration::from_secs(5)));
}

/// The service must forward new settings to the store behind it, not only keep them itself.
///
/// The store's settings are private, so this drives the behaviour a new record cap produces: the
/// store enforces whatever cap it was last given, on the next write. With the forwarding removed
/// the store would keep its original 500-record cap and this would fail.
#[test]
fn forwards_new_job_settings_to_the_store_behind_it() {
    let f = Fixture::new();
    for _ in 0..20 {
        f.service.jobs().create("kitchen", compiled()).complete();
    }

    f.service.settings(JobSettings {
        retention: Duration::from_secs(3600),
        max_records: 5,
        shutdown_grace: Duration::from_secs(10),
    });
    f.service.jobs().create("kitchen", compiled());

    assert_eq!(f.service.jobs().all().len(), 5);
}

#[test]
fn releases_the_payload_once_the_job_is_finished() {
    let job = PrintJob::new(
        "j1".to_string(),
        "kitchen".to_string(),
        CompiledJob {
            payload: vec![0; 512],
            lines: 3,
        },
        Arc::new(Utc::now),
        Arc::new(|_, _| {}),
    );

    assert_eq!(job.byte_count(), 512);
    job.complete();

    // Nothing reads the payload after the write, and holding it is what let a server choose how
    // much memory this process spends by choosing a retention and a record cap.
    assert_eq!(
        job.byte_count(),
        512,
        "the reported size must survive the release"
    );
    assert_eq!(job.payload().unwrap_err(), PayloadReleased);
}

#[test]
fn releases_the_payload_when_a_job_is_cancelled_or_fails() {
    let make = |id: &str| {
        PrintJob::new(
            id.to_string(),
            "kitchen".to_string(),
            CompiledJob {
                payload: vec![0; 8],
                lines: 1,
            },
            Arc::new(Utc::now),
            Arc::new(|_, _| {}),
        )
    };

    let cancelled = make("j1");
    assert!(cancelled.cancel());
    assert_eq!(cancelled.payload().unwrap_err(), PayloadReleased);

    let failed = make("j2");
    failed.fail("no paper");
    assert_eq!(failed.payload().unwrap_err(), PayloadReleased);
}

// -------------------------------------------------------------------------------------------
// How submit and accept settle a record the queue will not take.
// -------------------------------------------------------------------------------------------

#[test]
fn submit_refuses_a_body_that_does_not_compile_and_keeps_no_record() {
    let f = Fixture::new();
    f.port("kitchen");
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));

    let refused = f
        .service
        .submit(&kitchen, "not json", &NoImages)
        .unwrap_err();

    assert!(matches!(refused, SubmitError::Request(_)));
    assert_eq!(refused.code(), "invalid_json");
    assert!(f.service.jobs().all().is_empty());
}

/// The record exists but will never print, so it is settled rather than left visibly queued.
#[test]
fn submit_cancels_the_record_when_the_queue_refuses() {
    let f = Fixture::new();
    f.port("kitchen");
    let kitchen = device("kitchen", 10, true);
    f.apply(std::slice::from_ref(&kitchen));

    let refused = f
        .service
        .submit(&kitchen, r#"{"data":"hello"}"#, &NoImages)
        .unwrap_err();

    assert!(matches!(refused, SubmitError::Rejected(_)));
    assert_eq!(refused.code(), QueueRejected::DEVICE_PAUSED);
    assert_eq!(refused.to_string(), "Device kitchen is paused");
    let jobs = f.service.jobs().all();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].state(), JobState::Cancelled);
}

#[test]
fn submit_without_a_queue_names_the_device_and_keeps_no_record() {
    let f = Fixture::new();
    let kitchen = device("kitchen", 10, false);

    let refused = f
        .service
        .submit(&kitchen, r#"{"data":"hello"}"#, &NoImages)
        .unwrap_err();

    assert!(matches!(refused, SubmitError::NoQueue(_)));
    assert_eq!(refused.code(), "unknown_device");
    assert_eq!(refused.to_string(), "No queue for device kitchen");
    assert!(f.service.jobs().all().is_empty());
}

#[test]
fn accept_queues_a_job_under_the_server_identifier() {
    let f = Fixture::new();
    f.port("kitchen");
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));

    let job = f
        .service
        .accept(&kitchen, "server-1", compiled())
        .unwrap()
        .expect("a fresh identifier is accepted");

    assert_eq!(job.id(), "server-1");
    assert_eq!(f.service.queue("kitchen").unwrap().depth(), 1);
}

#[test]
fn accept_ignores_a_repeat_dispatch() {
    let f = Fixture::new();
    f.port("kitchen");
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));
    f.service.accept(&kitchen, "server-1", compiled()).unwrap();

    let repeat = f.service.accept(&kitchen, "server-1", compiled()).unwrap();

    assert!(repeat.is_none());
    assert_eq!(f.service.queue("kitchen").unwrap().depth(), 1);
}

/// Cancelled means an operator withdrew a job. This one was accepted and then could not be
/// taken, which the panel shows as a failure with the reason attached.
#[test]
fn accept_fails_the_record_when_the_queue_refuses() {
    let f = Fixture::new();
    let port = f.port("kitchen");
    port.set_status(fenpos_agent::enums::ConnectionStatus::NoDevice);
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));

    let refused = f
        .service
        .accept(&kitchen, "server-1", compiled())
        .unwrap_err();

    let AcceptError::Rejected(rejected) = refused else {
        panic!("expected a queue refusal, got {refused:?}");
    };
    assert_eq!(rejected.code, QueueRejected::DEVICE_UNAVAILABLE);
    let job = f.service.jobs().find("server-1").unwrap();
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(
        job.error().as_deref(),
        Some("Device kitchen is Device not found")
    );
}

#[test]
fn accept_without_a_queue_names_the_device_and_keeps_no_record() {
    let f = Fixture::new();
    let kitchen = device("kitchen", 10, false);

    let refused = f
        .service
        .accept(&kitchen, "server-1", compiled())
        .unwrap_err();

    assert!(matches!(refused, AcceptError::NoQueue(_)));
    assert_eq!(refused.to_string(), "No queue for device kitchen");
    assert!(f.service.jobs().find("server-1").is_none());
}

#[test]
fn rebuilds_the_queue_when_the_port_is_replaced() {
    let f = Fixture::new();
    f.port("kitchen");
    f.apply(&[device("kitchen", 10, false)]);
    let first = f.service.queue("kitchen").unwrap();

    let replacement = f.port("kitchen");
    f.apply(&[device("kitchen", 10, false)]);

    let second = f.service.queue("kitchen").unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    let second_port = second.port().clone();
    let replacement: Arc<dyn PrinterPort> = replacement;
    assert!(std::ptr::addr_eq(
        Arc::as_ptr(&second_port),
        Arc::as_ptr(&replacement)
    ));
}

/// A rebuilt or removed queue is shut down, so anything still holding it is refused rather than
/// handing jobs to a worker that no longer runs.
#[test]
fn a_replaced_queue_is_shut_down() {
    let f = Fixture::new();
    f.port("kitchen");
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));
    let first = f.service.queue("kitchen").unwrap();
    let waiting = f.service.accept(&kitchen, "server-1", compiled()).unwrap();

    f.apply(&[device("kitchen", 3, false)]);

    assert_eq!(waiting.unwrap().state(), JobState::Cancelled);
    let late = f.service.jobs().create("kitchen", compiled());
    let refused = first.submit(late).unwrap_err();
    assert_eq!(refused.message, "Device kitchen is shutting down");
}

#[test]
fn shutdown_cancels_work_that_has_not_started() {
    let f = Fixture::new();
    f.port("kitchen");
    let kitchen = device("kitchen", 10, false);
    f.apply(std::slice::from_ref(&kitchen));
    let job = f
        .service
        .accept(&kitchen, "server-1", compiled())
        .unwrap()
        .unwrap();

    f.service.shutdown(Duration::from_secs(2));

    assert_eq!(job.state(), JobState::Cancelled);
}
