//! What stands between the model and the user's mouse and keyboard: the lock between sessions,
//! the list of applications input may go to, and the Esc key.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use azazel_agent::ToolCtx;
use azazel_agent::agent::ABORTED_TEXT;
use azazel_core::ext::{Event, EventHandler, ExtCtx, Outcome};
use azazel_core::process::pid_alive;
use tokio_util::sync::CancellationToken;

use super::abort::{ABORTED_BY_ESC, Abort, sends_escape};
use super::hook::Monitor;
use super::lock::Lock;
use super::scope::{self, Apps};

/// The actions that move the mouse or press keys. `focus` is not one: it changes which window
/// has the keyboard, and the next input action is checked against that window.
pub fn is_input(action: &str) -> bool {
    matches!(action, "move" | "click" | "drag" | "scroll" | "key" | "type")
}

pub struct Safety {
    lock_file: PathBuf,
    allow_apps: Vec<String>,
    apps: Box<dyn Apps>,
    /// Whether any input passed every check since the lock was taken.
    used: AtomicBool,
    abort: Arc<Abort>,
    lock: Arc<Mutex<Option<Lock>>>,
    monitor: Mutex<Option<Monitor>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn release(lock: &Mutex<Option<Lock>>) {
    if let Some(held) = locked(lock).take() {
        held.release();
    }
}

impl Safety {
    /// `home` is the azazel home, where the lock file lives; `allow_apps` is `[screen] allow_apps`.
    pub fn new(home: &std::path::Path, allow_apps: Vec<String>) -> Safety {
        Safety {
            lock_file: home.join("screen.lock"),
            allow_apps,
            apps: Box::new(scope::Desktop),
            used: AtomicBool::new(false),
            abort: Arc::default(),
            lock: Arc::default(),
            monitor: Mutex::new(None),
        }
    }

    fn stopped(&self, cancel: &CancellationToken) -> Result<(), String> {
        if self.abort.is_aborted() {
            return Err(ABORTED_BY_ESC.to_string());
        }
        if cancel.is_cancelled() {
            return Err(ABORTED_TEXT.to_string());
        }
        Ok(())
    }

    /// Refuses an application `[screen] allow_apps` does not list; `which` says where it is.
    fn listed(&self, names: &[String], which: &str) -> Result<(), String> {
        if scope::permits(&self.allow_apps, names) {
            return Ok(());
        }
        Err(format!(
            "input refused: the application {which} is `{}`, and `[screen] allow_apps` lists only {}; \
             focus one of them first",
            names.first().map_or("unknown", String::as_str),
            self.allow_apps.join(", ")
        ))
    }

    /// Takes the lock and starts watching for Esc, unless both are done.
    fn hold(&self, session: &str, agent: &str, cancel: &CancellationToken) -> Result<(), String> {
        {
            let mut held = locked(&self.lock);
            if held.is_none() {
                *held = Some(Lock::acquire(&self.lock_file, session, pid_alive)?);
            }
        }
        self.arm()?;
        self.abort.watch(agent, cancel);
        Ok(())
    }

    /// What must hold before a call touches the desktop for input, which the run `cancel` of
    /// `agent` in `session` is about to send to `window`, or else to the window in front. Takes
    /// the lock and starts watching for Esc, unless it refuses.
    fn check(
        &self,
        session: &str,
        agent: &str,
        cancel: &CancellationToken,
        window: Option<u32>,
    ) -> Result<(), String> {
        self.stopped(cancel)?;
        if !self.allow_apps.is_empty() {
            match window {
                Some(id) => self.listed(&self.apps.window(id)?, "of that window")?,
                None => self.listed(&self.apps.foreground()?, "in the foreground")?,
            }
        }
        self.hold(session, agent, cancel)
    }

