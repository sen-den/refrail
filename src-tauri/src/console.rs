//! The Console tab's log: every git command refrail runs on its own initiative or for an
//! operation (phase 4: fetches), the notifications it sent and what went wrong, newest last.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Entries kept; older ones drop off the top.
pub const KEPT: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    /// A git command and how it ended.
    Command,
    /// A notification that was sent.
    Notice,
    /// A request refrail sent to a CI server for the author (phase 55), and its answer.
    Request,
    /// Anything else worth a line: a fetch round's summary, a store that could not open.
    Info,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleEntry {
    pub id: u64,
    /// Milliseconds since the epoch.
    pub time: i64,
    pub kind: EntryKind,
    /// The repo's name, when the entry is about one.
    pub repo: Option<String>,
    /// The command line, or the message.
    pub text: String,
    pub ok: bool,
    pub ms: Option<u64>,
    /// What the command printed (a fetch prints its ref updates on stderr), or details.
    pub output: String,
}

impl ConsoleEntry {
    pub fn new(kind: EntryKind, repo: Option<&str>, text: impl Into<String>) -> Self {
        ConsoleEntry {
            id: 0,
            time: 0,
            kind,
            repo: repo.map(str::to_string),
            text: text.into(),
            ok: true,
            ms: None,
            output: String::new(),
        }
    }

    pub fn failed(mut self, failed: bool) -> Self {
        self.ok = !failed;
        self
    }

    pub fn took(mut self, ms: u64) -> Self {
        self.ms = Some(ms);
        self
    }

    pub fn output(mut self, output: impl Into<String>) -> Self {
        self.output = output.into();
        self
    }
}

type Listener = Box<dyn Fn(&ConsoleEntry) + Send + Sync>;

pub struct Console {
    entries: Mutex<VecDeque<ConsoleEntry>>,
    next: AtomicU64,
    listener: Listener,
}

impl Console {
    /// `listener` hears every entry as it is added (the app sends it to the webview).
    pub fn new(listener: Listener) -> Self {
        Console {
            entries: Mutex::new(VecDeque::new()),
            next: AtomicU64::new(1),
            listener,
        }
    }

    pub fn push(&self, mut entry: ConsoleEntry) {
        entry.id = self.next.fetch_add(1, Ordering::SeqCst);
        entry.time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        {
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if entries.len() >= KEPT {
                entries.pop_front();
            }
            entries.push_back(entry.clone());
        }
        (self.listener)(&entry);
    }

    pub fn entries(&self) -> Vec<ConsoleEntry> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn keeps_the_latest_entries_in_order_and_tells_the_listener() {
        let heard = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&heard);
        let console = Console::new(Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        for i in 0..KEPT + 5 {
            console.push(ConsoleEntry::new(
                EntryKind::Info,
                None,
                format!("line {i}"),
            ));
        }
        let entries = console.entries();
        assert_eq!(entries.len(), KEPT);
        assert_eq!(entries[0].text, "line 5");
        assert!(entries.windows(2).all(|w| w[0].id < w[1].id));
        assert_eq!(heard.load(Ordering::SeqCst), (KEPT + 5) as u64);
    }
}
