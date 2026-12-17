//! Tab completion at the prompt.
//!
//! Candidates come from the commands themselves, so a command that knows its own valid arguments
//! (device names, live job identifiers) offers them without the console knowing anything about
//! them.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use rustyline::completion::Completer;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{Context, Helper};

use super::manager::standard_completions;
use crate::agent::Agent;

/// Whitespace between typed words.
fn is_separator(ch: char) -> bool {
    matches!(ch, '\u{20}' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

/// Splits the part of `line` before the cursor into the words already typed and the one being
/// typed. Returns where that last word starts, and every word including it.
pub fn words_before(line: &str, cursor: usize) -> (usize, Vec<&str>) {
    let before = line.get(..cursor).unwrap_or(line);
    let start = before
        .char_indices()
        .rev()
        .find(|(_, ch)| is_separator(*ch))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let mut words: Vec<&str> = before[..start]
        .split(is_separator)
        .filter(|word| !word.is_empty())
        .collect();
    words.push(&before[start..]);
    (start, words)
}

/// Completes the built-in commands and their arguments.
pub struct ConsoleHelper {
    agent: Arc<Agent>,
}

impl ConsoleHelper {
    pub fn new(agent: Arc<Agent>) -> ConsoleHelper {
        ConsoleHelper { agent }
    }
}

impl Completer for ConsoleHelper {
    type Candidate = String;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        let (start, words) = words_before(line, pos);
        let typed = words.last().copied().unwrap_or_default();
        // A completion that panicked would unwind through the editor and end the console.
        let found = catch_unwind(AssertUnwindSafe(|| {
            standard_completions(&words, words.len() - 1, &self.agent)
        }))
        .unwrap_or_default();
        let mut candidates: Vec<String> = found
            .into_iter()
            .filter(|candidate| candidate.starts_with(typed))
            .collect();
        candidates.sort();
        candidates.dedup();
        Ok((start, candidates))
    }
}

impl Hinter for ConsoleHelper {
    type Hint = String;
}

impl Highlighter for ConsoleHelper {}

impl Validator for ConsoleHelper {}

impl Helper for ConsoleHelper {}
