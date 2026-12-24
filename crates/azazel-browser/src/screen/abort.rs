//! The user's way out: a press of Esc while the agent drives the desktop ends the turn. The key
//! press itself is observed by `hook`; what it means is decided here, without a desktop.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

/// How long after an Esc the tool sends itself an Esc of the user's counts as the tool's: the
/// event can reach the hook a moment after the injection call returned.
const EXPECTED_SLACK: Duration = Duration::from_millis(150);

pub const ABORTED_BY_ESC: &str = "the user pressed Esc, which stops screen control for this turn; \
    do not send more mouse or keyboard input, and ask the user how to go on";

#[derive(Default)]
pub struct Abort {
    aborted: AtomicBool,
    /// Until when an Esc is the one the tool sends.
    expected_until: Mutex<Option<Instant>>,
    /// The tokens of the calls each agent holds the desktop with: of its run, and of scripts
    /// that call under its name.
    runs: Mutex<HashMap<String, Vec<CancellationToken>>>,
    /// The extension scripts with a call in flight, once per call.
    scripts: Mutex<Vec<String>>,
    /// Extension scripts an Esc stopped: they get no more input until the session ends.
    shut_out: Mutex<HashSet<String>>,
}

impl Abort {
    /// Whether the user has aborted since the last `reset`.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    /// Forgets an abort; the user has asked for something new. The runs stay watched: one may
    /// still be sending input.
    pub fn reset(&self) {
        self.aborted.store(false, Ordering::SeqCst);
    }

    /// `agent` no longer holds the desktop: an Esc is not about its run any more.
    pub fn forget(&self, agent: &str) {
        locked(&self.runs).remove(agent);
    }

    /// A call of `script`, an extension, is in flight until `script_done`.
    pub fn watch_script(&self, script: &str) {
        locked(&self.scripts).push(script.to_string());
    }

    pub fn script_done(&self, script: &str) {
        let mut scripts = locked(&self.scripts);
        if let Some(at) = scripts.iter().position(|other| other == script) {
            scripts.swap_remove(at);
        }
    }

    pub fn shut_out(&self, script: &str) {
        locked(&self.shut_out).insert(script.to_string());
    }

    pub fn is_shut_out(&self, script: &str) -> bool {
        locked(&self.shut_out).contains(script)
    }

    /// The session is over: nothing stays shut out.
    pub fn forget_shut_out(&self) {
        locked(&self.shut_out).clear();
    }

    /// The tool is about to send an Esc that is held for `hold`: it is not the user's.
    pub fn expect_escape(&self, hold: Duration, now: Instant) {
        *self.expected_until.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(now + hold + EXPECTED_SLACK);
    }

    /// Remembers the run `agent` is in, so that an abort ends it.
    pub fn watch(&self, agent: &str, run: &CancellationToken) {
        locked(&self.runs)
            .entry(agent.to_string())
            .or_default()
            .push(run.clone());
    }

    /// An Esc went down at `now`. Returns whether it was the user's, which aborts every run
    /// watched.
    pub fn escape_pressed(&self, now: Instant) -> bool {
        let ours = self
            .expected_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| now <= until);
        if ours {
            return false;
        }
        self.aborted.store(true, Ordering::SeqCst);
        locked(&self.runs)
            .values()
            .flatten()
            .for_each(CancellationToken::cancel);
        for script in locked(&self.scripts).iter() {
            self.shut_out(script);
        }
        true
    }
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether `keys` (as the `key` action takes them) press Escape.
pub fn sends_escape(keys: &str) -> bool {
    crate::page::parse_keys(keys).is_ok_and(|key| key.key == "Escape")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_escape_aborts_and_cancels_the_watched_runs() {
        let abort = Abort::default();
        let run = CancellationToken::new();
        abort.watch("lead", &run);
        assert!(!abort.is_aborted());
        assert!(abort.escape_pressed(Instant::now()));
        assert!(abort.is_aborted());
        assert!(run.is_cancelled());

        // A new request of the user lifts it.
        abort.reset();
        assert!(!abort.is_aborted());
    }

    #[test]
    fn an_escape_the_tool_sends_does_not_abort() {
        let abort = Abort::default();
        let run = CancellationToken::new();
        abort.watch("lead", &run);
        let now = Instant::now();
        abort.expect_escape(Duration::from_millis(500), now);
        // While it is down, and just after it is let go.
        assert!(!abort.escape_pressed(now + Duration::from_millis(10)));
        assert!(!abort.escape_pressed(now + Duration::from_millis(600)));
        assert!(!abort.is_aborted() && !run.is_cancelled());
        // Later, an Esc is the user's again.
        assert!(abort.escape_pressed(now + Duration::from_millis(700)));
        assert!(abort.is_aborted() && run.is_cancelled());
    }

    #[test]
    fn escape_keys_are_recognised_with_modifiers_and_by_name() {
        assert!(sends_escape("Escape"));
        assert!(sends_escape("Control+Escape"));
        assert!(!sends_escape("Enter"));
        assert!(!sends_escape("e"));
        assert!(!sends_escape("Control+"));
    }
}
