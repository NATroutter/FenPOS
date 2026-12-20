//! Frame codec tests, weighted heavily toward what the codec refuses.
//!
//! Authenticating a connection establishes who the peer is, not that what it sends is sane.
//! A frame that parses when it should not is how a compromised or simply buggy server reaches
//! the print path, so the rejections matter more here than the happy path does.
//!
//! The later tests pin the JSON semantics the codec relies on: whole-number integers, duplicate
//! keys, strict base64, timestamps and the exact text the writer produces.

use fenpos_agent::enums::{
    Align, BarcodeSystem, Codepage, Connection, ConnectionStatus, CutMode, FlowControl, Font,
    JobState, Linefeed, LogLevel, Parity,
};
use fenpos_agent::link::codec::{self, MAX_FRAME_BYTES, ProtocolError};
use fenpos_agent::link::frames::{
    AgentConfig, AgentFrame, CommandResult, ConfigSync, DeviceCommandKind, DeviceStatus, Hello,
    ImageSource, JobUpdate, JobsConfig, LogLine, PROTOCOL_VERSION, PortsResult, SerialPort,
    ServerFrame, StatusReport, WireDirective, WireSpacing,
};
use fenpos_agent::print::settings::{AgentSettings, JobSettings};
use std::time::Duration;

fn dispatch(spans: &str, directives: &str) -> String {
    format!(
        r#"{{"type":"job.dispatch","job":{{"jobId":"job-1","device":"kitchen","linefeed":"LF",
 "lines":[{{"align":"LEFT","spans":[{spans}],"directives":[{directives}]}}]}}}}"#
    )
}

fn span(overrides: &str) -> String {
    format!(
        r#"{{"text":"Kahvi","bold":false,"underline":0,"invert":false,
 "widthMult":1,"heightMult":1,"font":"A"{overrides}}}"#
    )
}

fn read(raw: &str) -> ServerFrame {
    match codec::read(raw) {
        Ok(frame) => frame,
        Err(error) => panic!("expected a frame, got {error}"),
    }
}

fn refusal(raw: &str) -> String {
    match codec::read(raw) {
        Ok(frame) => panic!("expected a refusal, got {frame:?}"),
        Err(error) => error.message,
    }
}

fn directive(json: &str) -> Result<WireDirective, ProtocolError> {
    let value: serde_json::Value = serde_json::from_str(json).expect("test JSON");
    codec::read_directive(&value)
}

fn config_sync(raw: &str) -> ConfigSync {
    match read(raw) {
        ServerFrame::ConfigSync(sync) => sync,
        other => panic!("expected config.sync, got {other:?}"),
    }
}

// -----------------------------------------------------------------
// Writing
// -----------------------------------------------------------------

