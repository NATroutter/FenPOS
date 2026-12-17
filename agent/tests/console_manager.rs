//! Ports ConsoleManagerTest: the console's registry, dispatch, completion and end-of-file budget.
//!
//! Dispatch is tested directly rather than through the read loop, which needs a terminal. Parsing
//! and routing are where the logic is, and they should not need a TTY to verify.

mod support;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use fenpos_agent::agent::Agent;
use fenpos_agent::console::Command;
use fenpos_agent::console::manager::{CommandRegistry, EofBudget, keeps_in_history};
use fenpos_agent::console::output::ConsoleOutput;
use support::console_harness::ConsoleHarness;

/// One agent for every test here. The commands under test never touch it.
fn harness() -> &'static ConsoleHarness {
    static HARNESS: OnceLock<ConsoleHarness> = OnceLock::new();
    HARNESS.get_or_init(|| ConsoleHarness::start("console-manager"))
}

fn agent() -> &'static Arc<Agent> {
    &harness().agent
}

/// Records what it was invoked with, so dispatch can be asserted.
struct RecordingCommand {
    name: String,
    aliases: &'static [&'static str],
    completions: Vec<String>,
    invocations: Arc<Mutex<Vec<Vec<String>>>>,
}

impl RecordingCommand {
    fn new(name: &str) -> RecordingCommand {
        RecordingCommand::with_aliases(name, &[])
    }

