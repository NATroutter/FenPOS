//! The operator console: a `fenpos> ` prompt on the agent's own terminal, for whoever is standing
//! at the machine or attached to its container.
//!
//! It runs only when there is a terminal to run it on. Everything it can do goes through the same
//! services the server's link uses, so the console is a second way in, never a second
//! implementation.

pub mod commands;
pub mod completer;
pub mod manager;
pub mod output;

use crate::agent::Agent;
use output::ConsoleOutput;

/// One console command.
///
/// Adding a command is one implementation of this trait plus one registration. Help text,
/// completion and dispatch are all derived from what is declared here, so there is no second
/// place to keep in step.
pub trait Command: Send + Sync {
    /// The name typed to run it. Lowercase.
    fn name(&self) -> &str;

    /// Other names accepted for it.
    fn aliases(&self) -> &[&str] {
        &[]
    }

    /// One line for `help`.
    fn description(&self) -> &str;

    /// The argument syntax, shown by `help <command>` and by a usage error.
    fn usage(&self) -> &str {
        self.name()
    }

    /// Whether the first argument names a device, which is what completion offers for it.
    fn completes_device(&self) -> bool {
        false
    }

    /// Candidates for the argument being typed, given the ones typed before it.
    fn complete(&self, args: &[&str], agent: &Agent) -> Vec<String> {
        if self.completes_device() && args.is_empty() {
            agent.registry().names()
        } else {
            Vec::new()
        }
    }

    /// Runs the command.
    ///
    /// A mistyped argument is ordinary console use, so it is reported by printing to `out` and
    /// returning `Ok`. `Err` is for something that went wrong underneath the command, and is
    /// printed and logged as a failure.
    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String>;
}
