//! Every console command against a whole agent over fake ports, checking the exact text it prints.

mod support;

use std::io;
use std::time::Duration;

use fenpos_agent::link::client::LinkState;
use fenpos_agent::serial::system::PortInfo;
use support::console_harness::{ConsoleHarness, device, logged, queued_id};
use support::fake_pair_server::FakePairServer;
use support::fake_ports::{WriteMode, eventually, usb_port, usb_printer_port};

const CODE: &str = "AG7K-2M9P-X4TR";
const TOKEN: &str = "tok-console-0123456789-secret";

fn with_kitchen(tag: &str) -> ConsoleHarness {
    let harness = ConsoleHarness::start(tag);
    harness.configure(vec![device("kitchen")]);
    harness
}

/// Starts a job that holds the kitchen printer mid-write, so jobs printed after it stay queued.
/// A paused queue would refuse them instead. Returns the holding job's id.
fn hold_the_printer(harness: &ConsoleHarness) -> String {
    harness
        .ports
        .set_write_mode(WriteMode::Stall(Duration::from_millis(1500)));
    let id = queued_id(&harness.run("print kitchen holder")[0]);
    assert!(
        harness
            .ports
            .await_writes_started(1, Duration::from_secs(5)),
        "the holding job never started printing"
    );
    id
}

#[test]
fn help_lists_every_command_sorted_and_aligned() {
    let harness = ConsoleHarness::start("help");
    let commands = [
        ("cancel", "Cancel a queued job"),
        ("clear", "Cancel every queued job for a device"),
        ("connect", "Open a device's serial port"),
        ("devices", "List this agent's printers and their state"),
        ("disconnect", "Close a device's serial port"),
        ("help", "List commands, or show detail for one"),
        ("job", "Show detail for one job"),
        ("jobs", "List recent jobs, newest first"),
        ("link", "Show the connection to the server"),
        (
            "pair",
            "Claim this agent for a server using a code from the panel",
        ),
        ("pause", "Stop a device printing, keeping its queue"),
        ("print", "Print one line of text, markup allowed"),
        (
            "raw",
            "Write raw hex bytes to a device, bypassing validation",
        ),
        ("resume", "Resume a paused device"),
        (
            "scan",
            "List serial and USB printer ports visible to the system",
        ),
        ("status", "Show uptime, pairing, devices and job totals"),
        ("stop", "Drain in-flight jobs and shut down"),
        ("test", "Print a page exercising width, styles and codepage"),
        ("unpair", "Forget this agent's credential and disconnect"),
        ("version", "Show the running version"),
    ];
    // Names are padded to the longest, "disconnect".
    let mut expected = vec!["Commands:".to_string()];
    expected.extend(
        commands
            .iter()
            .map(|(name, description)| format!("  {name:<10}  {description}")),
    );
    expected.push("Type 'help <command>' for usage.".to_string());

    assert_eq!(harness.run("help"), expected);
    assert_eq!(harness.run("?"), expected);
    assert_eq!(expected[5], "  disconnect  Close a device's serial port");
    assert_eq!(expected[1], "  cancel      Cancel a queued job");
}

#[test]
fn help_describes_one_command() {
    let harness = ConsoleHarness::start("help-one");

    assert_eq!(
        harness.run("help stop"),
        [
            "stop - Drain in-flight jobs and shut down",
            "  Usage: stop",
            "  Aliases: exit, quit",
        ]
    );
    assert_eq!(
        harness.run("help EXIT"),
        [
            "stop - Drain in-flight jobs and shut down",
            "  Usage: stop",
            "  Aliases: exit, quit",
        ]
    );
    assert_eq!(
        harness.run("help raw"),
        [
            "raw - Write raw hex bytes to a device, bypassing validation",
            "  Usage: raw <device> <hex bytes, e.g. 1B 40 1D 56 00>",
        ]
    );
    assert_eq!(harness.run("help nope"), ["Unknown command 'nope'."]);
}

#[test]
fn help_completes_command_names() {
    let harness = ConsoleHarness::start("help-complete");
    let registry = fenpos_agent::console::manager::CommandRegistry::standard();

    let names = registry.completions_for(&["help", ""], 1, &harness.agent);

    assert_eq!(names.len(), 20);
    assert!(names.contains(&"stop".to_string()));
    assert!(!names.contains(&"exit".to_string()));
}