    /// The applications that would receive input now: the one in front, and those under
    /// `points`, where the pointer acts (`None`: where it is).
    fn receivers(&self, points: &[Option<(i32, i32)>]) -> Result<(), String> {
        if self.allow_apps.is_empty() {
            return Ok(());
        }
        self.listed(&self.apps.foreground()?, "in the foreground")?;
        for &point in points {
            if let Some(names) = self.apps.at(point) {
                let place = point.map_or("under the pointer".to_string(), |(x, y)| {
                    format!("at screen {x},{y}")
                });
                for names in names? {
                    self.listed(&names, &place)?;
                }
            }
        }
        Ok(())
    }

    /// Checked again right before the input is sent: focusing may have failed, or another window
    /// may have come up. A refusal gives back the lock and the watch if nothing used them.
    fn deliver(
        &self,
        session: &str,
        agent: &str,
        cancel: &CancellationToken,
        points: &[Option<(i32, i32)>],
    ) -> Result<(), String> {
        self.stopped(cancel)?;
        if let Err(why) = self.receivers(points) {
            if !self.used.load(Ordering::SeqCst) {
                self.idle();
            }
            return Err(why);
        }
        self.used.store(true, Ordering::SeqCst);
        self.hold(session, agent, cancel)
    }

    /// Starts watching the keyboard for the user's Esc.
    fn arm(&self) -> Result<(), String> {
        // Unit tests must not hook the keyboard of the desktop they run on.
        if cfg!(test) {
            return Ok(());
        }
        let mut monitor = locked(&self.monitor);
        if monitor.is_some() {
            return Ok(());
        }
        let (abort, lock) = (self.abort.clone(), self.lock.clone());
        let started = Monitor::start(Arc::new(move || {
            // The lock goes at once: whoever aborts has taken the desktop back.
            if abort.escape_pressed(Instant::now()) {
                release(&lock);
            }
        }));
        match started {
            Ok(started) => *monitor = Some(started),
            Err(why) if cfg!(windows) => {
                release(&self.lock);
                return Err(format!(
                    "screen input is off, as the Esc key cannot be watched: {why}"
                ));
            }
            Err(why) => tracing::debug!("screen: {why}"),
        }
        Ok(())
    }

    /// Stops watching the keyboard and lets go of the lock; an abort stays until the user asks
    /// for something new.
    pub fn idle(&self) {
        *locked(&self.monitor) = None;
        release(&self.lock);
        self.used.store(false, Ordering::SeqCst);
    }

    /// The user asked for something new, or the session ended: an abort is over.
    pub fn reset(&self) {
        self.idle();
        self.abort.reset();
    }
}

/// What one `screen` call needs while it acts.
pub struct Run {
    safety: Arc<Safety>,
    cancel: CancellationToken,
    session: String,
    agent: String,
}

impl Run {
    pub fn new(safety: &Arc<Safety>, ctx: &ToolCtx) -> Run {
        Run {
            safety: safety.clone(),
            cancel: ctx.cancel.clone(),
            session: ctx.session_id.clone(),
            agent: ctx.agent_id.clone(),
        }
    }

    /// Whether the call must stop: the run was cancelled or the user pressed Esc.
    pub fn stopped(&self) -> bool {
        self.cancel.is_cancelled() || self.safety.abort.is_aborted()
    }

    /// The error that says why the call stopped.
    pub fn why_stopped(&self) -> String {
        if self.safety.abort.is_aborted() {
            ABORTED_BY_ESC.to_string()
        } else {
            ABORTED_TEXT.to_string()
        }
    }

    /// Checks that input may go ahead (see `Safety::check`), then runs `focus`, which brings
    /// `window` to the front. A refused call does not change the focus.
    pub fn allow_input(
        &self,
        window: Option<u32>,
        focus: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.safety
            .check(&self.session, &self.agent, &self.cancel, window)?;
        focus()
    }

    /// Call right before sending input; `points` are where the pointer acts (see
    /// `Safety::deliver`).
    pub fn allow_delivery(&self, points: &[Option<(i32, i32)>]) -> Result<(), String> {
        self.safety
            .deliver(&self.session, &self.agent, &self.cancel, points)
    }

