//! One line on stderr while a command reads the chain: how many of the reads it planned are done, and what it is
//! reading. Only when stderr is a terminal; rewritten in place, and cleared when done. Each GraphQL query counts as
//! one read, so the line adds no reads of its own.

use std::io::{IsTerminal, Write};
use std::sync::Mutex;

struct Line {
    total: usize,
    done: usize,
    doing: String,
}

static LINE: Mutex<Option<Line>> = Mutex::new(None);

/// Clears the line when dropped, whether the reads finished or failed.
pub struct Shown;

impl Drop for Shown {
    fn drop(&mut self) {
        finish();
    }
}

/// Shows the line for `total` reads to come, if stderr is a terminal, until the guard is dropped.
pub fn start(total: usize, doing: &str) -> Shown {
    if std::io::stderr().is_terminal() {
        let mut line = LINE.lock().expect("the progress line");
        *line = Some(Line { total, done: 0, doing: doing.to_string() });
        draw(line.as_ref().expect("just set"));
    }
    Shown
}

/// What is read now.
pub fn doing(what: impl Into<String>) {
    let mut line = LINE.lock().expect("the progress line");
    if let Some(l) = line.as_mut() {
        l.doing = what.into();
        draw(l);
    }
}

/// A line of its own on stderr, above the progress line when one is shown.
pub fn note(text: &str) {
    let line = LINE.lock().expect("the progress line");
    let mut err = std::io::stderr();
    if line.is_some() {
        let _ = write!(err, "\r\x1b[K");
    }
    let _ = writeln!(err, "{text}");
    if let Some(l) = line.as_ref() {
        draw(l);
    }
}

/// One read done: the GraphQL client says so after each query.
pub fn read() {
    let mut line = LINE.lock().expect("the progress line");
    if let Some(l) = line.as_mut() {
        l.done += 1;
        // a page more than planned, where messages share a logical time
        l.total = l.total.max(l.done);
        draw(l);
    }
}

/// Clears the line.
fn finish() {
    let mut line = LINE.lock().expect("the progress line");
    if line.take().is_some() {
        let mut err = std::io::stderr();
        let _ = write!(err, "\r\x1b[K");
        let _ = err.flush();
    }
}

fn draw(l: &Line) {
    let mut err = std::io::stderr();
    let _ = write!(err, "\r\x1b[K{}", text(l.done, l.total, &l.doing));
    let _ = err.flush();
}

/// The line: `reading the chain [########------------]  9/21  round 4 of 9: counting blocks`.
fn text(done: usize, total: usize, doing: &str) -> String {
    const WIDTH: usize = 20;
    let filled = (done * WIDTH).checked_div(total).unwrap_or(WIDTH).min(WIDTH);
    format!("reading the chain [{}{}]  {done}/{total}  {doing}", "#".repeat(filled), "-".repeat(WIDTH - filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_fills_as_the_reads_are_done() {
        assert_eq!(text(9, 21, "round 4 of 9: counting blocks"), "reading the chain [########------------]  9/21  round 4 of 9: counting blocks");
        assert_eq!(text(0, 5, "the bids"), "reading the chain [--------------------]  0/5  the bids");
        assert_eq!(text(5, 5, "done"), "reading the chain [####################]  5/5  done");
    }
}