    fn with_aliases(name: &str, aliases: &'static [&'static str]) -> RecordingCommand {
        RecordingCommand {
            name: name.to_string(),
            aliases,
            completions: Vec::new(),
            invocations: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn invocations(&self) -> Arc<Mutex<Vec<Vec<String>>>> {
        self.invocations.clone()
    }
}

impl Command for RecordingCommand {
    fn name(&self) -> &str {
        &self.name
    }

    fn aliases(&self) -> &[&str] {
        self.aliases
    }

    fn description(&self) -> &str {
        "test command"
    }

    fn complete(&self, _args: &[&str], _agent: &Agent) -> Vec<String> {
        self.completions.clone()
    }

    fn run(&self, args: &[&str], _agent: &Agent, _out: &ConsoleOutput) -> Result<(), String> {
        self.invocations
            .lock()
            .unwrap()
            .push(args.iter().map(|arg| arg.to_string()).collect());
        Ok(())
    }
}

/// Fails on purpose, to prove the console survives it.
struct FailingCommand;

impl Command for FailingCommand {
    fn name(&self) -> &str {
        "boom"
    }

    fn description(&self) -> &str {
        "always fails"
    }

    fn run(&self, _args: &[&str], _agent: &Agent, _out: &ConsoleOutput) -> Result<(), String> {
        Err("deliberate".to_string())
    }
}

/// Panics on purpose, to prove the console survives that too.
struct PanickingCommand;

impl Command for PanickingCommand {
    fn name(&self) -> &str {
        "crash"
    }

    fn description(&self) -> &str {
        "always panics"
    }

    fn run(&self, _args: &[&str], _agent: &Agent, _out: &ConsoleOutput) -> Result<(), String> {
        panic!("deliberate panic");
    }
}

fn dispatch(registry: &CommandRegistry, line: &str) -> Vec<String> {
    let (out, printed) = ConsoleOutput::capture();
    registry.dispatch(line, agent(), &out);
    printed.lock().unwrap().clone()
}

#[test]
fn dispatches_to_the_named_command() {
    let mut registry = CommandRegistry::new();
    let command = RecordingCommand::new("greet");
    let invocations = command.invocations();
    registry.register(Box::new(command)).unwrap();

    dispatch(&registry, "greet");

    assert_eq!(invocations.lock().unwrap().len(), 1);
}

#[test]
fn passes_arguments_without_the_command_name() {
    let mut registry = CommandRegistry::new();
    let command = RecordingCommand::new("greet");
    let invocations = command.invocations();
    registry.register(Box::new(command)).unwrap();

    dispatch(&registry, "greet alpha beta");

    assert_eq!(invocations.lock().unwrap()[0], ["alpha", "beta"]);
}

#[test]
fn collapses_repeated_whitespace_between_arguments() {
    let mut registry = CommandRegistry::new();
    let command = RecordingCommand::new("greet");
    let invocations = command.invocations();
    registry.register(Box::new(command)).unwrap();

    dispatch(&registry, "   greet    alpha \t   beta   ");

    assert_eq!(invocations.lock().unwrap()[0], ["alpha", "beta"]);
}

#[test]
fn dispatches_by_alias() {
    let mut registry = CommandRegistry::new();
    let command = RecordingCommand::with_aliases("greet", &["hi"]);
    let invocations = command.invocations();
    registry.register(Box::new(command)).unwrap();

    dispatch(&registry, "hi");

    assert_eq!(invocations.lock().unwrap().len(), 1);
}

#[test]
fn is_case_insensitive() {
    let mut registry = CommandRegistry::new();
    let command = RecordingCommand::new("greet");
    let invocations = command.invocations();
    registry.register(Box::new(command)).unwrap();

    dispatch(&registry, "GREET");

    assert_eq!(invocations.lock().unwrap().len(), 1);
}

#[test]
fn ignores_blank_input() {
    let registry = CommandRegistry::new();

    assert!(dispatch(&registry, "   ").is_empty());
    assert!(dispatch(&registry, "").is_empty());
}

#[test]
fn suggests_the_closest_name_for_a_typo() {
    let mut registry = CommandRegistry::new();
    registry
        .register(Box::new(RecordingCommand::new("devices")))
        .unwrap();

    let printed = dispatch(&registry, "devcies");

    assert_eq!(
        printed,
        ["Unknown command 'devcies'. Did you mean 'devices'?"]
    );
}

#[test]
fn offers_no_suggestion_for_something_entirely_unlike() {
    let mut registry = CommandRegistry::new();
    registry
        .register(Box::new(RecordingCommand::new("devices")))
        .unwrap();

    let printed = dispatch(&registry, "xyzzyplughfoo");

    assert_eq!(printed, ["Unknown command 'xyzzyplughfoo'."]);
}

/// A command that fails must not take the console down. An operator needs the prompt back more
/// than they need the process dead.
#[test]
fn survives_a_command_that_fails() {
    let mut registry = CommandRegistry::new();
    registry.register(Box::new(FailingCommand)).unwrap();

    let printed = dispatch(&registry, "boom");

    assert_eq!(printed, ["Command failed: deliberate"]);
}

#[test]
fn survives_a_command_that_panics() {
    let mut registry = CommandRegistry::new();
    registry.register(Box::new(PanickingCommand)).unwrap();

    let printed = dispatch(&registry, "crash");

    assert_eq!(printed, ["Command failed: deliberate panic"]);
    // The console is still usable afterwards.
    assert_eq!(
        dispatch(&registry, "crasj"),
        ["Unknown command 'crasj'. Did you mean 'crash'?"]
    );
}

/// Letting one command shadow another would make dispatch depend on registration order, which is
/// invisible at the call site.
#[test]
fn rejects_two_commands_claiming_the_same_name() {
    let mut registry = CommandRegistry::new();
    registry
        .register(Box::new(RecordingCommand::new("greet")))
        .unwrap();

    assert!(
        registry
            .register(Box::new(RecordingCommand::new("greet")))
            .is_err()
    );
}

#[test]
fn rejects_an_alias_that_collides_with_an_existing_name() {
    let mut registry = CommandRegistry::new();
    registry
        .register(Box::new(RecordingCommand::new("greet")))
        .unwrap();

    let refused = registry.register(Box::new(RecordingCommand::with_aliases("wave", &["greet"])));

    assert!(refused.is_err());
    // Refused as a whole, so the command's own name was not claimed either.
    assert!(registry.find("wave").is_none());
}

#[test]
fn lists_each_command_once_despite_aliases() {
    let mut registry = CommandRegistry::new();
    registry
        .register(Box::new(RecordingCommand::with_aliases(
            "greet",
            &["hi", "hello"],
        )))
        .unwrap();

    assert_eq!(registry.commands().len(), 1);
}

#[test]
fn completes_command_names_at_the_start_of_a_line() {
    let mut registry = CommandRegistry::new();
    registry
        .register(Box::new(RecordingCommand::new("greet")))
        .unwrap();
    registry
        .register(Box::new(RecordingCommand::new("goodbye")))
        .unwrap();

    let candidates = registry.completions_for(&[""], 0, agent());

    assert!(candidates.contains(&"greet".to_string()));
    assert!(candidates.contains(&"goodbye".to_string()));
}

#[test]
fn delegates_argument_completion_to_the_command() {
    let mut registry = CommandRegistry::new();
    let mut command = RecordingCommand::new("greet");
    command.completions = vec!["alpha".to_string(), "beta".to_string()];
    registry.register(Box::new(command)).unwrap();

    assert_eq!(
        registry.completions_for(&["greet", ""], 1, agent()),
        ["alpha", "beta"]
    );
}

#[test]
fn reopens_after_a_single_end_of_file() {
    let mut budget = EofBudget::default();

    assert!(budget.worth_reopening(Instant::now()));
}

#[test]
fn reopens_for_detaches_spaced_out_over_time() {
    let mut budget = EofBudget::default();
    let first = Instant::now();

    assert!(budget.worth_reopening(first));
    assert!(budget.worth_reopening(first + Duration::from_secs(30)));
    assert!(budget.worth_reopening(first + Duration::from_secs(60)));
}

#[test]
fn gives_up_when_end_of_file_returns_immediately_and_repeatedly() {
    // A stdin that is closed rather than detached answers instantly, every time.
    let mut budget = EofBudget::default();
    let closed = Instant::now();

    assert!(budget.worth_reopening(closed));
    assert!(budget.worth_reopening(closed + Duration::from_millis(1)));
    assert!(!budget.worth_reopening(closed + Duration::from_millis(2)));
}

#[test]
fn forgives_an_earlier_burst_once_the_gap_is_long_enough() {
    let mut budget = EofBudget::default();
    let burst = Instant::now();
    budget.worth_reopening(burst);
    budget.worth_reopening(burst + Duration::from_millis(1));

    // Far enough after the burst to be a person detaching, not a closed stream.
    assert!(budget.worth_reopening(burst + Duration::from_secs(10)));
}

/// A pairing code is single use but still worth keeping out of anything that lingers, so a `pair`
/// line never enters the history an operator can scroll back through.
#[test]
fn keeps_pairing_lines_out_of_the_history() {
    assert!(keeps_in_history("status"));
    assert!(keeps_in_history("raw kitchen 1B 40"));
    assert!(!keeps_in_history(
        "pair https://fenpos.example.com AG7K-2M9P-X4TR"
    ));
    assert!(!keeps_in_history(
        "  PAIR https://fenpos.example.com AG7K-2M9P-X4TR"
    ));
    assert!(!keeps_in_history("   "));
}
