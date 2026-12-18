//! Reports the running build.

use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Version;

/// The operating system, named the way an operator would write it.
fn operating_system() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        other => other,
    }
}

impl Command for Version {
    fn name(&self) -> &str {
        "version"
    }

    fn description(&self) -> &str {
        "Show the running version"
    }

    fn run(&self, _args: &[&str], _agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        out.println(&format!(
            "FenPOS agent {} ({}, {})",
            crate::VERSION,
            operating_system(),
            std::env::consts::ARCH
        ));
        Ok(())
    }
}
