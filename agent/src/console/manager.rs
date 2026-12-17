//! The command registry, how one typed line is parsed and run, and the read loop that runs the
//! prompt.
//!
//! **No terminal, no console.** Without a usable terminal (a container started without one, a
//! service unit, a piped stdin) the read loop does not start. A loop reading a closed stdin gets
//! end-of-file at once and forever, which would spin a core for the life of the process.
//!
//! **A detach is not the end.** Stdin reporting end-of-file, which is what leaving a
//! `docker attach` looks like from in here, rebuilds the editor rather than abandoning the
//! console, so the next attach gets a working prompt. Repeated end-of-files in quick succession
//! still stop it, because those mean stdin is gone rather than detached.

use std::any::Any;
use std::io::{self, IsTerminal, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use rustyline::error::ReadlineError;
use rustyline::history::DefaultHistory;
use rustyline::{Config, Editor, ExternalPrinter};

use super::Command;
use super::commands;
use super::completer::ConsoleHelper;
use super::output::ConsoleOutput;
use crate::agent::Agent;
use crate::logging;
use crate::util::text;

/// What the operator sees while the console waits for a line.
pub const PROMPT: &str = "fenpos> ";

/// How many end-of-files in quick succession before the console gives up for good.
const END_OF_FILE_BUDGET: u32 = 3;

/// Within this, another end-of-file means stdin is closed rather than detached.
const END_OF_FILE_WINDOW: Duration = Duration::from_secs(2);

/// Pause before rebuilding the editor, so a closed stdin cannot spin a core.
const END_OF_FILE_BACKOFF: Duration = Duration::from_millis(500);

/// The furthest a typo may be from a command name and still be offered as a suggestion. Further
/// than this and the input is more likely a different word than a misspelling.
const SUGGESTION_DISTANCE: usize = 3;

/// Lines kept for the up arrow. In memory only, so nothing typed here outlives the process.
const HISTORY_SIZE: usize = 100;

/// Every command the console knows, under its name and each alias.
#[derive(Default)]
pub struct CommandRegistry {
    /// Lowercased name or alias, and the command it belongs to, in registration order.
    names: Vec<(String, usize)>,
    commands: Vec<Box<dyn Command>>,
}

impl CommandRegistry {
    /// An empty registry.
    pub fn new() -> CommandRegistry {
        CommandRegistry::default()
    }

    /// Every built-in command.
    pub fn standard() -> CommandRegistry {
        let index = commands::help::Index::default();
        let mut registry = CommandRegistry::new();
        for command in commands::standard(index.clone()) {
            if let Err(e) = registry.register(command) {
                logging::error(&e);
            }
        }
        let _ = index.set(commands::help::summaries(&registry));
        registry
    }

    /// Registers a command under its name and every alias.
    ///
    /// Refused as a whole when any of those names is already taken, because letting one command
    /// shadow another would make dispatch depend on registration order.
    pub fn register(&mut self, command: Box<dyn Command>) -> Result<(), String> {
        let claimed: Vec<String> = std::iter::once(command.name())
            .chain(command.aliases().iter().copied())
            .map(str::to_lowercase)
            .collect();
        for (position, name) in claimed.iter().enumerate() {
            let existing = self
                .names
                .iter()
                .find(|(taken, _)| taken == name)
                .map(|(_, index)| self.commands[*index].name().to_string())
                .or_else(|| {
                    claimed[..position]
                        .contains(name)
                        .then(|| command.name().to_string())
                });
            if let Some(existing) = existing {
                return Err(format!(
                    "Console name '{name}' is claimed by both '{existing}' and '{}'",
                    command.name()
                ));
            }
        }
        let index = self.commands.len();
        self.commands.push(command);
        self.names
            .extend(claimed.into_iter().map(|name| (name, index)));
        Ok(())
    }

    /// Every registered command once, aliases aside, in registration order.
    pub fn commands(&self) -> Vec<&dyn Command> {
        self.commands.iter().map(|command| &**command).collect()
    }

    /// The command with this name or alias, matched without regard to case.
    pub fn find(&self, name: &str) -> Option<&dyn Command> {
        let name = name.to_lowercase();
        self.names
            .iter()
            .find(|(taken, _)| *taken == name)
            .map(|(_, index)| &*self.commands[*index])
    }

    /// Parses and runs one typed line. Blank lines are ignored.
    ///
    /// A command that fails or panics is reported and logged, and the console carries on: an
    /// operator needs the prompt back more than they need the process dead.
    pub fn dispatch(&self, line: &str, agent: &Agent, out: &ConsoleOutput) {
        if text::is_blank(line) {
            return;
        }
        let words = split_words(text::strip(line));
        let Some((&name, args)) = words.split_first() else {
            return;
        };
        let Some(command) = self.find(name) else {
            out.println(&format!(
                "Unknown command '{name}'.{}",
                self.suggestion(name)
            ));
            return;
        };

        let failure = match catch_unwind(AssertUnwindSafe(|| command.run(args, agent, out))) {
            Ok(Ok(())) => return,
            Ok(Err(message)) => message,
            Err(panic) => panic_message(panic.as_ref()),
        };
        logging::error(&format!(
            "Command '{}' failed: {}",
            text::safe(name),
            text::safe(&failure)
        ));
        out.println(&format!("Command failed: {failure}"));
    }

    /// The closest registered name, so a typo does not need a help lookup.
    fn suggestion(&self, typed: &str) -> String {
        let typed = typed.to_lowercase();
        let mut best: Option<(&str, usize)> = None;
        for (candidate, _) in &self.names {
            let distance = edit_distance(&typed, candidate);
            if best.is_none_or(|(_, closest)| distance < closest) {
                best = Some((candidate, distance));
            }
        }
        match best {
            Some((name, distance)) if distance <= SUGGESTION_DISTANCE => {
                format!(" Did you mean '{name}'?")
            }
            _ => String::new(),
        }
    }

    /// Completion candidates for the word at `word_index` of a partly typed line.
    ///
    /// The first word completes to every name and alias. Later words are up to the command the
    /// first word names, which is given the words between it and the one being typed.
    pub fn completions_for(&self, words: &[&str], word_index: usize, agent: &Agent) -> Vec<String> {
        if word_index == 0 {
            return self.names.iter().map(|(name, _)| name.clone()).collect();
        }
        let Some(command) = words.first().and_then(|name| self.find(name)) else {
            return Vec::new();
        };
        let typed = &words[1..word_index.clamp(1, words.len().max(1))];
        command.complete(typed, agent)
    }
}

/// Splits on the whitespace a typed command separates its words with: space, tab, line feed,
/// vertical tab, form feed and carriage return.
fn split_words(line: &str) -> Vec<&str> {
    line.split(['\u{20}', '\t', '\n', '\u{0B}', '\u{0C}', '\r'])
        .filter(|word| !word.is_empty())
        .collect()
}

/// Levenshtein distance over UTF-16 code units.
fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<u16> = left.encode_utf16().collect();
    let right: Vec<u16> = right.encode_utf16().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0; right.len() + 1];
    for (i, &l) in left.iter().enumerate() {
        current[0] = i + 1;
        for (j, &r) in right.iter().enumerate() {
            let substitution = previous[j] + usize::from(l != r);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "a panic with no message".to_string()
    }
}

