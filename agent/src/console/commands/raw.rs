//! Writes arbitrary bytes straight to a device.
//!
//! The one deliberate hole in the validation. Everything else refuses to emit control bytes, which
//! is what keeps a client from desynchronising the printer, so there has to be one place to try a
//! command the agent does not model, whether to test hardware or to work around a firmware quirk.
//!
//! The write takes the same port lock the queue uses, so it cannot interleave with a job that is
//! mid-print. Unlike a raw write from the server it is not rate limited, because an operator is
//! typing it, but it is logged at warning level just the same.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::logging;
use crate::serial::port::PrinterPort;
use crate::util::text::safe;

pub(crate) struct Raw;

/// Parses hex byte tokens, each with an optional `0x` prefix and an optional sign.
///
/// A token that is not a byte is named in the error, so the operator can see which one.
fn parse_hex(tokens: &[&str]) -> Result<Vec<u8>, String> {
    tokens
        .iter()
        .map(|token| {
            let lowered = token.to_lowercase();
            let digits = lowered.strip_prefix("0x").unwrap_or(&lowered);
            let value = i32::from_str_radix(digits, 16)
                .map_err(|_| format!("'{token}' is not a hex byte"))?;
            u8::try_from(value).map_err(|_| format!("'{token}' is outside 00..FF"))
        })
        .collect()
}

impl Command for Raw {
    fn name(&self) -> &str {
        "raw"
    }

    fn description(&self) -> &str {
        "Write raw hex bytes to a device, bypassing validation"
    }

    fn usage(&self) -> &str {
        "raw <device> <hex bytes, e.g. 1B 40 1D 56 00>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        if args.len() < 2 {
            out.println(&format!("Usage: {}", self.usage()));
            return Ok(());
        }
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };
        let payload = match parse_hex(&args[1..]) {
            Ok(payload) => payload,
            Err(message) => {
                out.println(&message);
                return Ok(());
            }
        };

        let Some(handler) = agent.connections().handler(&device.name) else {
            return Ok(());
        };
        match handler.write(&payload) {
            Ok(()) => {
                logging::warn(&format!(
                    "Raw write of {} bytes to {} from the console",
                    payload.len(),
                    safe(&device.name)
                ));
                out.println(&format!(
                    "Wrote {} byte(s) to {}.",
                    payload.len(),
                    device.name
                ));
            }
            Err(e) => out.println(&format!("Write failed: {}", e.message())),
        }
        Ok(())
    }
}
