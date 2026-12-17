//! Shows everything known about one job, including why it failed.

use super::instant;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Job;

impl Command for Job {
    fn name(&self) -> &str {
        "job"
    }

    fn description(&self) -> &str {
        "Show detail for one job"
    }

    fn usage(&self) -> &str {
        "job <id>"
    }

    fn complete(&self, args: &[&str], agent: &Agent) -> Vec<String> {
        if !args.is_empty() {
            return Vec::new();
        }
        agent
            .print_service()
            .jobs()
            .all()
            .iter()
            .map(|job| job.id().to_string())
            .collect()
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(id) = args.first() else {
            out.println(&format!("Usage: {}", self.usage()));
            return Ok(());
        };
        let Some(job) = agent.print_service().jobs().find(id) else {
            out.println(&format!(
                "No job '{id}'; it may have passed its retention window."
            ));
            return Ok(());
        };

        let or_dash = |when: Option<_>| when.map_or_else(|| "-".to_string(), instant);
        out.println(&format!("Job {}", job.id()));
        out.println(&format!("  Device:   {}", job.device()));
        out.println(&format!("  State:    {}", job.state().wire()));
        out.println(&format!("  Queued:   {}", instant(job.submitted_at())));
        out.println(&format!("  Started:  {}", or_dash(job.started_at())));
        out.println(&format!("  Finished: {}", or_dash(job.finished_at())));
        out.println(&format!(
            "  Size:     {} lines, {} bytes",
            job.lines(),
            job.byte_count()
        ));
        if let Some(failure) = job.error() {
            out.println(&format!("  Failure:  {failure}"));
        }
        Ok(())
    }
}