/// The built-in commands, built once.
fn standard_registry() -> &'static CommandRegistry {
    static REGISTRY: OnceLock<CommandRegistry> = OnceLock::new();
    REGISTRY.get_or_init(CommandRegistry::standard)
}

/// Runs one typed line against the built-in commands.
///
/// Call it from a thread of its own, never from a task on the agent's runtime: a command that
/// waits on the network, such as `pair`, blocks the calling thread until it has an answer.
pub fn dispatch_line(line: &str, agent: &Agent, out: &ConsoleOutput) {
    standard_registry().dispatch(line, agent, out);
}

/// Completion candidates for the built-in commands. See [`CommandRegistry::completions_for`].
pub(crate) fn standard_completions(
    words: &[&str],
    word_index: usize,
    agent: &Agent,
) -> Vec<String> {
    standard_registry().completions_for(words, word_index, agent)
}

/// Whether a line is worth keeping for the up arrow.
///
/// A `pair` line carries a pairing code. The code is single use, but the history is the one
/// place it would otherwise linger, so it is never kept.
pub fn keeps_in_history(line: &str) -> bool {
    if text::is_blank(line) {
        return false;
    }
    split_words(text::strip(line))
        .first()
        .is_some_and(|name| !name.eq_ignore_ascii_case("pair"))
}

/// Tells a detach from a closed stdin by how quickly end-of-files follow one another.
///
/// An operator detaching does it once, and not again half a second later. A stdin that is closed
/// rather than detached answers at once, every time, and reopening around that forever would spin
/// a core for the life of the process.
#[derive(Debug, Default)]
pub struct EofBudget {
    last: Option<Instant>,
    consecutive: u32,
}

impl EofBudget {
    /// Whether an end-of-file arriving at `now` is a detach worth reopening the console for.
    pub fn worth_reopening(&mut self, now: Instant) -> bool {
        let immediate = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < END_OF_FILE_WINDOW);
        self.consecutive = if immediate { self.consecutive + 1 } else { 1 };
        self.last = Some(now);
        self.consecutive < END_OF_FILE_BUDGET
    }
}

type ConsoleEditor = Editor<ConsoleHelper, DefaultHistory>;