#[test]
fn writes_hello_with_its_discriminator() {
    let json = codec::write(&AgentFrame::Hello(Hello {
        protocol_version: PROTOCOL_VERSION,
        agent_version: "1.0.0".into(),
        platform: "linux-x64".into(),
        hostname: "kitchen-pi".into(),
        outstanding: None,
    }));

    assert!(json.contains(r#""type":"hello""#), "{json}");
    assert!(json.contains(r#""hostname":"kitchen-pi""#), "{json}");
}

#[test]
fn omits_absent_optional_metrics() {
    let json = codec::write(&AgentFrame::JobUpdate(JobUpdate::of(
        "job-1",
        JobState::Queued,
        "2026-08-18T10:00:00Z",
    )));

    // Absent rather than null: the server's schema treats the field as optional, and a
    // literal null would fail its validation.
    assert!(json.contains(r#""type":"job.update""#), "{json}");
    assert!(!json.contains(r#""lines""#), "{json}");
    assert!(!json.contains(r#""errorCode""#), "{json}");
}

#[test]
fn writes_metrics_when_present() {
    let json = codec::write(&AgentFrame::JobUpdate(JobUpdate {
        job_id: "job-1".into(),
        status: JobState::Completed,
        at: "2026-08-18T10:00:00Z".into(),
        lines: Some(12),
        bytes: Some(418),
        error_code: None,
        error_message: None,
    }));

    assert!(json.contains(r#""lines":12"#), "{json}");
    assert!(json.contains(r#""bytes":418"#), "{json}");
}

// -----------------------------------------------------------------
// Reading: accepted
// -----------------------------------------------------------------

#[test]
fn reads_welcome() {
    let frame = read(
        r#"{"type":"welcome","protocolVersion":1,"agentId":"a1","agentName":"kitchen",
 "serverTime":"2026-08-18T10:00:00Z"}"#,
    );

    let ServerFrame::Welcome(welcome) = frame else {
        panic!("expected welcome, got {frame:?}");
    };
    assert_eq!("kitchen", welcome.agent_name);
    assert_eq!(1, welcome.protocol_version);
}

#[test]
fn reads_an_empty_config_snapshot() {
    let sync = config_sync(r#"{"type":"config.sync","devices":[],"assets":[]}"#);

    assert_eq!(0, sync.devices.len());
}

#[test]
fn reads_a_device_snapshot() {
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[{"name":"kitchen","port":"COM3","baudRate":9600,
 "dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,
 "autoConnect":true,"autoReconnect":true,"reconnectDelaySeconds":5,"columns":42,
 "codepage":"CP858","paused":false,"maxQueueDepth":100}],"assets":[]}"#,
    );

    let device = &sync.devices[0];
    assert_eq!("kitchen", device.name);
    assert_eq!(42, device.columns);
    assert_eq!("COM3", device.port);
    assert_eq!(9600, device.baud_rate);
    assert_eq!(8, device.data_bits);
    assert_eq!(1, device.stop_bits);
    assert_eq!(Parity::None, device.parity);
    assert_eq!(FlowControl::None, device.flow_control);
    assert_eq!(5000, device.write_timeout_ms);
    assert!(device.auto_connect);
    assert!(device.auto_reconnect);
    assert_eq!(5, device.reconnect_delay_seconds);
    assert_eq!(Codepage::Cp858, device.codepage);
    assert!(!device.paused);
    assert_eq!(100, device.max_queue_depth);
}

/// A config sync with one device, `extra` spliced in after `maxQueueDepth`.
fn device_with(extra: &str) -> String {
    format!(
        r#"{{"type":"config.sync","devices":[{{"name":"kitchen","port":"COM3","baudRate":9600,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,"autoConnect":true,"autoReconnect":true,"reconnectDelaySeconds":5,"columns":42,"codepage":"CP858","paused":false,"maxQueueDepth":100{extra}}}],"assets":[]}}"#
    )
}

#[test]
fn a_device_without_a_connection_is_serial() {
    assert_eq!(
        Connection::Serial,
        config_sync(&device_with("")).devices[0].connection
    );
    assert_eq!(
        Connection::Serial,
        config_sync(&device_with(r#","connection":null"#)).devices[0].connection
    );
}

#[test]
fn a_usb_printer_device_reads_its_connection() {
    let sync = config_sync(&device_with(r#","connection":"USB_PRINTER""#));
    assert_eq!(Connection::UsbPrinter, sync.devices[0].connection);
}

#[test]
fn an_unknown_connection_refuses_the_frame() {
    let message = refusal(&device_with(r#","connection":"NETWORK""#));
    assert!(message.contains("Connection"), "{message}");
    assert!(message.contains("NETWORK"), "{message}");
}

#[test]
fn a_device_with_an_unknown_key_still_reads() {
    let sync = config_sync(&device_with(r#","futureField":1"#));
    assert_eq!("kitchen", sync.devices[0].name);
}

#[test]
fn ports_result_carries_each_ports_connection() {
    let port = |name: &str, connection| SerialPort {
        name: name.into(),
        description: String::new(),
        vendor_id: 0,
        product_id: 0,
        serial_number: String::new(),
        connection,
    };
    assert_eq!(
        r#"{"requestId":"r","ports":[{"name":"COM3","description":"","vendorId":0,"productId":0,"serialNumber":"","connection":"SERIAL"},{"name":"usb/lp0","description":"","vendorId":0,"productId":0,"serialNumber":"","connection":"USB_PRINTER"}],"type":"ports.result"}"#,
        codec::write(&AgentFrame::PortsResult(PortsResult {
            request_id: "r".into(),
            ports: vec![
                port("COM3", Connection::Serial),
                port("usb/lp0", Connection::UsbPrinter)
            ],
        }))
    );
}

#[test]
fn reads_a_dispatch() {
    let frame = read(&dispatch(&span(""), r#"{"type":"CUT","mode":"FULL"}"#));

    let ServerFrame::JobDispatch(job) = frame else {
        panic!("expected job.dispatch, got {frame:?}");
    };
    assert_eq!("job-1", job.job_id);
    assert_eq!("kitchen", job.device);
    assert_eq!(Linefeed::Lf, job.linefeed);
    assert_eq!(Align::Left, job.lines[0].align);
    let span = &job.lines[0].spans[0];
    assert_eq!("Kahvi", span.text);
    assert!(!span.bold);
    assert_eq!(0, span.underline);
    assert!(!span.invert);
    assert_eq!(1, span.width_mult);
    assert_eq!(1, span.height_mult);
    assert_eq!(Font::A, span.font);
    assert_eq!(
        WireDirective::Cut(CutMode::Full),
        job.lines[0].directives[0]
    );
}

#[test]
fn reads_a_directive_only_line() {
    let frame = read(&dispatch("", r#"{"type":"FEED","lines":3}"#));

    let ServerFrame::JobDispatch(job) = frame else {
        panic!("expected job.dispatch, got {frame:?}");
    };
    let line = &job.lines[0];
    assert!(line.spans.is_empty());
    assert_eq!(WireDirective::Feed(3), line.directives[0]);
}

// -----------------------------------------------------------------
// Reading: the block directives
//
// Each variant carries only its own fields, so a directive that parses is one the
// renderer can emit without asking whether an optional field happens to be present.
// -----------------------------------------------------------------

#[test]
fn decodes_a_cut_directive() {
    let parsed = directive(r#"{"type":"CUT","mode":"PARTIAL"}"#).unwrap();

    assert_eq!(WireDirective::Cut(CutMode::Partial), parsed);
}

#[test]
fn decodes_a_qr_directive() {
    let parsed = directive(r#"{"type":"QR","content":"https://x.test","size":6}"#).unwrap();

    assert_eq!(
        WireDirective::Qr {
            content: "https://x.test".into(),
            size: 6,
            spacing: WireSpacing::DEFAULT
        },
        parsed
    );
}

#[test]
fn decodes_a_barcode_directive() {
    let parsed =
        directive(r#"{"type":"BARCODE","system":"EAN13","content":"4006381333931"}"#).unwrap();

    assert_eq!(
        WireDirective::Barcode {
            system: BarcodeSystem::Ean13,
            content: "4006381333931".into(),
            spacing: WireSpacing::DEFAULT
        },
        parsed
    );
}

#[test]
fn decodes_a_pdf417_directive() {
    let parsed =
        directive(r#"{"type":"PDF417","content":"ORDER-42","errorLevel":0,"columns":5}"#).unwrap();

    assert_eq!(
        WireDirective::Pdf417 {
            content: "ORDER-42".into(),
            error_level: 0,
            columns: 5,
            spacing: WireSpacing::DEFAULT
        },
        parsed
    );
}

/// A symbol whose layout was never stated is a symbol the server could not have charged a line
/// budget for, so the column count is required rather than defaulted. Zero is refused for the
/// same reason and not merely because it is out of range: zero is exactly the value the
/// printer reads as "printer decides".
#[test]
fn refuses_a_pdf417_with_no_column_count() {
    assert_eq!(
        "field 'columns' must be a number",
        refusal(&dispatch(
            "",
            r#"{"type":"PDF417","content":"x","errorLevel":1}"#
        ))
    );
    assert_eq!(
        "field 'columns' must be 1..30, got 0",
        refusal(&dispatch(
            "",
            r#"{"type":"PDF417","content":"x","errorLevel":1,"columns":0}"#
        ))
    );
    assert_eq!(
        "field 'columns' must be 1..30, got 31",
        refusal(&dispatch(
            "",
            r#"{"type":"PDF417","content":"x","errorLevel":1,"columns":31}"#
        ))
    );
}

#[test]
fn decodes_both_drawer_pins() {
    for pin in [2u8, 5] {
        let parsed = directive(&format!(r#"{{"type":"DRAWER","pin":{pin}}}"#)).unwrap();

        assert_eq!(WireDirective::Drawer(pin), parsed);
    }
}

// -----------------------------------------------------------------
// Reading: images
//
// A 16x2 raster is four bytes, 0x80 0x01 0x00 0xFF, which is "gAEA/w==" in base64. Small
// enough to read by eye, asymmetric enough that a reordering would show.
// -----------------------------------------------------------------

const DOTS: &str = "gAEA/w==";

fn inline_image(width: u32, height: u32, data: &str) -> String {
    format!(
        r#"{{"type":"IMAGE","source":{{"kind":"INLINE","widthDots":{width},"heightDots":{height},"data":"{data}"}}}}"#
    )
}

#[test]
fn decodes_an_image_naming_a_synced_raster() {
    let parsed =
        directive(r#"{"type":"IMAGE","source":{"kind":"REF","ref":"logo","widthDots":384}}"#)
            .unwrap();

    assert_eq!(
        WireDirective::Image {
            source: ImageSource::Ref {
                name: "logo".into(),
                width_dots: 384
            },
            spacing: WireSpacing::DEFAULT
        },
        parsed
    );
}

#[test]
fn decodes_an_image_carrying_its_own_dots() {
    let parsed = directive(&inline_image(16, 2, DOTS)).unwrap();

    let WireDirective::Image {
        source:
            ImageSource::Inline {
                width_dots,
                height_dots,
                data,
            },
        ..
    } = parsed
    else {
        panic!("expected an inline image, got {parsed:?}");
    };
    assert_eq!(16, width_dots);
    assert_eq!(2, height_dots);
    assert_eq!(&[0x80u8, 0x01, 0x00, 0xFF][..], &data[..]);
}

/// The check this codec exists for. The raster command declares how many bytes follow and the
/// printer reads exactly that many, so a raster short of its declared rectangle does not print
/// a short image: the printer swallows the rest of the job looking for dots, and comes back
/// only after a power cycle.
#[test]
fn refuses_inline_dots_that_do_not_fill_the_stated_rectangle() {
    let message = directive(&inline_image(16, 3, DOTS)).unwrap_err().message;

    assert!(message.contains("16x3"), "{message}");
    assert_eq!(
        "a 16x3 raster is 6 bytes of one bit per dot, but 4 arrived",
        message
    );
}

/// A field this agent does not know is read as if it were absent. That is what lets a newer
/// server add a field to a directive without an older agent failing the job over it.
#[test]
fn reads_a_field_it_does_not_know_as_absent() {
    let extended = directive(
        r#"{"type":"IMAGE","source":{"kind":"REF","ref":"logo","widthDots":384},"feedBefore":12,"someLaterField":7}"#,
    )
    .unwrap();
    let known = directive(
        r#"{"type":"IMAGE","source":{"kind":"REF","ref":"logo","widthDots":384},"feedBefore":12}"#,
    )
    .unwrap();
    assert_eq!(known, extended);
}

#[test]
fn reads_the_spacing_an_image_carries() {
    let parsed = directive(
        r#"{"type":"IMAGE","source":{"kind":"REF","ref":"logo","widthDots":384},"feedBefore":12,"feedAfter":18,"insetLeft":24,"insetRight":36}"#,
    )
    .unwrap();

    assert_eq!(
        WireDirective::Image {
            source: ImageSource::Ref {
                name: "logo".into(),
                width_dots: 384
            },
            spacing: WireSpacing {
                before: 12,
                after: Some(18),
                left: 24,
                right: 36
            }
        },
        parsed
    );
}

/// An older server sends none of the spacing fields, and its jobs print as they always did.
#[test]
fn reads_missing_spacing_as_the_default() {
    for json in [
        r#"{"type":"IMAGE","source":{"kind":"REF","ref":"logo","widthDots":384}}"#,
        r#"{"type":"QR","content":"x","size":6}"#,
        r#"{"type":"BARCODE","system":"EAN13","content":"4006381333931"}"#,
        r#"{"type":"PDF417","content":"x","errorLevel":1,"columns":3}"#,
    ] {
        let parsed = directive(json).unwrap();
        let spacing = match parsed {
            WireDirective::Image { spacing, .. }
            | WireDirective::Qr { spacing, .. }
            | WireDirective::Barcode { spacing, .. }
            | WireDirective::Pdf417 { spacing, .. } => spacing,
            other => panic!("expected a spaced directive, got {other:?}"),
        };
        assert_eq!(WireSpacing::DEFAULT, spacing, "{json}");
        assert_eq!(None, spacing.after);
    }
}

#[test]
fn reads_the_spacing_every_symbol_carries() {
    let spacing = WireSpacing {
        before: 1,
        after: Some(2),
        left: 3,
        right: 4,
    };
    let fields = r#""feedBefore":1,"feedAfter":2,"insetLeft":3,"insetRight":4"#;
    assert_eq!(
        WireDirective::Qr {
            content: "x".into(),
            size: 6,
            spacing
        },
        directive(&format!(
            r#"{{"type":"QR","content":"x","size":6,{fields}}}"#
        ))
        .unwrap()
    );
    assert_eq!(
        WireDirective::Barcode {
            system: BarcodeSystem::Ean13,
            content: "4006381333931".into(),
            spacing
        },
        directive(&format!(
            r#"{{"type":"BARCODE","system":"EAN13","content":"4006381333931",{fields}}}"#
        ))
        .unwrap()
    );
    assert_eq!(
        WireDirective::Pdf417 {
            content: "x".into(),
            error_level: 1,
            columns: 3,
            spacing
        },
        directive(&format!(
            r#"{{"type":"PDF417","content":"x","errorLevel":1,"columns":3,{fields}}}"#
        ))
        .unwrap()
    );
}

/// A feed is at most a margin and a pad added, and a print area wider than any raster is not an
/// inset.
#[test]
fn refuses_spacing_outside_what_a_job_can_ask_for() {
    let image = |fields: &str| {
        format!(
            r#"{{"type":"IMAGE","source":{{"kind":"REF","ref":"logo","widthDots":384}},{fields}}}"#
        )
    };
    assert_eq!(
        "field 'feedBefore' must be 0..480, got 481",
        directive(&image(r#""feedBefore":481"#))
            .unwrap_err()
            .message
    );
    assert!(directive(&image(r#""feedBefore":480"#)).is_ok());
    assert_eq!(
        "field 'feedAfter' must be 0..480, got -1",
        directive(&image(r#""feedAfter":-1"#)).unwrap_err().message
    );
    assert_eq!(
        "field 'insetLeft' must be 0..4096, got 4097",
        directive(&image(r#""insetLeft":4097"#))
            .unwrap_err()
            .message
    );
    assert_eq!(
        "field 'insetRight' must be a number",
        directive(&image(r#""insetRight":"x""#))
            .unwrap_err()
            .message
    );
    // Null is how a serializer may spell absent, and reads as absent.
    assert_eq!(
        WireSpacing::DEFAULT,
        match directive(&image(r#""feedAfter":null"#)).unwrap() {
            WireDirective::Image { spacing, .. } => spacing,
            other => panic!("{other:?}"),
        }
    );
}

/// A row is padded to a whole byte, so nine dots across is two bytes and not one and an eighth.
#[test]
fn counts_a_rows_padding_when_checking_the_rectangle() {
    let two_rows_of_nine = "gACAAA=="; // 0x80 0x00 0x80 0x00

    let parsed = directive(&inline_image(9, 2, two_rows_of_nine)).unwrap();

    let WireDirective::Image {
        source: ImageSource::Inline { width_dots, .. },
        ..
    } = parsed
    else {
        panic!("expected an inline image, got {parsed:?}");
    };
    assert_eq!(9, width_dots);
}

#[test]
fn refuses_dots_that_are_not_base64() {
    let message = directive(&inline_image(16, 2, "not base64 at all"))
        .unwrap_err()
        .message;

    assert_eq!("field 'data' was not valid base64", message);
}

/// A name that fails to resolve is quoted back in the job's failure message, and the server caps
/// that message at 512 characters, so an unbounded name would make the update reporting the
/// failure a frame the server rejects, losing the report along with the job.
#[test]
fn refuses_an_image_name_longer_than_a_name_can_be() {
    let json = format!(
        r#"{{"type":"IMAGE","source":{{"kind":"REF","ref":"{}","widthDots":384}}}}"#,
        "x".repeat(65)
    );

    assert_eq!(
        "field 'ref' must be 1..64 characters, got 65",
        directive(&json).unwrap_err().message
    );
}

#[test]
fn refuses_an_image_source_of_neither_kind() {
    assert_eq!(
        "unknown image source 'SOMEDAY'",
        directive(r#"{"type":"IMAGE","source":{"kind":"SOMEDAY","ref":"logo"}}"#)
            .unwrap_err()
            .message
    );
}

#[test]
fn reads_the_rasters_a_snapshot_carries() {
    let sync = config_sync(&format!(
        r#"{{"type":"config.sync","devices":[],"assets":[
 {{"name":"logo","widthDots":16,"heightDots":2,"data":"{DOTS}"}}]}}"#
    ));

    let raster = &sync.assets[0];
    assert_eq!("logo", raster.name);
    assert_eq!(16, raster.width_dots);
    assert_eq!(2, raster.height_dots);
    assert_eq!(&[0x80u8, 0x01, 0x00, 0xFF][..], &raster.data[..]);
}

#[test]
fn refuses_a_synced_raster_that_does_not_fill_its_rectangle() {
    assert_eq!(
        "a 16x9 raster is 18 bytes of one bit per dot, but 4 arrived",
        refusal(&format!(
            r#"{{"type":"config.sync","devices":[],"assets":[
 {{"name":"logo","widthDots":16,"heightDots":9,"data":"{DOTS}"}}]}}"#
        ))
    );
}

/// A snapshot with no `assets` field is a server this agent cannot serve: it would mean every
/// stored image silently missing from every receipt. Refused rather than defaulted to none,
/// which is the same stance every other field on this frame takes.
#[test]
fn refuses_a_snapshot_that_carries_no_assets_field_at_all() {
    assert_eq!(
        "field 'assets' must be an array",
        refusal(r#"{"type":"config.sync","devices":[]}"#)
    );
}

// -----------------------------------------------------------------
// Reading: job settings
// -----------------------------------------------------------------

#[test]
fn reads_job_settings_from_config_sync() {
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[],"assets":[],
 "jobs":{"retentionMinutes":1440,"maxRecords":10000,"shutdownGraceSeconds":30}}
"#,
    );

    assert_eq!(
        Some(JobsConfig {
            retention_minutes: 1440,
            max_records: 10000,
            shutdown_grace_seconds: 30
        }),
        sync.jobs
    );
    let settings = sync.job_settings();
    assert_eq!(Duration::from_secs(1440 * 60), settings.retention);
    assert_eq!(10000, settings.max_records);
    assert_eq!(Duration::from_secs(30), settings.shutdown_grace);
}

#[test]
fn falls_back_to_defaults_when_config_sync_omits_job_settings() {
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[],"assets":[]}
"#,
    );

    assert_eq!(None, sync.jobs);
    assert_eq!(JobSettings::DEFAULTS, sync.job_settings());
}

#[test]
fn refuses_job_settings_outside_their_bounds() {
    assert_eq!(
        "field 'retentionMinutes' must be 1..40320, got 0",
        refusal(
            r#"{"type":"config.sync","devices":[],"assets":[],
 "jobs":{"retentionMinutes":0,"maxRecords":10000,"shutdownGraceSeconds":30}}
"#
        )
    );
}

#[test]
fn refuses_a_config_sync_whose_job_settings_are_not_an_object() {
    for value in ["[]", r#""x""#, "7", "true"] {
        let raw = format!(r#"{{"type":"config.sync","devices":[],"assets":[],"jobs":{value}}}"#);
        assert_eq!(
            "field 'jobs' must be an object",
            refusal(&raw),
            "jobs:{value}"
        );
    }
}

#[test]
fn falls_back_to_defaults_when_config_sync_job_settings_are_explicitly_null() {
    // Explicit null means the server chose not to send job settings, not that it sent a
    // wrong-typed value. Refusing it would drop the frame over a field the server omitted.
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[],"assets":[],"jobs":null}
"#,
    );

    assert_eq!(None, sync.jobs);
    assert_eq!(JobSettings::DEFAULTS, sync.job_settings());
}

// -----------------------------------------------------------------
// Reading: agent settings
// -----------------------------------------------------------------

#[test]
fn reads_agent_settings_from_config_sync() {
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[],"assets":[],
 "agent":{"statusIntervalSeconds":45,"evictionIntervalSeconds":120,"queuePollMs":250}}
"#,
    );

    assert_eq!(
        Some(AgentConfig {
            status_interval_seconds: 45,
            eviction_interval_seconds: 120,
            queue_poll_ms: 250
        }),
        sync.agent
    );
    let settings = sync.agent_settings();
    assert_eq!(Duration::from_secs(45), settings.status_interval);
    assert_eq!(Duration::from_secs(120), settings.eviction_interval);
    assert_eq!(Duration::from_millis(250), settings.queue_poll);
}

#[test]
fn falls_back_to_defaults_when_config_sync_omits_agent_settings() {
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[],"assets":[]}
"#,
    );

    assert_eq!(None, sync.agent);
    assert_eq!(AgentSettings::DEFAULTS, sync.agent_settings());
}

#[test]
fn refuses_agent_settings_outside_their_bounds() {
    assert_eq!(
        "field 'statusIntervalSeconds' must be 5..300, got 4",
        refusal(
            r#"{"type":"config.sync","devices":[],"assets":[],
 "agent":{"statusIntervalSeconds":4,"evictionIntervalSeconds":120,"queuePollMs":250}}
"#
        )
    );
}

#[test]
fn refuses_a_config_sync_whose_agent_settings_are_not_an_object() {
    for value in ["[]", r#""x""#, "7", "true"] {
        let raw = format!(r#"{{"type":"config.sync","devices":[],"assets":[],"agent":{value}}}"#);
        assert_eq!(
            "field 'agent' must be an object",
            refusal(&raw),
            "agent:{value}"
        );
    }
}

#[test]
fn falls_back_to_defaults_when_config_sync_agent_settings_are_explicitly_null() {
    // Explicit null means the server chose not to send agent settings, not that it sent a
    // wrong-typed value. Refusing it would drop the frame over a field the server omitted.
    let sync = config_sync(
        r#"{"type":"config.sync","devices":[],"assets":[],"agent":null}
"#,
    );

    assert_eq!(None, sync.agent);
    assert_eq!(AgentSettings::DEFAULTS, sync.agent_settings());
}

#[test]
fn rejects_an_unknown_directive_type() {
    assert_eq!(
        "unknown directive type 'NOPE'",
        directive(r#"{"type":"NOPE"}"#).unwrap_err().message
    );
}

#[test]
fn refuses_a_qr_module_size_the_printer_cannot_set() {
    assert_eq!(
        "field 'size' must be 1..16, got 17",
        refusal(&dispatch("", r#"{"type":"QR","content":"x","size":17}"#))
    );
    assert_eq!(
        "field 'size' must be 1..16, got 0",
        refusal(&dispatch("", r#"{"type":"QR","content":"x","size":0}"#))
    );
}

#[test]
fn refuses_a_symbol_with_no_content_to_encode() {
    // An empty symbol is not a smaller symbol. There is nothing for the encoder to lay out,
    // so it is refused here rather than handed to the encoder to fail on.
    for body in [
        r#"{"type":"QR","content":"","size":6}"#,
        r#"{"type":"PDF417","content":"","errorLevel":1,"columns":5}"#,
        r#"{"type":"BARCODE","system":"CODE128","content":""}"#,
    ] {
        assert_eq!(
            "field 'content' must not be empty",
            refusal(&dispatch("", body)),
            "{body}"
        );
    }
}

/// The symbol's store-data command declares a length counted in characters while the bytes
/// written are UTF-8, so one character above U+007F makes the printer read a truncated payload
/// as a valid symbol. It scans, and it scans wrongly, which is worse than a job that fails. The
/// server refuses the same content at compile time. This is the backstop.
#[test]
fn refuses_non_ascii_symbol_content_it_cannot_size_correctly() {
    let expected = "field 'content' must be ASCII; '\u{e4}' at index 6 cannot be encoded into a symbol this agent can size correctly";
    assert_eq!(
        expected,
        refusal(&dispatch(
            "",
            r#"{"type":"QR","content":"kahvi ä","size":6}"#
        ))
    );
    assert_eq!(
        expected,
        refusal(&dispatch(
            "",
            r#"{"type":"PDF417","content":"kahvi ä","errorLevel":1,"columns":5}"#
        ))
    );
}

#[test]
fn accepts_the_ascii_range_in_full() {
    // The bound is ASCII, not "letters and digits": a URL's punctuation must survive it.
    assert!(
        codec::read(&dispatch(
            "",
            r#"{"type":"QR","content":"https://x.test/a?b=1&c=~","size":6}"#
        ))
        .is_ok()
    );
}

#[test]
fn refuses_a_symbology_this_agent_does_not_have() {
    assert_eq!(
        "field 'system' has no value 'QR' in BarcodeSystem",
        refusal(&dispatch(
            "",
            r#"{"type":"BARCODE","system":"QR","content":"x"}"#
        ))
    );
}

#[test]
fn refuses_a_symbol_payload_longer_than_its_command_can_declare() {
    // The linear barcode command carries its length in one byte and the 2D symbol command in
    // two. A payload past either wraps, and the bytes beyond the declared length are read by the
    // printer as commands. The bounds are the symbologies' own capacities, so nothing refused
    // here would have scanned anyway.
    assert_eq!(
        "field 'content' of 256 characters exceeds the 253 this symbol's command can declare",
        refusal(&dispatch(
            "",
            &format!(
                r#"{{"type":"BARCODE","system":"CODE128","content":"{}"}}"#,
                "A".repeat(256)
            )
        ))
    );
    assert_eq!(
        "field 'content' of 4297 characters exceeds the 4296 this symbol's command can declare",
        refusal(&dispatch(
            "",
            &format!(
                r#"{{"type":"QR","content":"{}","size":3}}"#,
                "A".repeat(4297)
            )
        ))
    );
    assert_eq!(
        "field 'content' of 1851 characters exceeds the 1850 this symbol's command can declare",
        refusal(&dispatch(
            "",
            &format!(
                r#"{{"type":"PDF417","content":"{}","errorLevel":1,"columns":3}}"#,
                "A".repeat(1851)
            )
        ))
    );
}

#[test]
fn accepts_a_symbol_payload_at_its_bound() {
    // Code 128's own bound is 253, not 255: the two characters of the code-set selector the
    // renderer always puts ahead of the content are spent from the same one-byte length field,
    // so the codec must leave room for them rather than granting the full 255.
    assert!(
        codec::read(&dispatch(
            "",
            &format!(
                r#"{{"type":"BARCODE","system":"CODE128","content":"{}"}}"#,
                "A".repeat(253)
            )
        ))
        .is_ok()
    );
    assert!(
        codec::read(&dispatch(
            "",
            &format!(
                r#"{{"type":"QR","content":"{}","size":3}}"#,
                "A".repeat(4296)
            )
        ))
        .is_ok()
    );
    assert!(
        codec::read(&dispatch(
            "",
            &format!(
                r#"{{"type":"PDF417","content":"{}","errorLevel":1,"columns":3}}"#,
                "A".repeat(1850)
            )
        ))
        .is_ok()
    );
}

#[test]
fn refuses_a_pdf417_error_level_outside_the_esc_pos_range() {
    assert_eq!(
        "field 'errorLevel' must be 0..8, got 9",
        refusal(&dispatch(
            "",
            r#"{"type":"PDF417","content":"x","errorLevel":9,"columns":5}"#
        ))
    );
}

#[test]
fn refuses_a_drawer_pin_the_hardware_does_not_have() {
    // The connector has two pins, not a range: 3 is not a smaller 5.
    assert_eq!(
        "field 'pin' must be 2 or 5, got 3",
        refusal(&dispatch("", r#"{"type":"DRAWER","pin":3}"#))
    );
}

#[test]
fn refuses_a_drawer_pulse_with_no_pin() {
    assert_eq!(
        "field 'pin' must be a number",
        refusal(&dispatch("", r#"{"type":"DRAWER"}"#))
    );
}

// -----------------------------------------------------------------
// Reading: refused
// -----------------------------------------------------------------

#[test]
fn refuses_a_frame_over_the_size_limit() {
    // The cap must bite before parsing, or the oversized frame is already an object graph
    // in memory by the time it is rejected.
    let oversized = format!(
        r#"{{"type":"welcome","pad":"{}"}}"#,
        "x".repeat(MAX_FRAME_BYTES)
    );

    assert_eq!(
        "frame of 16777243 bytes exceeds the 16777216 byte limit",
        refusal(&oversized)
    );
}

#[test]
fn accepts_a_frame_exactly_at_the_cap() {
    // The cap is the same number on both sides and is measured the same way: UTF-8 bytes of
    // the JSON, not characters. A frame exactly at it has to be accepted, or a legitimate
    // receipt at the limit is refused by whichever side counts differently.
    let prefix = r#"{"type":"job.cancel","jobId":""#;
    let suffix = r#""}"#;
    let padded = format!(
        "{prefix}{}{suffix}",
        "a".repeat(MAX_FRAME_BYTES - prefix.len() - suffix.len())
    );

    // Too long for an identifier, so this is refused for its length rather than its size,
    // which is the point: it got past the byte cap.
    assert_eq!(MAX_FRAME_BYTES, padded.len());
    let message = refusal(&padded);
    assert!(message.contains("jobId"), "{message}");
}

#[test]
fn refuses_a_frame_over_the_cap_before_parsing_it() {
    let oversized = format!(
        r#"{{"type":"job.cancel","jobId":"{}"}}"#,
        "a".repeat(MAX_FRAME_BYTES)
    );

    let message = refusal(&oversized);
    assert!(
        message.contains(&format!("exceeds the {MAX_FRAME_BYTES}")),
        "{message}"
    );
}

#[test]
fn measures_the_cap_in_bytes_rather_than_characters() {
    // One more three-byte character than a third of the cap: inside the cap if it counted
    // characters, just past it in the bytes that actually cross the socket.
    let multibyte = "€".repeat(MAX_FRAME_BYTES / 3 + 1);

    assert!(multibyte.encode_utf16().count() < MAX_FRAME_BYTES);
    let message = refusal(&multibyte);
    assert!(
        message.starts_with(&format!("frame of {}", 3 * (MAX_FRAME_BYTES / 3 + 1))),
        "{message}"
    );
}

/// A `config.sync` whose `devices` array holds `count` numbers, so each one costs a value.
fn config_sync_of_numbers(count: usize) -> String {
    format!(
        r#"{{"type":"config.sync","devices":[{}],"assets":[]}}"#,
        vec!["1"; count].join(",")
    )
}

#[test]
fn a_frame_of_numbers_past_the_value_cap_is_refused() {
    let flood = config_sync_of_numbers(codec::MAX_FRAME_TOKENS + 1);
    assert!(flood.len() < MAX_FRAME_BYTES);

    let message = refusal(&flood);
    assert!(message.contains("more than"), "{message}");
    assert_eq!(
        format!("frame has more than {} values", codec::MAX_FRAME_TOKENS),
        message
    );
}

#[test]
fn the_value_cap_is_exact() {
    // Seven values besides the numbers: the root, three colons, two commas between fields, and
    // the two arrays' opening brackets less the first comma of the numbers.
    let at_the_cap = config_sync_of_numbers(codec::MAX_FRAME_TOKENS - 7);
    let message = refusal(&at_the_cap);
    assert!(!message.contains("more than"), "{message}");
    assert!(message.contains("limit is"), "{message}");

    let past_it = config_sync_of_numbers(codec::MAX_FRAME_TOKENS - 6);
    assert!(refusal(&past_it).contains("more than"));
}

/// A `job.dispatch` at every wire limit: the most lines, the most spans per line each carrying all
/// seven fields, and the most directives per line, each the one that costs the most values.
fn largest_job_dispatch() -> String {
    let span = span("");
    let spans = vec![span; codec::MAX_SPANS_PER_LINE].join(",");
    let directive = inline_image(1, 1, "gA==");
    let directives = vec![directive; codec::MAX_DIRECTIVES_PER_LINE].join(",");
    let line = format!(r#"{{"align":"LEFT","spans":[{spans}],"directives":[{directives}]}}"#);
    let lines = vec![line; codec::MAX_LINES].join(",");
    format!(
        r#"{{"type":"job.dispatch","job":{{"jobId":"job-1","device":"kitchen","linefeed":"LF","lines":[{lines}]}}}}"#
    )
}

#[test]
fn the_largest_legitimate_job_is_under_the_value_cap() {
    let raw = largest_job_dispatch();
    assert!(raw.len() < MAX_FRAME_BYTES, "{} bytes", raw.len());
    match read(&raw) {
        ServerFrame::JobDispatch(job) => {
            assert_eq!(codec::MAX_LINES, job.lines.len());
            assert_eq!(codec::MAX_SPANS_PER_LINE, job.lines[0].spans.len());
            assert_eq!(
                codec::MAX_DIRECTIVES_PER_LINE,
                job.lines[0].directives.len()
            );
        }
        other => panic!("expected job.dispatch, got {other:?}"),
    }
}

/// A `config.sync` at every wire limit: the most devices, each with every field, the most rasters
/// and both settings objects.
fn largest_config_sync() -> String {
    let device = r#"{"name":"kitchen","port":"COM3","baudRate":9600,"dataBits":8,"stopBits":1,
 "parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,"autoConnect":true,
 "autoReconnect":true,"reconnectDelaySeconds":5,"columns":42,"codepage":"CP858",
 "paused":false,"maxQueueDepth":100,"connection":"SERIAL"}"#;
    let devices = vec![device; codec::MAX_DEVICES].join(",");
    let asset = r#"{"name":"logo","widthDots":1,"heightDots":1,"data":"gA=="}"#;
    let assets = vec![asset; codec::MAX_SYNCED_RASTERS].join(",");
    format!(
        r#"{{"type":"config.sync","devices":[{devices}],"assets":[{assets}],
 "jobs":{{"retentionMinutes":60,"maxRecords":1000,"shutdownGraceSeconds":10}},
 "agent":{{"statusIntervalSeconds":30,"evictionIntervalSeconds":60,"queuePollMs":100}}}}"#
    )
}

#[test]
fn the_largest_legitimate_config_sync_is_under_the_value_cap() {
    let raw = largest_config_sync();

    let sync = config_sync(&raw);
    assert_eq!(codec::MAX_DEVICES, sync.devices.len());
    assert_eq!(codec::MAX_SYNCED_RASTERS, sync.assets.len());
}

/// Counts what the codec's pre-scan counts: every `,` `:` `[` and `{` outside a string.
fn scanned_values(text: &str) -> usize {
    let mut values = 0;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b',' | b':' | b'[' | b'{' => values += 1,
                _ => {}
            }
        }
    }
    values
}

/// The value counts behind the cap are written out by hand from the wire limits. The largest
/// legitimate frames, built from those same limits, must cost exactly what was written.
#[test]
fn the_hand_counted_values_match_the_largest_frames() {
    assert_eq!(
        scanned_values(&largest_job_dispatch()),
        codec::MAX_DISPATCH_VALUES
    );
    assert_eq!(
        scanned_values(&largest_config_sync()),
        codec::MAX_CONFIG_VALUES
    );
}

#[test]
fn the_value_cap_covers_the_largest_frames_with_room_to_spare() {
    const { assert!(codec::MAX_FRAME_TOKENS > codec::LARGEST_FRAME_TOKENS) };
}

#[test]
fn commas_inside_strings_do_not_count() {
    let text = ",".repeat(500);
    let frame = dispatch(&span(""), "").replacen("Kahvi", &text, 1);
    match read(&frame) {
        ServerFrame::JobDispatch(job) => assert_eq!(text, job.lines[0].spans[0].text),
        other => panic!("expected job.dispatch, got {other:?}"),
    }
}

#[test]
fn brackets_colons_and_escaped_quotes_inside_strings_do_not_count() {
    // Past the cap if the contents of the strings were counted, and a string that ends on an
    // escaped quote must not end the string early.
    let noisy = r#"[{:,]\"[{:,]"#.repeat(200_000);
    let raw = format!(r#"{{"type":"job.cancel","jobId":"j1","pad":"{noisy}"}}"#);
    assert!(raw.len() < MAX_FRAME_BYTES);
    match read(&raw) {
        ServerFrame::JobCancel { job_id } => assert_eq!("j1", job_id),
        other => panic!("expected job.cancel, got {other:?}"),
    }
}

#[test]
fn a_backslash_before_the_closing_quote_ends_the_string_correctly() {
    // The string value is a single backslash, so the quote after the escaped one closes it and
    // the colon after it is a real value.
    let flood = format!(
        r#"{{"type":"job.cancel","jobId":"j1","a":"\\","b":[{}]}}"#,
        vec!["1"; codec::MAX_FRAME_TOKENS].join(",")
    );
    assert!(refusal(&flood).contains("more than"));
}

#[test]
fn refuses_malformed_json() {
    assert_eq!("frame was not valid JSON", refusal("{ not json"));
}

#[test]
fn refuses_a_json_value_that_is_not_an_object() {
    assert_eq!("frame was not a JSON object", refusal("[]"));
    assert_eq!("frame was not a JSON object", refusal(r#""welcome""#));
}

#[test]
fn refuses_an_unknown_frame_type() {
    assert_eq!(
        "unknown frame type 'shell.exec'",
        refusal(r#"{"type":"shell.exec","cmd":"rm -rf /"}"#)
    );
}

#[test]
fn refuses_a_frame_the_agent_itself_would_send() {
    // The agent must not act on its own frame shape echoed back at it.
    assert_eq!(
        "unknown frame type 'hello'",
        refusal(r#"{"type":"hello","protocolVersion":1}"#)
    );
}

#[test]
fn refuses_a_missing_field() {
    assert_eq!(
        "field 'agentId' must be a string",
        refusal(r#"{"type":"welcome","protocolVersion":1}"#)
    );
}

#[test]
fn refuses_a_field_of_the_wrong_type() {
    assert_eq!(
        "field 'protocolVersion' must be a number",
        refusal(
            r#"{"type":"welcome","protocolVersion":"one","agentId":"a1","agentName":"k",
 "serverTime":"2026-08-18T10:00:00Z"}"#
        )
    );
}

#[test]
fn refuses_a_fractional_integer_rather_than_truncating() {
    assert_eq!(
        "field 'protocolVersion' must be a whole number",
        refusal(
            r#"{"type":"welcome","protocolVersion":1.5,"agentId":"a1","agentName":"k",
 "serverTime":"2026-08-18T10:00:00Z"}"#
        )
    );
}

#[test]
fn refuses_a_value_outside_an_enum() {
    assert_eq!(
        "field 'codepage' has no value 'CP999' in Codepage",
        refusal(
            r#"{"type":"config.sync","devices":[{"name":"k","port":"COM3","baudRate":9600,
 "dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,
 "autoConnect":true,"autoReconnect":true,"reconnectDelaySeconds":5,"columns":42,
 "codepage":"CP999","paused":false,"maxQueueDepth":100}],"assets":[]}"#
        )
    );
}

#[test]
fn refuses_a_size_multiplier_the_printer_cannot_render() {
    assert_eq!(
        "field 'widthMult' must be 1..8, got 9",
        refusal(&dispatch(
            &span("").replace(r#""widthMult":1"#, r#""widthMult":9"#),
            ""
        ))
    );
}

#[test]
fn refuses_an_underline_weight_outside_the_esc_pos_range() {
    assert_eq!(
        "field 'underline' must be 0..2, got 3",
        refusal(&dispatch(
            &span("").replace(r#""underline":0"#, r#""underline":3"#),
            ""
        ))
    );
}

#[test]
fn refuses_a_span_longer_than_the_limit() {
    let long = span("").replace("Kahvi", &"x".repeat(513));

    assert_eq!(
        "field 'text' of 513 characters exceeds 512",
        refusal(&dispatch(&long, ""))
    );
}

#[test]
fn refuses_span_text_carrying_bytes_the_printer_would_read_as_a_command() {
    // The markup parser on both sides refuses control characters, so no legitimate job
    // carries one. Without this check the link path bypasses that rule entirely: the
    // renderer writes span text to the port verbatim, so an ESC in a span is a command,
    // outside the size cap and the warning line that wrap a raw write.
    for (escaped, code) in [
        ("\\u001b", "001B"),
        ("\\u001d", "001D"),
        ("\\u0000", "0000"),
        ("\\u0009", "0009"),
        ("\\u007f", "007F"),
        ("\\u009b", "009B"),
    ] {
        let span = span("").replace("Kahvi", &format!("ab{escaped}cd"));
        assert_eq!(
            format!("field 'text' holds U+{code} at index 2, which a printer reads as a command"),
            refusal(&dispatch(&span, "")),
            "{escaped}"
        );
    }
}

#[test]
fn accepts_the_characters_a_receipt_actually_contains() {
    let span = span("").replace("Kahvi", "Kahvi 2,50 EUR - Aamiainen");
    assert!(codec::read(&dispatch(&span, "")).is_ok());
}

#[test]
fn refuses_a_feed_beyond_one_byte() {
    assert_eq!(
        "field 'lines' must be 1..255, got 256",
        refusal(&dispatch("", r#"{"type":"FEED","lines":256}"#))
    );
}

#[test]
fn refuses_an_unknown_directive() {
    // RULE in particular: the server expands a horizontal rule to characters because only it
    // knows the paper width, so one arriving here means the two sides disagree about that.
    assert_eq!(
        "unknown directive type 'RULE'",
        refusal(&dispatch("", r#"{"type":"RULE"}"#))
    );
}

#[test]
fn refuses_an_invalid_cut_mode() {
    assert_eq!(
        "field 'mode' has no value 'HALF' in CutMode",
        refusal(&dispatch("", r#"{"type":"CUT","mode":"HALF"}"#))
    );
}

// -----------------------------------------------------------------
// Device control
// -----------------------------------------------------------------

#[test]
fn reads_a_port_scan_request() {
    let frame = read(r#"{"type":"ports.scan","requestId":"req-1"}"#);

    assert_eq!(
        ServerFrame::PortsScan {
            request_id: "req-1".into()
        },
        frame
    );
}

#[test]
fn refuses_a_port_scan_with_no_request_id() {
    assert_eq!(
        "field 'requestId' must be a string",
        refusal(r#"{"type":"ports.scan"}"#)
    );
}

#[test]
fn reads_every_device_command() {
    for (wire, kind) in [
        ("device.connect", DeviceCommandKind::Connect),
        ("device.disconnect", DeviceCommandKind::Disconnect),
        ("device.pause", DeviceCommandKind::Pause),
        ("device.resume", DeviceCommandKind::Resume),
        ("device.clearQueue", DeviceCommandKind::ClearQueue),
        ("device.test", DeviceCommandKind::Test),
    ] {
        let frame = read(&format!(
            r#"{{"type":"{wire}","requestId":"r","device":"kitchen"}}"#
        ));

        assert_eq!(
            ServerFrame::DeviceCommand {
                kind,
                request_id: "r".into(),
                device: "kitchen".into(),
                job_id: None
            },
            frame
        );
        assert_eq!(wire, kind.wire());
        assert_eq!(wire, frame.type_name());
    }
}

#[test]
fn reads_the_job_id_a_test_page_command_carries() {
    let frame =
        read(r#"{"type":"device.test","requestId":"r","device":"kitchen","jobId":"job-7"}"#);

    let ServerFrame::DeviceCommand { job_id, .. } = frame else {
        panic!("expected a device command, got {frame:?}");
    };
    assert_eq!(Some("job-7".to_string()), job_id);
}

#[test]
fn reads_a_command_without_a_job_id_as_carrying_none() {
    let frame = read(r#"{"type":"device.test","requestId":"r","device":"kitchen"}"#);

    let ServerFrame::DeviceCommand { job_id, .. } = frame else {
        panic!("expected a device command, got {frame:?}");
    };
    assert_eq!(None, job_id);
}

#[test]
fn refuses_a_job_id_that_is_not_a_string() {
    assert_eq!(
        "field 'jobId' must be a string",
        refusal(r#"{"type":"device.test","requestId":"r","device":"kitchen","jobId":7}"#)
    );
}

#[test]
fn refuses_a_device_command_with_no_device() {
    assert_eq!(
        "field 'device' must be a string",
        refusal(r#"{"type":"device.pause","requestId":"r"}"#)
    );
}

#[test]
fn refuses_a_command_type_that_is_not_one_of_the_known_actions() {
    // An unrecognised action must fail where an unrecognised frame does, so there is no
    // second vocabulary that could quietly diverge from the server's.
    assert_eq!(
        "unknown frame type 'device.explode'",
        refusal(r#"{"type":"device.explode","requestId":"r","device":"kitchen"}"#)
    );
}

#[test]
fn writes_a_ports_result_with_its_discriminator() {
    let json = codec::write(&AgentFrame::PortsResult(PortsResult {
        request_id: "req-1".into(),
        ports: vec![SerialPort {
            name: "COM3".into(),
            description: "USB Serial".into(),
            vendor_id: 0x1a86,
            product_id: 0x7523,
            serial_number: "ABC123".into(),
            connection: Connection::Serial,
        }],
    }));

    assert!(json.contains(r#""type":"ports.result""#), "{json}");
    assert!(json.contains(r#""requestId":"req-1""#), "{json}");
    assert!(json.contains("COM3"), "{json}");
}

#[test]
fn writes_a_command_result() {
    let json = codec::write(&AgentFrame::CommandResult(CommandResult {
        request_id: "req-1".into(),
        ok: false,
        message: Some("Could not open COM3".into()),
    }));

    assert!(json.contains(r#""type":"command.result""#), "{json}");
    assert!(json.contains(r#""ok":false"#), "{json}");
    assert!(json.contains("Could not open COM3"), "{json}");
}

#[test]
fn omits_an_absent_command_message_rather_than_writing_null() {
    let json = codec::write(&AgentFrame::CommandResult(CommandResult {
        request_id: "req-1".into(),
        ok: true,
        message: None,
    }));

    assert!(!json.contains("message"), "{json}");
}

#[test]
fn writes_a_status_report() {
    let json = codec::write(&AgentFrame::StatusReport(StatusReport {
        devices: vec![DeviceStatus {
            name: "kitchen".into(),
            connection: ConnectionStatus::Connected,
            paused: false,
            queue_depth: 3,
        }],
    }));

    assert!(json.contains(r#""type":"status.report""#), "{json}");
    assert!(json.contains(r#""connection":"CONNECTED""#), "{json}");
    assert!(json.contains(r#""queueDepth":3"#), "{json}");
}

#[test]
fn refuses_a_line_count_beyond_the_limit() {
    let line = r#"{"align":"LEFT","spans":[],"directives":[]}"#;
    let many = vec![line; 1001].join(",");

    assert_eq!(
        "field 'lines' has 1001 entries, limit is 1000",
        refusal(&format!(
            r#"{{"type":"job.dispatch","job":{{"jobId":"j","device":"k","linefeed":"LF","lines":[{many}]}}}}"#
        ))
    );
}

// -----------------------------------------------------------------
// Identifier and name bounds
// -----------------------------------------------------------------

/// The device snapshot used below, with one field swapped by each test.
fn device_snapshot(name: &str, port: &str) -> String {
    format!(
        r#"{{"type":"config.sync","devices":[{{"name":{name},"port":{port},"baudRate":9600,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":1000,"autoConnect":false,"autoReconnect":false,"reconnectDelaySeconds":5,"columns":42,"codepage":"CP858","paused":false,"maxQueueDepth":100}}],"assets":[]}}"#
    )
}

#[test]
fn refuses_a_device_name_that_is_not_a_slug() {
    // Names reach log lines, console output and the status report the server validates.
    // The server restricts them so no consumer has to escape them. This is that rule.
    let long = format!("\"{}\"", "k".repeat(65));
    for name in [
        r#""Kitchen""#,
        r#""kitchen printer""#,
        r#""-kitchen""#,
        r#""_kitchen""#,
        r#""kitchen\n[2J""#,
        r#""kitchen{RED}""#,
        r#""""#,
        long.as_str(),
    ] {
        assert!(
            codec::read(&device_snapshot(name, r#""/dev/ttyUSB0""#)).is_err(),
            "{name}"
        );
    }
    assert_eq!(
        "field 'name' must be lowercase alphanumeric with dashes or underscores, got 'Kitchen'",
        refusal(&device_snapshot(r#""Kitchen""#, r#""/dev/ttyUSB0""#))
    );
    assert_eq!(
        "field 'name' must be letters, digits, dashes or underscores",
        refusal(&device_snapshot(r#""kitchen{RED}""#, r#""/dev/ttyUSB0""#))
    );
    assert_eq!(
        "field 'name' must be 1..64 characters, got 0",
        refusal(&device_snapshot(r#""""#, r#""/dev/ttyUSB0""#))
    );
}

#[test]
fn accepts_the_slug_shapes_the_server_can_send() {
    let longest = format!("\"{}\"", "k".repeat(64));
    for name in [
        r#""kitchen""#,
        r#""bar-2""#,
        r#""till_3""#,
        r#""a""#,
        longest.as_str(),
    ] {
        assert!(
            codec::read(&device_snapshot(name, r#""/dev/ttyUSB0""#)).is_ok(),
            "{name}"
        );
    }
}

#[test]
fn refuses_a_port_outside_its_length_bound() {
    assert_eq!(
        "field 'port' must be 1..256 characters, got 0",
        refusal(&device_snapshot(r#""kitchen""#, r#""""#))
    );
    assert_eq!(
        "field 'port' must be 1..256 characters, got 257",
        refusal(&device_snapshot(
            r#""kitchen""#,
            &format!("\"{}\"", "x".repeat(257))
        ))
    );
}

#[test]
fn accepts_a_port_at_its_maximum_length() {
    assert!(
        codec::read(&device_snapshot(
            r#""kitchen""#,
            &format!("\"{}\"", "x".repeat(256))
        ))
        .is_ok()
    );
}

#[test]
fn refuses_an_identifier_outside_its_length_bound() {
    assert_eq!(
        "field 'jobId' must be 1..64 characters, got 65",
        refusal(&format!(
            r#"{{"type":"job.cancel","jobId":"{}"}}"#,
            "j".repeat(65)
        ))
    );
    assert_eq!(
        "field 'jobId' must be 1..64 characters, got 0",
        refusal(r#"{"type":"job.cancel","jobId":""}"#)
    );
    assert_eq!(
        "field 'requestId' must be 1..64 characters, got 0",
        refusal(r#"{"type":"ports.scan","requestId":""}"#)
    );
    assert_eq!(
        "field 'device' must be 1..64 characters, got 0",
        refusal(r#"{"type":"device.pause","requestId":"r","device":""}"#)
    );
}

#[test]
fn refuses_an_identifier_that_could_forge_a_log_line() {
    // Every log line that names a job interpolates this value. A newline or an escape sequence in
    // it produces an entry that reads exactly like a real one. Names are slugs for that reason,
    // and identifiers get the same treatment.
    let frame = r#"{"type":"job.cancel","jobId":"a\u001b[31m {RED}\nb"}"#;

    let message = refusal(frame);
    assert!(message.contains("jobId"), "{message}");
    assert_eq!(
        "field 'jobId' must be letters, digits, dashes or underscores",
        message
    );
}

#[test]
fn accepts_the_identifiers_the_server_issues() {
    assert_eq!(
        ServerFrame::JobCancel {
            job_id: "cmtn7vj5r0001vcvhd59uswty".into()
        },
        read(r#"{"type":"job.cancel","jobId":"cmtn7vj5r0001vcvhd59uswty"}"#)
    );
    assert!(
        codec::read(r#"{"type":"ports.scan","requestId":"3f2b1c9e-7a10-4c62-9f0d-8e5a1b4c7d33"}"#)
            .is_ok()
    );
}

#[test]
fn refuses_a_welcome_whose_identifiers_are_outside_their_bounds() {
    assert_eq!(
        "field 'agentId' must be 1..64 characters, got 65",
        refusal(&format!(
            r#"{{"type":"welcome","protocolVersion":4,"agentId":"{}","agentName":"n","serverTime":"2026-09-04T10:00:00Z"}}"#,
            "a".repeat(65)
        ))
    );
    assert_eq!(
        "field 'agentName' must be 0..128 characters, got 129",
        refusal(&format!(
            r#"{{"type":"welcome","protocolVersion":4,"agentId":"a","agentName":"{}","serverTime":"2026-09-04T10:00:00Z"}}"#,
            "n".repeat(129)
        ))
    );
}

#[test]
fn accepts_a_welcome_agent_name_at_its_maximum_length() {
    assert!(
        codec::read(&format!(
            r#"{{"type":"welcome","protocolVersion":4,"agentId":"a","agentName":"{}","serverTime":"2026-09-04T10:00:00Z"}}"#,
            "n".repeat(128)
        ))
        .is_ok()
    );
}

#[test]
fn refuses_a_server_time_that_is_not_a_timestamp() {
    for value in [r#""not-a-timestamp""#, r#""""#, r#""2026-13-45T99:99:99Z""#] {
        let message = refusal(&format!(
            r#"{{"type":"welcome","protocolVersion":4,"agentId":"a","agentName":"n","serverTime":{value}}}"#
        ));
        assert_eq!(
            format!(
                "field 'serverTime' must be an ISO-8601 instant, got '{}'",
                value.trim_matches('"')
            ),
            message,
            "{value}"
        );
    }
}

// -----------------------------------------------------------------
// Collection and payload bounds
// -----------------------------------------------------------------

#[test]
fn refuses_more_spans_on_one_line_than_the_limit() {
    let spans = vec![span(""); 65].join(",");
    assert_eq!(
        "field 'spans' has 65 entries, limit is 64",
        refusal(&format!(
            r#"{{"type":"job.dispatch","job":{{"jobId":"j","device":"k","linefeed":"LF","lines":[{{"align":"LEFT","spans":[{spans}],"directives":[]}}]}}}}"#
        ))
    );
}

#[test]
fn refuses_more_directives_on_one_line_than_the_limit() {
    let directives = [r#"{"type":"FEED","lines":1}"#; 9].join(",");
    assert_eq!(
        "field 'directives' has 9 entries, limit is 8",
        refusal(&format!(
            r#"{{"type":"job.dispatch","job":{{"jobId":"j","device":"k","linefeed":"LF","lines":[{{"align":"LEFT","spans":[],"directives":[{directives}]}}]}}}}"#
        ))
    );
}

#[test]
fn refuses_more_devices_than_the_limit() {
    let device = r#"{"name":"d","port":"/dev/ttyUSB0","baudRate":9600,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":1000,"autoConnect":false,"autoReconnect":false,"reconnectDelaySeconds":5,"columns":42,"codepage":"CP858","paused":false,"maxQueueDepth":100}"#;
    let many = vec![device; 257].join(",");
    assert_eq!(
        "field 'devices' has 257 entries, limit is 256",
        refusal(&format!(
            r#"{{"type":"config.sync","devices":[{many}],"assets":[]}}"#
        ))
    );
}

#[test]
fn refuses_more_synced_rasters_than_the_limit() {
    // One byte of dots is a 1x1 raster, so each entry is as small as a valid one can be.
    let raster = r#"{"name":"logo","widthDots":1,"heightDots":1,"data":"AA=="}"#;
    let many = vec![raster; 33].join(",");
    assert_eq!(
        "field 'assets' has 33 entries, limit is 32",
        refusal(&format!(
            r#"{{"type":"config.sync","devices":[],"assets":[{many}]}}"#
        ))
    );
}

#[test]
fn refuses_a_raster_payload_longer_than_the_limit() {
    // Refused on the encoded length, before the array it asks for is allocated.
    let data = "A".repeat(12 * 1024 * 1024 + 4);
    assert_eq!(
        "raster of 12582916 encoded characters exceeds the 12582912 limit",
        refusal(&format!(
            r#"{{"type":"config.sync","devices":[],"assets":[{{"name":"logo","widthDots":8,"heightDots":1,"data":"{data}"}}]}}"#
        ))
    );
}

#[test]
fn refuses_a_raw_write_longer_than_the_limit() {
    // The only frame that hands arbitrary bytes to hardware.
    assert_eq!(
        "raw write of 16385 encoded characters exceeds the 16384 limit",
        refusal(&format!(
            r#"{{"type":"raw.write","requestId":"r","device":"kitchen","bytes":"{}"}}"#,
            "A".repeat(16_385)
        ))
    );
}

#[test]
fn reads_a_raw_write_at_its_limit() {
    let frame = read(&format!(
        r#"{{"type":"raw.write","requestId":"r","device":"kitchen","bytes":"{}"}}"#,
        "A".repeat(16_384)
    ));

    let ServerFrame::RawWrite {
        request_id,
        device,
        bytes,
    } = frame
    else {
        panic!("expected raw.write, got {frame:?}");
    };
    assert_eq!("r", request_id);
    assert_eq!("kitchen", device);
    assert_eq!(16_384, bytes.len());
}

#[test]
fn saturates_rather_than_wrapping_on_a_number_too_large_for_an_int() {
    // The conversion saturates at the 32-bit maximum rather than wrapping, so an absurd number
    // lands outside every bound rather than inside a small one. Worth pinning, because a
    // conversion that wrapped would make 4294967296 read as 0 and pass a bound that starts at 1.
    assert_eq!(
        "field 'baudRate' must be 50..4000000, got 2147483647",
        refusal(
            r#"{"type":"config.sync","devices":[{"name":"kitchen","port":"/dev/ttyUSB0","baudRate":1e18,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":1000,"autoConnect":false,"autoReconnect":false,"reconnectDelaySeconds":5,"columns":42,"codepage":"CP858","paused":false,"maxQueueDepth":100}],"assets":[]}"#
        )
    );
}

#[test]
fn survives_deeply_nested_json_within_the_frame_cap() {
    // Nesting this deep must be refused as a protocol error rather than overflowing the stack.
    let depth = 60_000;
    let nested = format!(
        r#"{{"type":"job.dispatch","job":{}{}}}"#,
        "[".repeat(depth),
        "]".repeat(depth)
    );
    assert!(nested.len() < MAX_FRAME_BYTES);

    assert!(codec::read(&nested).is_err());
}

// -----------------------------------------------------------------
// JSON semantics
// -----------------------------------------------------------------

fn welcome_with_version(version: &str) -> String {
    format!(
        r#"{{"type":"welcome","protocolVersion":{version},"agentId":"a","agentName":"n","serverTime":"2026-08-18T10:00:00Z"}}"#
    )
}

fn protocol_version_of(version: &str) -> i32 {
    match read(&welcome_with_version(version)) {
        ServerFrame::Welcome(welcome) => welcome.protocol_version,
        other => panic!("expected welcome, got {other:?}"),
    }
}

#[test]
fn reads_whole_numbers_in_any_json_spelling() {
    assert_eq!(1, protocol_version_of("1"));
    assert_eq!(1, protocol_version_of("1.0"));
    assert_eq!(100, protocol_version_of("1e2"));
    assert_eq!(100, protocol_version_of("1E2"));
    assert_eq!(100, protocol_version_of("1E+2"));
    assert_eq!(0, protocol_version_of("-0"));
    assert_eq!(0, protocol_version_of("-0.0"));
    assert_eq!(0, protocol_version_of("1e-400"));
    assert_eq!(4, protocol_version_of("4.0000000000000001"));
}

#[test]
fn saturates_numbers_beyond_the_32_bit_range() {
    assert_eq!(i32::MAX, protocol_version_of("12345678901234567890"));
    assert_eq!(i32::MIN, protocol_version_of("-12345678901234567890"));
    assert_eq!(i32::MAX, protocol_version_of("1e18"));
    assert_eq!(i32::MIN, protocol_version_of("-1e18"));
    assert_eq!(i32::MAX, protocol_version_of("2147483648"));
}

#[test]
fn refuses_numbers_that_are_not_whole() {
    for version in ["1.5", "1e400", "-1e400", "0.1"] {
        assert_eq!(
            "field 'protocolVersion' must be a whole number",
            refusal(&welcome_with_version(version)),
            "{version}"
        );
    }
}

#[test]
fn refuses_values_that_only_look_like_numbers() {
    for version in [r#""4""#, "true", "null", "[4]", "{}"] {
        assert_eq!(
            "field 'protocolVersion' must be a number",
            refusal(&welcome_with_version(version)),
            "{version}"
        );
    }
}

#[test]
fn refuses_number_spellings_json_does_not_allow() {
    for version in ["04", "+4", "0x4", "NaN", "Infinity", ".5"] {
        assert_eq!(
            "frame was not valid JSON",
            refusal(&welcome_with_version(version)),
            "{version}"
        );
    }
}

#[test]
fn keeps_the_last_of_duplicate_keys() {
    assert_eq!(
        ServerFrame::JobCancel {
            job_id: "ok".into()
        },
        read(r#"{"type":"job.cancel","jobId":"bad id","jobId":"ok"}"#)
    );
    assert_eq!(
        "field 'jobId' must be letters, digits, dashes or underscores",
        refusal(r#"{"type":"job.cancel","jobId":"ok","jobId":"bad id"}"#)
    );
    assert_eq!(
        ServerFrame::JobCancel {
            job_id: "ok".into()
        },
        read(r#"{"type":"welcome","type":"job.cancel","jobId":"ok"}"#)
    );
}

#[test]
fn ignores_fields_it_does_not_know() {
    assert_eq!(
        ServerFrame::JobCancel { job_id: "a".into() },
        read(r#"{"type":"job.cancel","jobId":"a","extra":[1,{"x":null}]}"#)
    );
}

#[test]
fn refuses_what_only_a_lenient_parser_would_accept() {
    for raw in [
        "{'type':'job.cancel','jobId':'a'}",
        "{type:job.cancel,jobId:a}",
        r#"{"type":"job.cancel",/*x*/"jobId":"a"}"#,
        r#"{"type":"job.cancel","jobId":"a",}"#,
        r#"{"type":"job.cancel","jobId":"a"} x"#,
        r#"{"type":"job.cancel","jobId":"a"}{}"#,
    ] {
        assert_eq!("frame was not valid JSON", refusal(raw), "{raw}");
    }
}

#[test]
fn reads_an_object_surrounded_by_whitespace_or_led_by_a_byte_order_mark() {
    let expected = ServerFrame::JobCancel { job_id: "a".into() };
    assert_eq!(
        expected,
        read(" \t\r\n{\"type\":\"job.cancel\",\"jobId\":\"a\"} \n")
    );
    assert_eq!(
        expected,
        read("\u{feff}{\"type\":\"job.cancel\",\"jobId\":\"a\"}")
    );
}

#[test]
fn refuses_an_empty_frame_as_not_an_object() {
    assert_eq!("frame was not a JSON object", refusal(""));
    assert_eq!("frame was not a JSON object", refusal("  \n"));
    assert_eq!("frame was not a JSON object", refusal("null"));
}

#[test]
fn refuses_a_frame_without_a_string_type() {
    assert_eq!("field 'type' must be a string", refusal("{}"));
    assert_eq!("field 'type' must be a string", refusal(r#"{"type":5}"#));
    assert_eq!("field 'type' must be a string", refusal(r#"{"type":null}"#));
}

#[test]
fn refuses_a_lone_surrogate_in_span_text_without_panicking() {
    let span = span("").replace("Kahvi", "\\ud800");
    assert_eq!("frame was not valid JSON", refusal(&dispatch(&span, "")));
}

#[test]
fn refuses_nesting_past_the_parser_depth_even_in_a_field_it_would_ignore() {
    let nested = format!(
        r#"{{"type":"job.cancel","jobId":"a","x":{}{}}}"#,
        "[".repeat(200),
        "]".repeat(200)
    );
    assert_eq!("frame was not valid JSON", refusal(&nested));
}

#[test]
fn counts_text_lengths_in_utf16_units() {
    // A character outside the Basic Multilingual Plane is two units, as the server counts it.
    let emoji = "\\ud83d\\ude00";
    let long_span = span("").replace("Kahvi", &emoji.repeat(257));
    assert_eq!(
        "field 'text' of 514 characters exceeds 512",
        refusal(&dispatch(&long_span, ""))
    );

    let after_emoji = span("").replace("Kahvi", &format!("{emoji}\\u001b"));
    assert_eq!(
        "field 'text' holds U+001B at index 2, which a printer reads as a command",
        refusal(&dispatch(&after_emoji, ""))
    );

    assert_eq!(
        "field 'agentName' must be 0..128 characters, got 130",
        refusal(&format!(
            r#"{{"type":"welcome","protocolVersion":4,"agentId":"a","agentName":"{}","serverTime":"2026-08-18T10:00:00Z"}}"#,
            emoji.repeat(65)
        ))
    );
}

#[test]
fn names_a_non_ascii_symbol_character_by_its_utf16_index() {
    assert_eq!(
        "field 'content' must be ASCII; '\u{9b}' at index 2 cannot be encoded into a symbol this agent can size correctly",
        refusal(&dispatch(
            "",
            r#"{"type":"QR","content":"ab\u009b","size":6}"#
        ))
    );
    // A character outside the Basic Multilingual Plane is quoted whole, at the index of its
    // first UTF-16 unit.
    assert_eq!(
        "field 'content' must be ASCII; '\u{1f600}' at index 2 cannot be encoded into a symbol this agent can size correctly",
        refusal(&dispatch(
            "",
            r#"{"type":"QR","content":"ab\ud83d\ude00","size":6}"#
        ))
    );
}

#[test]
fn refuses_base64_the_server_would_never_write() {
    for data in [
        "gAEA/w=",
        "gAEA/w===",
        "gAEA /w==",
        "gAEA\\n/w==",
        "gAEA\\r\\n/w==",
        "gAEA_w==",
        "gAEA-w==",
        "gAEA/w==\\n",
        "gAEA/w==AA==",
        "=gAEA/w=",
        "gAE=A/w=",
        "gAEA/w==gAEA/w==",
        "gAEA/w",
        "gAEA/x==",
    ] {
        assert_eq!(
            "field 'data' was not valid base64",
            directive(&inline_image(16, 2, data)).unwrap_err().message,
            "{data}"
        );
    }
}

#[test]
fn reports_an_empty_raster_by_its_size() {
    assert_eq!(
        "a 16x2 raster is 4 bytes of one bit per dot, but 0 arrived",
        directive(&inline_image(16, 2, "")).unwrap_err().message
    );
}

#[test]
fn leaves_raw_write_bytes_encoded_for_the_dispatcher() {
    assert_eq!(
        ServerFrame::RawWrite {
            request_id: "r".into(),
            device: "kitchen".into(),
            bytes: "!!".into()
        },
        read(r#"{"type":"raw.write","requestId":"r","device":"kitchen","bytes":"!!"}"#)
    );
}

#[test]
fn checks_fields_in_the_order_the_frame_declares_them() {
    assert_eq!(
        "field 'spans' must be an array",
        refusal(
            r#"{"type":"job.dispatch","job":{"jobId":"j j","device":"k","linefeed":"LF","lines":[{}]}}"#
        )
    );
    assert_eq!(
        "field 'jobId' must be letters, digits, dashes or underscores",
        refusal(
            r#"{"type":"job.dispatch","job":{"jobId":"j j","device":"K","linefeed":"LF","lines":[]}}"#
        )
    );
    assert_eq!(
        "field 'linefeed' has no value 'lf' in Linefeed",
        refusal(
            r#"{"type":"job.dispatch","job":{"jobId":"j","device":"k","linefeed":"lf","lines":[]}}"#
        )
    );
    assert_eq!(
        "field 'requestId' must be letters, digits, dashes or underscores",
        refusal(r#"{"type":"raw.write","requestId":"r r","device":"kitchen","bytes":"AA=="}"#)
    );
    assert_eq!(
        "field 'name' must be lowercase alphanumeric with dashes or underscores, got 'Logo'",
        refusal(
            r#"{"type":"config.sync","devices":[],"assets":[{"name":"Logo","widthDots":16,"heightDots":2,"data":"gAEA/w=="}]}"#
        )
    );
    assert_eq!(
        "field 'widthDots' must be 1..4096, got 0",
        refusal(
            r#"{"type":"config.sync","devices":[],"assets":[{"name":"Logo","widthDots":0,"heightDots":2,"data":"gAEA/w=="}]}"#
        )
    );
}

#[test]
fn names_the_element_that_is_not_an_object() {
    assert_eq!(
        "device must be an object",
        refusal(r#"{"type":"config.sync","devices":[1],"assets":[]}"#)
    );
    assert_eq!(
        "asset must be an object",
        refusal(r#"{"type":"config.sync","devices":[],"assets":[1]}"#)
    );
    assert_eq!(
        "field 'job' must be an object",
        refusal(r#"{"type":"job.dispatch","job":5}"#)
    );
    assert_eq!(
        "line must be an object",
        refusal(
            r#"{"type":"job.dispatch","job":{"jobId":"j","device":"k","linefeed":"LF","lines":[5]}}"#
        )
    );
    assert_eq!("span must be an object", refusal(&dispatch("5", "")));
    assert_eq!("directive must be an object", refusal(&dispatch("", "5")));
    assert_eq!(
        "field 'source' must be an object",
        refusal(&dispatch("", r#"{"type":"IMAGE"}"#))
    );
    assert_eq!(
        "field 'kind' must be a string",
        refusal(&dispatch("", r#"{"type":"IMAGE","source":{}}"#))
    );
    assert_eq!(
        "field 'devices' must be an array",
        refusal(r#"{"type":"config.sync","devices":{},"assets":[]}"#)
    );
    assert_eq!(
        "field 'autoConnect' must be a boolean",
        refusal(
            r#"{"type":"config.sync","devices":[{"name":"k","port":"COM3","baudRate":9600,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,"autoConnect":"true"}],"assets":[]}"#
        )
    );
}

#[test]
fn reads_an_explicitly_null_job_id_as_carrying_none() {
    let frame = read(r#"{"type":"device.test","requestId":"r","device":"kitchen","jobId":null}"#);
    let ServerFrame::DeviceCommand { job_id, .. } = frame else {
        panic!("expected a device command, got {frame:?}");
    };
    assert_eq!(None, job_id);
}

#[test]
fn refuses_a_code128_payload_one_past_its_bound() {
    assert_eq!(
        "field 'content' of 254 characters exceeds the 253 this symbol's command can declare",
        refusal(&dispatch(
            "",
            &format!(
                r#"{{"type":"BARCODE","system":"CODE128","content":"{}"}}"#,
                "A".repeat(254)
            )
        ))
    );
    assert!(
        codec::read(&dispatch(
            "",
            &format!(
                r#"{{"type":"BARCODE","system":"EAN13","content":"{}"}}"#,
                "A".repeat(255)
            )
        ))
        .is_ok()
    );
}

fn server_time(value: &str) -> Result<ServerFrame, ProtocolError> {
    codec::read(&format!(
        r#"{{"type":"welcome","protocolVersion":4,"agentId":"a","agentName":"n","serverTime":"{value}"}}"#
    ))
}

#[test]
fn accepts_every_instant_spelling_the_server_clock_could_produce() {
    for value in [
        "2026-08-18T10:00:00Z",
        "2026-08-18T10:00:00.123Z",
        "2026-08-18T10:00:00.123456789Z",
        "2026-08-18T10:00:00.Z",
        "2026-08-18t10:00:00z",
        "2026-08-18T10:00:00+02:00",
        "2026-08-18T10:00:00+02:00:30",
        "2026-08-18T10:00:00-00:00",
        "2026-08-18T10:00:00+18:00",
        "2026-08-18T10:00:00+00:00:00",
        "2026-08-18T10:00:00.5+02:00",
        "2026-08-18T10:00:00.5-02:30",
        "2026-08-18T23:59:60Z",
        "2026-08-18T24:00:00Z",
        "2024-02-29T00:00:00Z",
        "+10000-01-01T00:00:00Z",
        "+12026-08-18T10:00:00Z",
        "-0001-01-01T00:00:00Z",
        "0000-01-01T00:00:00Z",
        "+1000000000-01-01T00:00:00Z",
        "+1000000000-12-31T23:59:59.999999999Z",
        "+999999999-12-31T23:59:59Z",
        "-999999999-01-01T00:00:00Z",
        "-1000000000-01-01T00:00:00Z",
        "-1000000000-01-01T00:00:00-00:00:01",
        "+1000000000-12-31T23:59:59+00:00:01",
        "+0010000-01-01T00:00:00Z",
        "-10000-01-01T00:00:00Z",
        "2026-12-31T24:00:00Z",
        "2026-08-18T24:00:00+01:00",
        "-0004-02-29T00:00:00Z",
        "+10000-02-29T00:00:00Z",
        "+10400-02-29T00:00:00Z",
        "2026-08-18T10:00:00.123456789+01:00",
        "2026-08-18T10:00:00-18:00",
    ] {
        assert!(server_time(value).is_ok(), "{value}");
    }
}

#[test]
fn refuses_text_that_is_not_an_instant() {
    for value in [
        "2026-08-18T10:00:00.1234567891Z",
        "2026-08-18T10:00Z",
        "2026-08-18T10:00:00+0200",
        "2026-08-18T10:00:00+02",
        "2026-08-18T10:00:00+19:00",
        "2026-08-18T10:00:00+18:00:01",
        "2026-08-18T10:00:00",
        "2026-08-18T23:58:60Z",
        "2026-08-18T10:00:60Z",
        "2026-08-18T24:00:01Z",
        "2026-08-18T24:00:00.5Z",
        "2026-02-29T00:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-00-10T00:00:00Z",
        "2026-08-00T00:00:00Z",
        "10000-01-01T00:00:00Z",
        "+2026-08-18T10:00:00Z",
        "-0000-01-01T00:00:00Z",
        "-001-01-01T00:00:00Z",
        "2026-8-18T10:00:00Z",
        "2026-08-18 10:00:00Z",
        " 2026-08-18T10:00:00Z",
        "2026-08-18T10:00:00Z ",
        "2026-08-18T10:00:00,5Z",
        "2026-08-18T10:00:00UTC",
        "2026-08-18T10:00:00GMT",
        "2026-08-18T10:00:00+02:00:3",
        "2026-08-18T10:00:00+02:60",
        "+1000000001-01-01T00:00:00Z",
        "-1000000000-01-01T00:00:00+00:00:01",
        "+12345678901-01-01T00:00:00Z",
        "２０２６-08-18T10:00:00Z",
        "+1000000000-12-31T23:59:59-00:00:01",
        "+10100-02-29T00:00:00Z",
        "-0001-02-29T00:00:00Z",
        "2026-08-18T10:00:00Zz",
        "2026-08-18T10:00:00+24:00",
        "2026-08-18T10:00:00+99:00",
        "2026-08-18T10:00:00+02:00:60",
        "2026-08-18T10:00:00+02:00:",
        "2026-08-18T10:00:00+2:00",
        "2026-08-18T10:00:00+02:0",
        "2026-08-18T10:00:00-18:00:01",
        "2026-08-18T1:00:00Z",
        "2026-08-18T10:0:00Z",
        "2026-08-18T10:00:0Z",
        "00002026-08-18T10:00:00Z",
    ] {
        let Err(error) = server_time(value) else {
            panic!("expected {value} to be refused");
        };
        assert_eq!(
            format!("field 'serverTime' must be an ISO-8601 instant, got '{value}'"),
            error.message
        );
    }
}

#[test]
fn echoes_refused_text_as_the_server_sent_it() {
    // The codec quotes what it refused verbatim. Whoever logs the refusal renders it safely.
    assert_eq!(
        "field 'serverTime' must be an ISO-8601 instant, got 'x\ny{RED}'",
        refusal(
            r#"{"type":"welcome","protocolVersion":4,"agentId":"a","agentName":"n","serverTime":"x\ny{RED}"}"#
        )
    );
    assert_eq!("unknown frame type 'a\nb'", refusal(r#"{"type":"a\nb"}"#));
}

// -----------------------------------------------------------------
// The exact text the writer produces
// -----------------------------------------------------------------

#[test]
fn writes_every_frame_with_the_same_keys_in_the_same_order_as_before() {
    let hello = |outstanding| {
        codec::write(&AgentFrame::Hello(Hello {
            protocol_version: 4,
            agent_version: "1.0.0".into(),
            platform: "linux-x64".into(),
            hostname: "kitchen-pi".into(),
            outstanding,
        }))
    };
    assert_eq!(
        r#"{"protocolVersion":4,"agentVersion":"1.0.0","platform":"linux-x64","hostname":"kitchen-pi","type":"hello"}"#,
        hello(None)
    );
    assert_eq!(
        r#"{"protocolVersion":4,"agentVersion":"1.0.0","platform":"linux-x64","hostname":"kitchen-pi","outstanding":["a","b"],"type":"hello"}"#,
        hello(Some(vec!["a".into(), "b".into()]))
    );
    assert_eq!(
        r#"{"protocolVersion":4,"agentVersion":"1.0.0","platform":"linux-x64","hostname":"kitchen-pi","outstanding":[],"type":"hello"}"#,
        hello(Some(Vec::new()))
    );
    assert_eq!(
        r#"{"jobId":"job-1","status":"QUEUED","at":"2026-08-18T10:00:00Z","type":"job.update"}"#,
        codec::write(&AgentFrame::JobUpdate(JobUpdate::of(
            "job-1",
            JobState::Queued,
            "2026-08-18T10:00:00Z"
        )))
    );
    assert_eq!(
        r#"{"jobId":"job-1","status":"FAILED","at":"2026-08-18T10:00:00.000Z","lines":12,"bytes":418,"errorCode":"print_failed","errorMessage":"boom","type":"job.update"}"#,
        codec::write(&AgentFrame::JobUpdate(JobUpdate {
            job_id: "job-1".into(),
            status: JobState::Failed,
            at: "2026-08-18T10:00:00.000Z".into(),
            lines: Some(12),
            bytes: Some(418),
            error_code: Some("print_failed".into()),
            error_message: Some("boom".into()),
        }))
    );
    assert_eq!(
        r#"{"requestId":"req-1","ports":[{"name":"COM3","description":"USB Serial","vendorId":6790,"productId":29987,"serialNumber":"ABC123","connection":"SERIAL"}],"type":"ports.result"}"#,
        codec::write(&AgentFrame::PortsResult(PortsResult {
            request_id: "req-1".into(),
            ports: vec![SerialPort {
                name: "COM3".into(),
                description: "USB Serial".into(),
                vendor_id: 0x1a86,
                product_id: 0x7523,
                serial_number: "ABC123".into(),
                connection: Connection::Serial,
            }],
        }))
    );
    assert_eq!(
        r#"{"requestId":"req-1","ports":[],"type":"ports.result"}"#,
        codec::write(&AgentFrame::PortsResult(PortsResult {
            request_id: "req-1".into(),
            ports: Vec::new(),
        }))
    );
    assert_eq!(
        r#"{"requestId":"req-1","ok":false,"message":"Could not open COM3","type":"command.result"}"#,
        codec::write(&AgentFrame::CommandResult(CommandResult {
            request_id: "req-1".into(),
            ok: false,
            message: Some("Could not open COM3".into()),
        }))
    );
    assert_eq!(
        r#"{"requestId":"req-1","ok":true,"type":"command.result"}"#,
        codec::write(&AgentFrame::CommandResult(CommandResult {
            request_id: "req-1".into(),
            ok: true,
            message: None,
        }))
    );
    assert_eq!(
        r#"{"devices":[{"name":"kitchen","connection":"CONNECTED","paused":false,"queueDepth":3}],"type":"status.report"}"#,
        codec::write(&AgentFrame::StatusReport(StatusReport {
            devices: vec![DeviceStatus {
                name: "kitchen".into(),
                connection: ConnectionStatus::Connected,
                paused: false,
                queue_depth: 3,
            }],
        }))
    );
    assert_eq!(
        r#"{"level":"WARN","message":"msg","at":"2026-08-18T10:00:00.000Z","type":"log"}"#,
        codec::write(&AgentFrame::Log(LogLine {
            level: LogLevel::Warn,
            message: "msg".into(),
            device: None,
            at: "2026-08-18T10:00:00.000Z".into(),
        }))
    );
    assert_eq!(
        r#"{"level":"INFO","message":"msg","device":"kitchen","at":"2026-08-18T10:00:00.000Z","type":"log"}"#,
        codec::write(&AgentFrame::Log(LogLine {
            level: LogLevel::Info,
            message: "msg".into(),
            device: Some("kitchen".into()),
            at: "2026-08-18T10:00:00.000Z".into(),
        }))
    );
}

#[test]
fn escapes_strings_the_same_way_as_before() {
    let json = codec::write(&AgentFrame::CommandResult(CommandResult {
        request_id: "r".into(),
        ok: true,
        message: Some(
            "<a href='x'>&=</a> \" \\ / \t\n\r\u{8}\u{c} \u{1} \u{1f} \u{7f} \u{80} \u{9b} \u{2028} \u{2029} \u{e4} \u{1f600}"
                .into(),
        ),
    }));

    assert_eq!(
        "{\"requestId\":\"r\",\"ok\":true,\"message\":\"\\u003ca href\\u003d\\u0027x\\u0027\\u003e\\u0026\\u003d\\u003c/a\\u003e \\\" \\\\ / \\t\\n\\r\\b\\f \\u0001 \\u001f \u{7f} \u{80} \u{9b} \\u2028 \\u2029 \u{e4} \u{1f600}\",\"type\":\"command.result\"}",
        json
    );
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        "<a href='x'>&=</a> \" \\ / \t\n\r\u{8}\u{c} \u{1} \u{1f} \u{7f} \u{80} \u{9b} \u{2028} \u{2029} \u{e4} \u{1f600}",
        parsed["message"]
    );
}

#[test]
fn names_each_frame_by_its_wire_type() {
    assert_eq!(
        "hello",
        AgentFrame::Hello(Hello {
            protocol_version: 4,
            agent_version: String::new(),
            platform: String::new(),
            hostname: String::new(),
            outstanding: None,
        })
        .type_name()
    );
    assert_eq!(
        "log",
        AgentFrame::Log(LogLine {
            level: LogLevel::Info,
            message: String::new(),
            device: None,
            at: String::new(),
        })
        .type_name()
    );
    assert_eq!(
        "job.cancel",
        ServerFrame::JobCancel { job_id: "a".into() }.type_name()
    );
    assert_eq!(4, PROTOCOL_VERSION);
}