#[test]
fn version_names_the_build() {
    let harness = ConsoleHarness::start("version");

    let printed = harness.run("version");

    assert_eq!(printed.len(), 1);
    assert!(
        printed[0].starts_with(&format!("FenPOS agent {} (", fenpos_agent::VERSION)),
        "{printed:?}"
    );
    assert!(printed[0].ends_with(')'), "{printed:?}");
}

#[test]
fn status_summarises_an_unpaired_agent() {
    let harness = ConsoleHarness::start("status");

    let printed = harness.run("status");

    assert_eq!(printed.len(), 6, "{printed:?}");
    assert_eq!(
        printed[0],
        format!("FenPOS agent {}", fenpos_agent::VERSION)
    );
    assert!(
        printed[1].starts_with("  Uptime:   ") && printed[1].ends_with('s'),
        "{printed:?}"
    );
    assert_eq!(printed[2], "  Paired:   no (run 'pair <url> <code>')");
    assert_eq!(printed[3], "  Devices:  0");
    assert_eq!(
        printed[4],
        "  Jobs:     0 queued, 0 printing, 0 completed, 0 failed, 0 cancelled"
    );
    assert_eq!(printed[5], "  (job counts cover the retention window only)");
}

#[test]
fn status_counts_devices_and_jobs() {
    let harness = with_kitchen("status-jobs");
    hold_the_printer(&harness);
    harness.run("print kitchen two");
    let cancelled = queued_id(&harness.run("print kitchen three")[0]);
    harness.run(&format!("cancel {cancelled}"));

    let printed = harness.run("status");

    assert_eq!(printed[3], "  Devices:  1");
    assert_eq!(
        printed[4],
        "  Jobs:     1 queued, 1 printing, 0 completed, 0 failed, 1 cancelled"
    );
}

#[test]
fn link_explains_an_unpaired_agent() {
    let harness = ConsoleHarness::start("link");

    assert_eq!(
        harness.run("link"),
        [
            "Link:   not paired",
            "Server: -",
            "Run 'pair <server-url> <code>' with a code from the panel, under Agents.",
        ]
    );
}

#[test]
fn pair_without_arguments_shows_an_example() {
    let harness = ConsoleHarness::start("pair-usage");

    assert_eq!(
        harness.run("pair https://fenpos.example.com"),
        [
            "Usage: pair <server-url> <code>",
            "Generate a code in the panel under Agents, then run for example:",
            "  pair https://fenpos.example.com AG7K-2M9P-X4TR",
        ]
    );
}

#[test]
fn pair_stores_the_credential_starts_the_link_and_refuses_a_second_pairing() {
    let harness = ConsoleHarness::start("pair");
    let server = harness.block_on(FakePairServer::start());
    server.respond_with_grant("agent-1", "Front till", TOKEN);
    let url = server.base_url();

    let printed = harness.run(&format!("pair {url} {CODE}"));

    assert_eq!(
        printed,
        [
            format!("Paired as 'Front till' to {url}."),
            "Connecting; run 'link' to see the connection state.".to_string(),
        ]
    );
    let identity = harness.agent.pairing().identity().expect("stored");
    assert_eq!(identity.server_url, url);
    assert_ne!(harness.agent.link().state(), LinkState::Unpaired);

    let again = harness.run(&format!("pair {url} {CODE}"));
    assert_eq!(
        again,
        [
            format!("Already paired as 'Front till' to {url}."),
            "Run 'unpair' first if you mean to pair with a different server.".to_string(),
        ]
    );

    let everything: Vec<String> = printed.into_iter().chain(again).chain(logged()).collect();
    assert!(
        everything
            .iter()
            .all(|line| !line.contains(TOKEN) && !line.contains(CODE)),
        "the code or the token was printed: {everything:#?}"
    );
}

