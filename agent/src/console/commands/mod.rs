//! The built-in commands, one per file, and what the device commands share.

mod cancel;
mod clear;
mod connect;
mod devices;
mod disconnect;
pub(crate) mod help;
mod job;
mod jobs;
mod link;
mod pair;
mod pause;
mod print;
mod raw;
mod resume;
mod scan;
mod status;
mod stop;
mod test;
mod unpair;
mod version;

use std::future::Future;

use chrono::{DateTime, SecondsFormat, Utc};
use tokio::runtime::Handle;

use super::Command;
use super::output::ConsoleOutput;
use crate::agent::Agent;
use crate::device::settings::Device;

/// Every built-in command, in the order `help` completes them and a typo is matched against.
pub(crate) fn standard(index: help::Index) -> Vec<Box<dyn Command>> {
    vec![
        Box::new(help::Help::new(index)),
        Box::new(version::Version),
        Box::new(status::Status),
        Box::new(link::Link),
        Box::new(pair::Pair),
        Box::new(unpair::Unpair),
        Box::new(scan::Scan),
        Box::new(devices::Devices),
        Box::new(connect::Connect),
        Box::new(disconnect::Disconnect),
        Box::new(jobs::Jobs),
        Box::new(job::Job),
        Box::new(cancel::Cancel),
        Box::new(pause::Pause),
        Box::new(resume::Resume),
        Box::new(clear::Clear),
        Box::new(test::Test),
        Box::new(print::Print),
        Box::new(raw::Raw),
        Box::new(stop::Stop),
    ]
}

/// The device named by the first argument, reporting a missing or unknown name to the operator.
///
/// `None` means a message has already been printed.
pub(crate) fn resolve_device(
    command: &dyn Command,
    args: &[&str],
    agent: &Agent,
    out: &ConsoleOutput,
) -> Option<Device> {
    let Some(name) = args.first() else {
        out.println(&format!("Usage: {}", command.usage()));
        return None;
    };
    let device = agent.registry().device(name);
    if device.is_none() {
        let known = agent.registry().names();
        if known.is_empty() {
            out.println(&format!(
                "Unknown device '{name}'. This agent has no devices yet."
            ));
        } else {
            out.println(&format!(
                "Unknown device '{name}'. Known: {}",
                known.join(", ")
            ));
        }
    }
    device
}

/// Waits on the agent's runtime for `future`, from a thread outside it.
///
/// Commands run on the console's own thread. Should one be run from a thread that is already
/// inside the runtime, the wait moves to a short-lived thread of its own, because a runtime
/// thread cannot block on its own runtime.
pub(crate) fn wait_for<F>(agent: &Agent, future: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    let runtime = agent.runtime();
    if Handle::try_current().is_err() {
        return runtime.block_on(future);
    }
    std::thread::scope(
        |scope| match scope.spawn(|| runtime.block_on(future)).join() {
            Ok(output) => output,
            Err(panic) => std::panic::resume_unwind(panic),
        },
    )
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `value` padded with spaces on the right to `width` UTF-16 code units. Never truncates.
pub(crate) fn pad_right(value: &str, width: usize) -> String {
    let fill = width.saturating_sub(utf16_len(value));
    format!("{value}{}", " ".repeat(fill))
}

/// `value` padded with spaces on the left to `width` UTF-16 code units. Never truncates.
pub(crate) fn pad_left(value: &str, width: usize) -> String {
    let fill = width.saturating_sub(utf16_len(value));
    format!("{}{value}", " ".repeat(fill))
}

/// An instant as ISO-8601 in UTC, with as many fractional digits as it needs in groups of three.
pub(crate) fn instant(when: DateTime<Utc>) -> String {
    when.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}