/// Marks the console stopped, and sends log lines straight to the terminal again, when the console
/// thread ends, however it ends. A panic in the read loop would otherwise leave the agent treating
/// Ctrl-C as the console's, and log lines going to a prompt nobody draws any more.
struct ConsoleExit(Arc<AtomicBool>);

impl Drop for ConsoleExit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
        logging::clear_console_sink();
    }
}

/// The terminal settings stdin had before the console first drew a prompt.
///
/// The line editor puts the terminal in raw mode while it waits at a prompt and puts it back when
/// a line arrives. A process that exits during that wait would leave the operator's terminal raw,
/// with no echo and no line editing, so the shutdown puts these settings back.
#[cfg(target_os = "linux")]
struct SavedTerminal(Option<nix::sys::termios::Termios>);

#[cfg(target_os = "linux")]
impl SavedTerminal {
    fn of_stdin() -> SavedTerminal {
        SavedTerminal::capture(io::stdin())
    }

    fn capture(fd: impl std::os::fd::AsFd) -> SavedTerminal {
        SavedTerminal(nix::sys::termios::tcgetattr(fd).ok())
    }

    fn restore_stdin(&self) {
        self.restore_to(io::stdin());
    }

    fn restore_to(&self, fd: impl std::os::fd::AsFd) {
        use nix::sys::termios::{SetArg, tcsetattr};
        if let Some(settings) = &self.0
            && let Err(e) = tcsetattr(fd, SetArg::TCSANOW, settings)
        {
            logging::debug(&format!("Could not restore the terminal settings: {e}"));
        }
    }
}

/// Only Linux needs its terminal handed back. The Windows console restores its own mode.
#[cfg(not(target_os = "linux"))]
struct SavedTerminal;

#[cfg(not(target_os = "linux"))]
impl SavedTerminal {
    fn of_stdin() -> SavedTerminal {
        SavedTerminal
    }

    fn restore_stdin(&self) {}
}

/// The running console.
pub struct ConsoleManager {
    running: Arc<AtomicBool>,
    terminal: SavedTerminal,
}

impl ConsoleManager {
    /// Starts the prompt on a thread of its own, if stdin and stdout are both a terminal.
    ///
    /// Returns `None`, having logged why, when there is no terminal to run it on.
    pub fn start(agent: Arc<Agent>) -> Option<ConsoleManager> {
        if let Some(reason) = terminal_problem() {
            log_disabled(&reason);
            return None;
        }

        // Taken before the editor first touches the terminal.
        let terminal = SavedTerminal::of_stdin();
        let running = Arc::new(AtomicBool::new(true));
        let (ready, opened) = mpsc::channel();
        let looping = running.clone();
        // The editor is built on the thread that uses it, because on some platforms it cannot
        // move between threads.
        let spawned = thread::Builder::new()
            .name("fenpos-agent-console".to_string())
            .spawn(move || {
                let _exit = ConsoleExit(looping.clone());
                match open_editor(&agent) {
                    Ok(editor) => {
                        let _ = ready.send(Ok(()));
                        read_loop(editor, &agent, &looping);
                    }
                    Err(reason) => {
                        let _ = ready.send(Err(reason));
                    }
                }
            });
        if let Err(e) = spawned {
            logging::error(&format!("Could not start the console thread: {e}"));
            return None;
        }

        match opened.recv() {
            Ok(Ok(())) => Some(ConsoleManager { running, terminal }),
            Ok(Err(reason)) => {
                log_disabled(&reason);
                None
            }
            Err(_) => {
                logging::error("The console thread ended before its prompt was ready");
                None
            }
        }
    }

    /// Stops the read loop. A prompt already waiting for a line stays until that line arrives or
    /// the process exits.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Whether the read loop is still taking lines.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Puts the terminal settings back the way they were when the console started. Called once
    /// the agent has shut down, just before the process exits, because a prompt may still be
    /// waiting with the terminal in raw mode.
    pub fn restore_terminal(&self) {
        self.terminal.restore_stdin();
    }
}

fn log_disabled(reason: &str) {
    logging::info(&format!(
        "Console disabled: {reason}. Run the container with a TTY to enable it."
    ));
}

/// Why no console can run on this process's stdin and stdout, or `None` if one can.
fn terminal_problem() -> Option<String> {
    let dumb = cfg!(unix) && std::env::var("TERM").is_ok_and(|term| term == "dumb");
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || dumb {
        return Some("no interactive terminal".to_string());
    }
    None
}