#[test]
fn pair_reports_a_refused_code() {
    let harness = ConsoleHarness::start("pair-refused");
    let server = harness.block_on(FakePairServer::start());
    server.respond(400, r#"{"error":{"code":"invalid_code","message":"bad"}}"#);

    let printed = harness.run(&format!("pair {} {CODE}", server.base_url()));

    assert_eq!(printed.len(), 1, "{printed:?}");
    assert!(!printed[0].contains(CODE), "{printed:?}");
    assert!(harness.agent.pairing().identity().is_none());
}

#[test]
fn unpair_without_a_credential_says_so() {
    let harness = ConsoleHarness::start("unpair-none");

    assert_eq!(harness.run("unpair"), ["This agent is not paired."]);
}

#[test]
fn unpair_forgets_the_credential_stops_the_link_and_releases_the_devices() {
    let harness = with_kitchen("unpair");
    let server = harness.block_on(FakePairServer::start());
    server.respond_with_grant("agent-1", "Front till", TOKEN);
    let url = server.base_url();
    harness.run(&format!("pair {url} {CODE}"));

    let printed = harness.run("unpair");

    assert_eq!(
        printed,
        [
            format!("Unpaired from {url}."),
            "The server still lists this agent; remove it there too, under Agents.".to_string(),
        ]
    );
    assert!(harness.agent.pairing().identity().is_none());
    assert_eq!(harness.agent.link().state(), LinkState::Stopped);
    assert_eq!(harness.agent.registry().size(), 0);
    assert!(harness.agent.connections().device_names().is_empty());
}

#[test]
fn scan_prints_the_port_table() {
    let mut long = usb_port("ttyUSB1", None);
    long.description = "A very long adapter description here".to_string();
    let bare = PortInfo {
        name: "ttyS0".to_string(),
        description: String::new(),
        vendor_id: 0,
        product_id: 0,
        serial_number: Some("  ".to_string()),
        connection: fenpos_agent::enums::Connection::Serial,
    };
    let harness = ConsoleHarness::start_with(
        "scan",
        vec![
            usb_port("ttyUSB0", Some("A1")),
            long,
            bare,
            usb_printer_port("usb/lp0", Some("P7")),
        ],
        &[],
    );

    // Columns of 12, 28 and 16 characters, the description cut to 27 plus an ellipsis.
    assert_eq!(
        harness.run("scan"),
        [
            format!(
                "{:<12} {:<28} {:<10} {:<16} {}",
                "PORT", "DESCRIPTION", "VID:PID", "SERIAL", "KIND"
            ),
            format!(
                "{:<12} {:<28} 0403:6001 {:<16} serial",
                "ttyUSB0", "FT232R USB UART", "A1"
            ),
            format!(
                "ttyUSB1      A very long adapter descrip… 0403:6001 {:<16} serial",
                "-"
            ),
            format!("{:<12} {:<28} 0000:0000 {:<16} serial", "ttyS0", "-", "-"),
            format!(
                "{:<12} {:<28} 0416:5011 {:<16} USB printer",
                "usb/lp0", "POS58 Printer", "P7"
            ),
        ]
    );
}

#[test]
fn scan_with_no_ports_says_so() {
    let harness = ConsoleHarness::start_with("scan-none", Vec::new(), &[]);

    assert_eq!(harness.run("scan"), ["No printer ports found."]);
}

#[test]
fn devices_prints_its_table() {
    let harness = ConsoleHarness::start("devices");
    assert_eq!(
        harness.run("devices"),
        ["No devices. The server pushes them once this agent is paired and linked."]
    );

    harness.configure(vec![device("kitchen")]);
    hold_the_printer(&harness);
    harness.run("print kitchen hello");
    harness.run("pause kitchen");

    assert_eq!(
        harness.run("devices"),
        [
            format!(
                "{:<12} {:<14} {:<14} {:>5} {:<9} {:>6} {}",
                "NAME", "PORT", "STATE", "COLS", "CODEPAGE", "QUEUE", "PAUSED"
            ),
            format!(
                "{:<12} {:<14} {:<14} {:>5} {:<9} {:>6} {}",
                "kitchen", "ttyUSB0", "CONNECTED", 32, "CP858", 1, "yes"
            ),
        ]
    );
}

#[test]
fn device_commands_explain_a_missing_or_unknown_device() {
    let harness = ConsoleHarness::start("unknown-device");

    assert_eq!(harness.run("connect"), ["Usage: connect <device>"]);
    assert_eq!(
        harness.run("connect bar"),
        ["Unknown device 'bar'. This agent has no devices yet."]
    );

    harness.configure(vec![device("kitchen"), device("bar-1")]);
    assert_eq!(
        harness.run("pause bar"),
        ["Unknown device 'bar'. Known: kitchen, bar-1"]
    );
}

#[test]
fn device_commands_complete_device_names() {
    let harness = with_kitchen("complete-device");
    let registry = fenpos_agent::console::manager::CommandRegistry::standard();

    for command in [
        "connect",
        "disconnect",
        "pause",
        "resume",
        "clear",
        "test",
        "print",
        "raw",
        "jobs",
    ] {
        assert_eq!(
            registry.completions_for(&[command, ""], 1, &harness.agent),
            ["kitchen"],
            "{command}"
        );
        assert!(
            registry
                .completions_for(&[command, "kitchen", ""], 2, &harness.agent)
                .is_empty(),
            "{command}"
        );
    }
    assert!(
        registry
            .completions_for(&["status", ""], 1, &harness.agent)
            .is_empty()
    );
}

#[test]
fn connect_and_disconnect_report_the_new_state() {
    let harness = with_kitchen("connect");

    assert_eq!(harness.run("disconnect kitchen"), ["kitchen: Disconnected"]);
    assert_eq!(harness.run("connect kitchen"), ["kitchen: Connected"]);

    harness.ports.set_ports(Vec::new());
    harness.run("disconnect kitchen");
    assert_eq!(
        harness.run("connect kitchen"),
        ["kitchen: Device not found"]
    );
}

#[test]
fn jobs_lists_recent_jobs() {
    let harness = with_kitchen("jobs");
    assert_eq!(
        harness.run("jobs"),
        ["No jobs within the retention window."]
    );

    let holder = hold_the_printer(&harness);
    let id = queued_id(&harness.run("print kitchen hello")[0]);

    let printed = harness.run("jobs kitchen");
    assert_eq!(printed.len(), 3, "{printed:?}");
    assert_eq!(
        printed[0],
        format!(
            "{:<10} {:<12} {:<10} {:>6} {:>8} {}",
            "ID", "DEVICE", "STATE", "LINES", "BYTES", "AGE"
        )
    );
    let job = harness.agent.print_service().jobs().find(&id).unwrap();
    let expected_prefix = format!(
        "{:<10} {:<12} {:<10} {:>6} {:>8} ",
        id,
        "kitchen",
        "QUEUED",
        1,
        job.byte_count()
    );
    // Newest first, so the job behind the one printing comes first.
    assert!(printed[1].starts_with(&expected_prefix), "{printed:?}");
    assert!(printed[1].ends_with('s'), "{printed:?}");
    assert!(
        printed[2].starts_with(&format!("{holder:<10} kitchen      PRINTING ")),
        "{printed:?}"
    );
    assert_eq!(harness.run("jobs").len(), 3);
    assert_eq!(
        harness.run("jobs nope"),
        ["Unknown device 'nope'. Known: kitchen"]
    );
}

#[test]
fn jobs_shows_twenty_and_counts_the_rest() {
    let harness = ConsoleHarness::start("jobs-many");
    let mut kitchen = device("kitchen");
    kitchen.max_queue_depth = 30;
    harness.configure(vec![kitchen]);
    hold_the_printer(&harness);
    for n in 0..22 {
        harness.run(&format!("print kitchen line {n}"));
    }

    let printed = harness.run("jobs");

    assert_eq!(printed.len(), 22, "{printed:?}");
    assert_eq!(printed[21], "... 3 more; use 'job <id>' for detail.");
}

#[test]
fn job_shows_one_job_in_detail() {
    let harness = with_kitchen("job");
    assert_eq!(harness.run("job"), ["Usage: job <id>"]);
    assert_eq!(
        harness.run("job nope"),
        ["No job 'nope'; it may have passed its retention window."]
    );

    hold_the_printer(&harness);
    let id = queued_id(&harness.run("print kitchen hello")[0]);
    harness.run(&format!("cancel {id}"));
    let job = harness.agent.print_service().jobs().find(&id).unwrap();

    let printed = harness.run(&format!("job {id}"));

    let queued = job
        .submitted_at()
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    let finished = job
        .finished_at()
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    assert_eq!(
        printed,
        [
            format!("Job {id}"),
            "  Device:   kitchen".to_string(),
            "  State:    CANCELLED".to_string(),
            format!("  Queued:   {queued}"),
            "  Started:  -".to_string(),
            format!("  Finished: {finished}"),
            format!("  Size:     1 lines, {} bytes", job.byte_count()),
        ]
    );
}

#[test]
fn job_shows_why_a_job_failed() {
    let harness = with_kitchen("job-failed");
    harness
        .ports
        .set_write_mode(WriteMode::Fail(io::ErrorKind::BrokenPipe));
    let id = queued_id(&harness.run("print kitchen hello")[0]);
    let job = harness.agent.print_service().jobs().find(&id).unwrap();
    assert!(eventually(Duration::from_secs(5), || job.is_terminal()));

    let printed = harness.run(&format!("job {id}"));

    assert_eq!(printed[2], "  State:    FAILED");
    assert_eq!(
        printed.last().unwrap(),
        &format!("  Failure:  {}", job.error().unwrap())
    );
}

#[test]
fn cancel_withdraws_a_queued_job_only() {
    let harness = with_kitchen("cancel");
    let holder = hold_the_printer(&harness);
    let id = queued_id(&harness.run("print kitchen hello")[0]);
    let registry = fenpos_agent::console::manager::CommandRegistry::standard();
    // Every job not yet finished, newest first.
    assert_eq!(
        registry.completions_for(&["cancel", ""], 1, &harness.agent),
        [id.clone(), holder.clone()]
    );
    assert_eq!(
        harness.run(&format!("cancel {holder}")),
        [format!("Cannot cancel {holder}; it is already printing.")]
    );

    assert_eq!(
        harness.run(&format!("cancel {id}")),
        [format!("Cancelled {id}.")]
    );
    assert_eq!(
        harness.run(&format!("cancel {id}")),
        [format!("Cannot cancel {id}; it is already cancelled.")]
    );
    assert_eq!(harness.run("cancel nope"), ["No job 'nope'."]);
    assert_eq!(harness.run("cancel"), ["Usage: cancel <id>"]);
    assert!(
        !registry
            .completions_for(&["cancel", ""], 1, &harness.agent)
            .contains(&id)
    );
    assert_eq!(
        registry.completions_for(&["job", ""], 1, &harness.agent),
        [id, holder]
    );
}

#[test]
fn pause_and_resume_report_the_queue() {
    let harness = with_kitchen("pause");

    assert_eq!(
        harness.run("pause kitchen"),
        ["kitchen paused; 0 job(s) still queued. New requests will be refused until 'resume'."]
    );
    let refused = harness.run("print kitchen refused");
    assert!(refused[0].starts_with("Rejected ("), "{refused:?}");
    assert_eq!(
        harness.run("resume kitchen"),
        ["kitchen resumed; 0 job(s) will now print."]
    );

    hold_the_printer(&harness);
    harness.run("print kitchen hello");
    assert_eq!(
        harness.run("pause kitchen"),
        ["kitchen paused; 1 job(s) still queued. New requests will be refused until 'resume'."]
    );
    assert_eq!(
        harness.run("resume kitchen"),
        ["kitchen resumed; 1 job(s) will now print."]
    );
    assert!(eventually(Duration::from_secs(10), || {
        String::from_utf8_lossy(&harness.ports.written()).contains("hello")
    }));
}

#[test]
fn clear_cancels_everything_queued() {
    let harness = with_kitchen("clear");
    hold_the_printer(&harness);
    harness.run("print kitchen one");
    harness.run("print kitchen two");

    assert_eq!(
        harness.run("clear kitchen"),
        ["Cancelled 2 queued job(s) for kitchen."]
    );
    assert_eq!(
        harness.run("clear kitchen"),
        ["Cancelled 0 queued job(s) for kitchen."]
    );
}

#[test]
fn test_queues_a_test_page() {
    let harness = with_kitchen("test-page");

    let printed = harness.run("test kitchen");

    assert_eq!(printed.len(), 1);
    assert!(
        printed[0].starts_with("Queued test page ") && printed[0].ends_with(" on kitchen."),
        "{printed:?}"
    );
    assert!(eventually(Duration::from_secs(5), || {
        harness.ports.written().len() > 100
    }));
}

#[test]
fn print_queues_one_line_through_the_compile_path() {
    let harness = with_kitchen("print");
    assert_eq!(
        harness.run("print kitchen"),
        ["Usage: print <device> <text...>"]
    );

    let printed = harness.run("print kitchen hello   \"quoted\" world");

    assert_eq!(printed.len(), 1);
    assert!(
        printed[0].starts_with("Queued ") && printed[0].ends_with(" on kitchen."),
        "{printed:?}"
    );
    assert!(eventually(Duration::from_secs(5), || {
        String::from_utf8_lossy(&harness.ports.written()).contains("hello \"quoted\" world")
    }));
}

#[test]
fn print_reports_a_rejected_request() {
    let harness = with_kitchen("print-rejected");

    let printed = harness.run("print kitchen 日本");

    assert_eq!(printed.len(), 1);
    assert!(printed[0].starts_with("Rejected ("), "{printed:?}");
}

#[test]
fn raw_writes_hex_bytes_and_logs_a_warning() {
    let harness = with_kitchen("raw");

    let printed = harness.run("raw kitchen 1B 40 0x0a +7f");

    assert_eq!(printed, ["Wrote 4 byte(s) to kitchen."]);
    assert!(harness.ports.written().ends_with(&[0x1B, 0x40, 0x0A, 0x7F]));
    assert!(
        logged().iter().any(|line| line.contains("[WARN]")
            && line.contains("Raw write of 4 bytes to kitchen from the console")),
        "no warning in {:#?}",
        logged()
    );
}

#[test]
fn raw_is_not_rate_limited() {
    let harness = with_kitchen("raw-burst");

    for _ in 0..15 {
        assert_eq!(
            harness.run("raw kitchen 00"),
            ["Wrote 1 byte(s) to kitchen."]
        );
    }
    assert_eq!(harness.ports.written().len(), 15);
}

#[test]
fn raw_rejects_what_is_not_a_byte() {
    let harness = with_kitchen("raw-invalid");

    assert_eq!(
        harness.run("raw kitchen"),
        ["Usage: raw <device> <hex bytes, e.g. 1B 40 1D 56 00>"]
    );
    assert_eq!(harness.run("raw kitchen 1B zz"), ["'zz' is not a hex byte"]);
    assert_eq!(harness.run("raw kitchen 0x"), ["'0x' is not a hex byte"]);
    assert_eq!(harness.run("raw kitchen 100"), ["'100' is outside 00..FF"]);
    assert_eq!(harness.run("raw kitchen -1"), ["'-1' is outside 00..FF"]);
    assert_eq!(
        harness.run("raw kitchen 1FFFFFFFF"),
        ["'1FFFFFFFF' is not a hex byte"]
    );
    assert_eq!(
        harness.run("raw nope 1B"),
        ["Unknown device 'nope'. Known: kitchen"]
    );
    assert!(harness.ports.written().is_empty());
}

#[test]
fn raw_reports_a_failed_write() {
    let harness = with_kitchen("raw-failed");
    harness.run("disconnect kitchen");

    assert_eq!(
        harness.run("raw kitchen 1B"),
        ["Write failed: [kitchen] Port is not open"]
    );
}

#[test]
fn a_command_on_a_device_without_a_queue_fails_without_taking_the_console_down() {
    let harness = ConsoleHarness::start("no-queue");
    let mut kitchen = device("kitchen");
    kitchen.max_queue_depth = 0;
    harness.configure(vec![kitchen]);

    assert_eq!(
        harness.run("pause kitchen"),
        ["Command failed: No queue for device kitchen"]
    );
    assert_eq!(harness.run("link")[0], "Link:   not paired");
}

#[test]
fn an_unknown_command_suggests_the_nearest_name() {
    let harness = ConsoleHarness::start("unknown");

    assert_eq!(
        harness.run("devcies"),
        ["Unknown command 'devcies'. Did you mean 'devices'?"]
    );
    assert_eq!(
        harness.run("stauts"),
        ["Unknown command 'stauts'. Did you mean 'status'?"]
    );
    assert_eq!(
        harness.run("xyzzyplughfoo"),
        ["Unknown command 'xyzzyplughfoo'."]
    );
}

#[test]
fn stop_shuts_the_agent_down() {
    for line in ["stop", "exit", "QUIT"] {
        let harness = ConsoleHarness::start("stop");

        assert_eq!(harness.run(line), ["Stopping; draining in-flight jobs..."]);

        let agent = harness.agent.clone();
        harness.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), agent.wait())
                .await
                .expect("the agent stopped")
        });
        assert_eq!(harness.agent.link().state(), LinkState::Stopped);
    }
}
