//! Lists the available commands, or explains one in detail.

use std::sync::{Arc, OnceLock};

use super::pad_right;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::manager::CommandRegistry;
use crate::console::output::ConsoleOutput;

/// What `help` says about one command.
pub(crate) struct Summary {
    name: String,
    aliases: Vec<String>,
    usage: String,
    description: String,
}

/// The registry `help` describes, filled in once every command, `help` included, is registered.
pub(crate) type Index = Arc<OnceLock<Vec<Summary>>>;

pub(crate) fn summaries(registry: &CommandRegistry) -> Vec<Summary> {
    registry
        .commands()
        .into_iter()
        .map(|command| Summary {
            name: command.name().to_string(),
            aliases: command
                .aliases()
                .iter()
                .map(|alias| alias.to_string())
                .collect(),
            usage: command.usage().to_string(),
            description: command.description().to_string(),
        })
        .collect()
}

pub(crate) struct Help {
    index: Index,
}

impl Help {
    pub(crate) fn new(index: Index) -> Help {
        Help { index }
    }

    fn commands(&self) -> &[Summary] {
        self.index.get().map_or(&[], Vec::as_slice)
    }

    fn describe(&self, name: &str, out: &ConsoleOutput) {
        let wanted = name.to_lowercase();
        let found = self.commands().iter().find(|command| {
            command.name.to_lowercase() == wanted
                || command
                    .aliases
                    .iter()
                    .any(|alias| alias.to_lowercase() == wanted)
        });
        let Some(command) = found else {
            out.println(&format!("Unknown command '{name}'."));
            return;
        };
        out.println(&format!("{} - {}", command.name, command.description));
        out.println(&format!("  Usage: {}", command.usage));
        if !command.aliases.is_empty() {
            out.println(&format!("  Aliases: {}", command.aliases.join(", ")));
        }
    }
}

impl Command for Help {
    fn name(&self) -> &str {
        "help"
    }

    fn aliases(&self) -> &[&str] {
        &["?"]
    }

    fn description(&self) -> &str {
        "List commands, or show detail for one"
    }

    fn usage(&self) -> &str {
        "help [command]"
    }

    fn complete(&self, args: &[&str], _agent: &Agent) -> Vec<String> {
        if !args.is_empty() {
            return Vec::new();
        }
        self.commands()
            .iter()
            .map(|command| command.name.clone())
            .collect()
    }

    fn run(&self, args: &[&str], _agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        if let Some(name) = args.first() {
            self.describe(name, out);
            return Ok(());
        }

        let width = self
            .commands()
            .iter()
            .map(|command| command.name.encode_utf16().count())
            .max()
            .unwrap_or(8);
        let mut sorted: Vec<&Summary> = self.commands().iter().collect();
        sorted.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));

        out.println("Commands:");
        for command in sorted {
            out.println(&format!(
                "  {}  {}",
                pad_right(&command.name, width),
                command.description
            ));
        }
        out.println("Type 'help <command>' for usage.");
        Ok(())
    }
}