/// Builds an editor over the current stdin and routes log lines through it.
fn open_editor(agent: &Arc<Agent>) -> Result<ConsoleEditor, String> {
    let config = Config::builder()
        .auto_add_history(false)
        .max_history_size(HISTORY_SIZE)
        .map_err(|e| format!("no terminal ({e})"))?
        .build();
    let mut editor: ConsoleEditor =
        Editor::with_config(config).map_err(|e| format!("no terminal ({e})"))?;
    editor.set_helper(Some(ConsoleHelper::new(agent.clone())));

    // Log lines must be drawn above the prompt, or they overwrite whatever is being typed. When
    // that is not possible they keep going straight to the terminal, which is untidy but loses
    // nothing.
    match editor.create_external_printer() {
        Ok(printer) => print_logs_with(printer),
        Err(e) => logging::debug(&format!(
            "Log lines will print over the prompt, because the console cannot redraw around them: {e}"
        )),
    }
    Ok(editor)
}

fn print_logs_with<P: ExternalPrinter + Send + 'static>(printer: P) {
    let printer = Mutex::new(printer);
    logging::set_console_sink(Box::new(move |line: &str| {
        let printed = printer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .print(format!("{line}\n"));
        if printed.is_err() {
            let _ = writeln!(io::stderr(), "{line}");
        }
    }));
}

fn read_loop(mut editor: ConsoleEditor, agent: &Arc<Agent>, running: &AtomicBool) {
    let out = ConsoleOutput::stdout();
    let mut budget = EofBudget::default();
    while running.load(Ordering::SeqCst) {
        match editor.readline(PROMPT) {
            Ok(line) => {
                if keeps_in_history(&line) {
                    let _ = editor.add_history_entry(line.as_str());
                }
                dispatch_line(&line, agent, &out);
            }
            // Ctrl-C at the prompt is ignored rather than ending the agent, so an operator
            // cannot stop a printer daemon by reflex.
            Err(ReadlineError::Interrupted | ReadlineError::Signal(_)) => {}
            Err(error) => {
                if !matches!(error, ReadlineError::Eof) {
                    logging::debug(&format!("Console read failed: {error}"));
                }
                editor = match reopen(editor, &mut budget, agent, running) {
                    Some(editor) => editor,
                    None => break,
                };
            }
        }
    }
}

/// Rebuilds the editor after stdin reported end-of-file, when that is worth doing.
fn reopen(
    editor: ConsoleEditor,
    budget: &mut EofBudget,
    agent: &Arc<Agent>,
    running: &AtomicBool,
) -> Option<ConsoleEditor> {
    if !budget.worth_reopening(Instant::now()) {
        logging::info("Console input is closed, not merely detached; the agent keeps running");
        return None;
    }

    drop(editor);
    logging::clear_console_sink();
    thread::sleep(END_OF_FILE_BACKOFF);
    if !running.load(Ordering::SeqCst) {
        return None;
    }

    let reopened = match terminal_problem() {
        Some(reason) => Err(reason),
        None => open_editor(agent),
    };
    match reopened {
        Ok(editor) => Some(editor),
        Err(reason) => {
            logging::info(&format!(
                "Console input closed ({reason}); the agent keeps running"
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// However the console thread ends, a panic included, the agent must stop treating a console
    /// as present: it owns Ctrl-C while it runs, and log lines would keep going to a prompt that
    /// nobody draws any more.
    #[test]
    fn a_console_thread_that_panics_still_clears_its_state() {
        let running = Arc::new(AtomicBool::new(true));
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = captured.clone();
        logging::set_console_sink(Box::new(move |line: &str| {
            sink.lock().unwrap().push(line.to_string());
        }));

        let flag = running.clone();
        let ended = thread::spawn(move || {
            let _exit = ConsoleExit(flag);
            panic!("a command broke the read loop");
        })
        .join();

        assert!(ended.is_err());
        assert!(!running.load(Ordering::SeqCst));
        logging::info("a line after the console ended");
        assert!(
            !captured
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains("a line after the console ended"))
        );
    }

    /// The line editor holds the terminal in raw mode while it waits at a prompt. A process that
    /// exits during that wait must hand the terminal back the way the console found it.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_saved_terminal_settings_are_put_back() {
        use nix::sys::termios::{LocalFlags, SetArg, cfmakeraw, tcgetattr, tcsetattr};

        let pty = nix::pty::openpty(None, None).unwrap();
        let saved = SavedTerminal::capture(&pty.slave);
        let before = tcgetattr(&pty.slave).unwrap();
        assert!(before.local_flags.contains(LocalFlags::ICANON));
        let mut raw = before.clone();
        cfmakeraw(&mut raw);
        tcsetattr(&pty.slave, SetArg::TCSANOW, &raw).unwrap();

        saved.restore_to(&pty.slave);

        let after = tcgetattr(&pty.slave).unwrap();
        assert_eq!(after.local_flags, before.local_flags);
        assert_eq!(after.input_flags, before.input_flags);
        assert_eq!(after.output_flags, before.output_flags);
    }
}