    /// Sleeps for `time`, in short steps; returns early, with `true`, when the call must stop.
    pub fn pause(&self, time: Duration) -> bool {
        let end = Instant::now() + time;
        loop {
            if self.stopped() {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    /// The tool is about to press `keys` for `hold`: if that is Esc, it is not the user's.
    pub fn expect_escape(&self, keys: &str, hold: Duration) {
        if sends_escape(keys) {
            self.safety.abort.expect_escape(hold, Instant::now());
        }
    }
}

/// Lets go of the desktop when an agent finishes or the session ends, and lifts an abort at the
/// user's next request.
pub struct Lifecycle(pub Arc<Safety>);

#[async_trait]
impl EventHandler for Lifecycle {
    async fn handle(&self, ev: &mut Event, _: &ExtCtx) -> Outcome {
        match ev {
            Event::SessionEnd | Event::UserPrompt { .. } => self.0.reset(),
            Event::Stop { .. } => self.0.idle(),
            _ => {}
        }
        Outcome::Continue
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn only_pointer_and_keyboard_actions_count_as_input() {
        for action in ["move", "click", "drag", "scroll", "key", "type"] {
            assert!(is_input(action), "{action}");
        }
        for action in ["windows", "capture", "focus", "wait", "record"] {
            assert!(!is_input(action), "{action}");
        }
    }

    #[test]
    fn after_the_users_escape_input_fails_until_the_next_request() {
        let home = tempfile::tempdir().unwrap();
        let safety = Safety::new(home.path(), Vec::new());
        let run = CancellationToken::new();
        safety.abort.watch("lead", &run);
        assert!(safety.abort.escape_pressed(Instant::now()));
        assert!(run.is_cancelled());

        let error = safety
            .check("s1", "lead", &CancellationToken::new(), None)
            .unwrap_err();
        assert!(error.contains("pressed Esc"), "{error}");
        // Nothing was locked by the refused call.
        assert!(!home.path().join("screen.lock").exists());

        safety.reset();
        assert!(!safety.abort.is_aborted());
    }

    #[test]
    fn a_session_blocked_by_another_is_told_which() {
        let home = tempfile::tempdir().unwrap();
        // A lock of another session whose process (this one) runs.
        let other = Safety::new(home.path(), Vec::new());
        *locked(&other.lock) =
            Some(Lock::acquire(&home.path().join("screen.lock"), "other-session", pid_alive).unwrap());

        let mine = Safety::new(home.path(), Vec::new());
        let error = mine
            .check("mine", "lead", &CancellationToken::new(), None)
            .unwrap_err();
        assert!(error.contains("other-session"), "{error}");

        // Letting go frees it for the next session.
        other.reset();
        assert!(!home.path().join("screen.lock").exists());
    }

    #[test]
    fn a_cancelled_run_takes_no_lock() {
        let home = tempfile::tempdir().unwrap();
        let safety = Safety::new(home.path(), Vec::new());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            safety.check("s1", "lead", &cancel, None).unwrap_err(),
            ABORTED_TEXT
        );
        assert!(!home.path().join("screen.lock").exists());
    }

    /// A desktop on which window 1 is the game and window 2 the mail, which also covers the
    /// points right of 100.
    struct Fake {
        front: Arc<Mutex<&'static str>>,
    }

    impl Apps for Fake {
        fn foreground(&self) -> Result<scope::Names, String> {
            Ok(vec![locked(&self.front).to_string()])
        }
        fn window(&self, id: u32) -> Result<scope::Names, String> {
            Ok(vec![if id == 1 { "game.exe" } else { "mail.exe" }.to_string()])
        }
        fn at(&self, point: Option<(i32, i32)>) -> Option<Result<[scope::Names; 2], String>> {
            // The pointer rests on the mail. At -1 a window of the mail lies inside one of the
            // game, at -2 the other way round.
            let (hit, root) = match point.map_or(200, |point| point.0) {
                -1 => (2, 1),
                -2 => (1, 2),
                x if x > 100 => (2, 2),
                _ => (1, 1),
            };
            Some(self.window(hit).and_then(|hit| Ok([hit, self.window(root)?])))
        }
    }

    /// A run that may send input to the game only, with `front` in the foreground.
    fn restricted(home: &std::path::Path, front: &'static str) -> (Run, Arc<Mutex<&'static str>>) {
        let front = Arc::new(Mutex::new(front));
        let mut safety = Safety::new(home, vec!["game".to_string()]);
        safety.apps = Box::new(Fake { front: front.clone() });
        let run = Run {
            safety: Arc::new(safety),
            cancel: CancellationToken::new(),
            session: "s1".to_string(),
            agent: "lead".to_string(),
        };
        (run, front)
    }

    #[test]
    fn an_unlisted_window_is_refused_before_it_is_focused() {
        let home = tempfile::tempdir().unwrap();
        // The listed application is in front, the call names another.
        let (run, _) = restricted(home.path(), "game.exe");
        let mut focused = false;
        let error = run
            .allow_input(Some(2), || {
                focused = true;
                Ok(())
            })
            .unwrap_err();
        assert!(error.contains("of that window is `mail.exe`"), "{error}");
        assert!(!focused);
        assert!(!home.path().join("screen.lock").exists());

        // Without a window the input would go to the one in front.
        let (run, _) = restricted(home.path(), "mail.exe");
        let error = run.allow_input(None, || Ok(())).unwrap_err();
        assert!(error.contains("in the foreground is `mail.exe`"), "{error}");
        assert!(!home.path().join("screen.lock").exists());
    }

    #[test]
    fn the_foreground_is_checked_again_after_focusing() {
        let home = tempfile::tempdir().unwrap();
        let (run, front) = restricted(home.path(), "mail.exe");
        // The listed window may be focused from an unlisted one.
        run.allow_input(Some(1), || {
            *locked(&front) = "game.exe";
            Ok(())
        })
        .unwrap();
        run.allow_delivery(&[]).unwrap();
        run.safety.idle();

        // Something else came to the front in between: nothing is sent, nothing stays locked.
        *locked(&front) = "game.exe";
        run.allow_input(Some(1), || {
            *locked(&front) = "mail.exe";
            Ok(())
        })
        .unwrap();
        let error = run.allow_delivery(&[]).unwrap_err();
        assert!(error.contains("in the foreground is `mail.exe`"), "{error}");
        assert!(!home.path().join("screen.lock").exists());
    }

    #[test]
    fn the_window_under_every_point_must_be_listed() {
        let home = tempfile::tempdir().unwrap();
        let (run, _) = restricted(home.path(), "game.exe");
        run.allow_input(None, || Ok(())).unwrap();
        let (listed, mail) = (Some((10, 10)), Some((200, 10)));
        run.allow_delivery(&[listed, Some((90, 10))]).unwrap();
        // Either end of a drag.
        for points in [[mail, listed], [listed, mail]] {
            let error = run.allow_delivery(&points).unwrap_err();
            assert!(error.contains("at screen 200,10 is `mail.exe`"), "{error}");
        }
        let error = run.allow_delivery(&[None]).unwrap_err();
        assert!(error.contains("under the pointer is `mail.exe`"), "{error}");
        // The lock of the input that was sent before stays.
        assert!(home.path().join("screen.lock").exists());
        run.safety.reset();
    }

    #[test]
    fn a_click_needs_the_window_and_its_top_level_window_listed() {
        let home = tempfile::tempdir().unwrap();
        let (run, _) = restricted(home.path(), "game.exe");
        run.allow_input(None, || Ok(())).unwrap();
        for x in [-1, -2] {
            let error = run.allow_delivery(&[Some((x, 0))]).unwrap_err();
            assert!(error.contains("is `mail.exe`"), "{error}");
        }
    }

    #[test]
    fn a_pause_ends_early_when_the_run_is_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let run = Run {
            safety: Arc::new(Safety::new(home.path(), Vec::new())),
            cancel: cancel.clone(),
            session: "s1".to_string(),
            agent: "lead".to_string(),
        };
        assert!(!run.pause(Duration::from_millis(10)));
        cancel.cancel();
        let begun = Instant::now();
        assert!(run.pause(Duration::from_secs(30)));
        assert!(begun.elapsed() < Duration::from_secs(5));
    }
}
