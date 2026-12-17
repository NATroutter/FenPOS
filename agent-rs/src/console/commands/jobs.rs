//! Lists recent jobs, optionally for one device.

use chrono::{DateTime, Utc};

use super::{pad_left, pad_right, resolve_device};
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Jobs;

/// Rows shown, so a busy device does not flood the console.
const DEFAULT_LIMIT: usize = 20;

fn row(cells: [&str; 6]) -> String {
    let [id, device, state, lines, bytes, age] = cells;
    format!(
        "{} {} {} {} {} {age}",
        pad_right(id, 10),
        pad_right(device, 12),
        pad_right(state, 10),
        pad_left(lines, 6),
        pad_left(bytes, 8)
    )
}

/// How long ago `when` was: minutes and seconds past a minute, seconds and tenths below it.
fn age(when: DateTime<Utc>) -> String {
    let millis = (Utc::now() - when).num_milliseconds().max(0);
    let minutes = millis / 60_000;
    if minutes > 0 {
        format!("{minutes}m{}s", millis / 1000 % 60)
    } else {
        format!("{}.{}s", millis / 1000, millis % 1000 / 100)
    }
}

impl Command for Jobs {
    fn name(&self) -> &str {
        "jobs"
    }

    fn description(&self) -> &str {
        "List recent jobs, newest first"
    }

    fn usage(&self) -> &str {
        "jobs [device]"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let store = agent.print_service().jobs();
        let jobs = if args.is_empty() {
            store.all()
        } else {
            let Some(device) = resolve_device(self, args, agent, out) else {
                return Ok(());
            };
            store.for_device(&device.name)
        };

        if jobs.is_empty() {
            out.println("No jobs within the retention window.");
            return Ok(());
        }

        out.println(&row(["ID", "DEVICE", "STATE", "LINES", "BYTES", "AGE"]));
        for job in jobs.iter().take(DEFAULT_LIMIT) {
            out.println(&row([
                job.id(),
                job.device(),
                job.state().wire(),
                &job.lines().to_string(),
                &job.byte_count().to_string(),
                &age(job.submitted_at()),
            ]));
        }
        if jobs.len() > DEFAULT_LIMIT {
            out.println(&format!(
                "... {} more; use 'job <id>' for detail.",
                jobs.len() - DEFAULT_LIMIT
            ));
        }
        Ok(())
    }
}
