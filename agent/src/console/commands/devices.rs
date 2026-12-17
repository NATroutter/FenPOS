//! Shows every printer the server has assigned to this agent, and its current state.

use super::{pad_left, pad_right};
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Devices;

fn row(cells: [&str; 7]) -> String {
    let [name, port, state, columns, codepage, queue, paused] = cells;
    format!(
        "{} {} {} {} {} {} {paused}",
        pad_right(name, 12),
        pad_right(port, 14),
        pad_right(state, 14),
        pad_left(columns, 5),
        pad_right(codepage, 9),
        pad_left(queue, 6)
    )
}

impl Command for Devices {
    fn name(&self) -> &str {
        "devices"
    }

    fn description(&self) -> &str {
        "List this agent's printers and their state"
    }

    fn run(&self, _args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let devices = agent.registry().all();
        if devices.is_empty() {
            out.println("No devices. The server pushes them once this agent is paired and linked.");
            return Ok(());
        }

        out.println(&row([
            "NAME", "PORT", "STATE", "COLS", "CODEPAGE", "QUEUE", "PAUSED",
        ]));
        for device in devices {
            let queue = agent.print_service().find_queue(&device.name);
            let depth = queue
                .as_ref()
                .map_or_else(|| "-".to_string(), |queue| queue.depth().to_string());
            let paused = match &queue {
                Some(queue) if queue.is_paused() => "yes",
                Some(_) => "no",
                None => "-",
            };
            out.println(&row([
                &device.name,
                &device.serial.port,
                agent.connections().status(&device.name).wire(),
                &device.print.columns().to_string(),
                device.print.codepage().wire(),
                &depth,
                paused,
            ]));
        }
        Ok(())
    }
}
