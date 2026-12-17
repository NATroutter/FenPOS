//! Built-in settings and the checks applied when a device is built.

use std::time::Duration;

use fenpos_agent::device::settings::{LimitSettings, PrintSettings};
use fenpos_agent::enums::{Codepage, Linefeed, UnsupportedPolicy};
use fenpos_agent::print::settings::{AgentSettings, JobSettings};

#[test]
fn limits_default_to_the_built_in_ceilings() {
    let limits = LimitSettings::DEFAULTS;
    assert_eq!(limits.max_line_chars, 256);
    assert_eq!(limits.max_total_chars, 16384);
    assert_eq!(limits.max_output_lines, 300);
    assert_eq!(limits.max_queue_depth, 100);
}

#[test]
fn changes_only_the_queue_depth() {
    let limits = LimitSettings::DEFAULTS.with_max_queue_depth(10);
    assert_eq!(
        limits,
        LimitSettings {
            max_queue_depth: 10,
            ..LimitSettings::DEFAULTS
        }
    );
}

#[test]
fn job_settings_default_small() {
    assert_eq!(JobSettings::DEFAULTS.retention, Duration::from_secs(600));
    assert_eq!(JobSettings::DEFAULTS.max_records, 500);
    assert_eq!(
        JobSettings::DEFAULTS.shutdown_grace,
        Duration::from_secs(10)
    );
}

#[test]
fn agent_settings_default_to_the_old_fixed_values() {
    assert_eq!(
        AgentSettings::DEFAULTS.status_interval,
        Duration::from_secs(30)
    );
    assert_eq!(
        AgentSettings::DEFAULTS.eviction_interval,
        Duration::from_secs(60)
    );
    assert_eq!(
        AgentSettings::DEFAULTS.queue_poll,
        Duration::from_millis(100)
    );
}

#[test]
fn refuses_a_device_with_no_columns() {
    let refused = PrintSettings::new(
        0,
        Codepage::Cp858,
        UnsupportedPolicy::Reject,
        true,
        Linefeed::Lf,
    );
    assert!(refused.is_err());
    assert!(PrintSettings::local(0, Codepage::Cp858).is_err());
}

#[test]
fn applies_the_local_policy_to_a_device_from_the_server() {
    let print = PrintSettings::local(42, Codepage::Cp437).unwrap();
    assert_eq!(print.columns(), 42);
    assert_eq!(print.codepage(), Codepage::Cp437);
    assert_eq!(print.on_unsupported(), UnsupportedPolicy::Reject);
    assert!(print.default_wrap());
    assert_eq!(print.default_linefeed(), Linefeed::Lf);
}
