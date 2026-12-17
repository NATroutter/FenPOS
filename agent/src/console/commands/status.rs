//! Summarises the whole agent: uptime, who it is paired to, devices and job totals.

use chrono::Utc;

use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::enums::JobState;

pub(crate) struct Status;

/// Uptime to the two most significant units, or to the second when under an hour.
fn humanise(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let days = seconds / 86_400;
    let hours = seconds / 3_600 % 24;
    let minutes = seconds / 60 % 60;
    let seconds = seconds % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

impl Command for Status {
    fn name(&self) -> &str {
        "status"
    }

    fn description(&self) -> &str {
        "Show uptime, pairing, devices and job totals"
    }

    fn run(&self, _args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let uptime = (Utc::now() - agent.started_at()).num_seconds();
        let paired = agent.pairing().identity().map_or_else(
            || "no (run 'pair <url> <code>')".to_string(),
            |identity| format!("{} at {}", identity.agent_name, identity.server_url),
        );
        let jobs = agent.print_service().jobs().all();
        let count = |state: JobState| jobs.iter().filter(|job| job.state() == state).count();

        out.println(&format!("FenPOS agent {}", crate::VERSION));
        out.println(&format!("  Uptime:   {}", humanise(uptime)));
        out.println(&format!("  Paired:   {paired}"));
        out.println(&format!("  Devices:  {}", agent.registry().size()));
        out.println(&format!(
            "  Jobs:     {} queued, {} printing, {} completed, {} failed, {} cancelled",
            count(JobState::Queued),
            count(JobState::Printing),
            count(JobState::Completed),
            count(JobState::Failed),
            count(JobState::Cancelled)
        ));
        out.println("  (job counts cover the retention window only)");
        Ok(())
    }
}
