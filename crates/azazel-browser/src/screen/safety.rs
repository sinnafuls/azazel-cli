//! What stands between the model and the user's mouse and keyboard: the lock between sessions,
//! the list of applications input may go to, and the Esc key. The overlay that shows the user an
//! agent is at work follows the same life: up with input, gone when the desktop is let go.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use azazel_agent::ToolCtx;
use azazel_agent::agent::ABORTED_TEXT;
use azazel_core::ext::{Event, EventHandler, ExtCtx, Outcome};
use azazel_core::process::pid_alive;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, InputResult, Key, Keyboard, Mouse};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::abort::{ABORTED_BY_ESC, Abort, sends_escape};
use super::hook::{Monitor, OnEscape};
use super::lock::Lock;
use super::overlay::{Cue, NoOverlay, Overlay, Point, glide_point, glide_time};
use super::scope::{self, Apps};

/// Between the steps of a glide.
const GLIDE_STEP: Duration = Duration::from_millis(8);

/// What sends input: enigo, or a stand-in in tests.
pub trait Hands {
    fn move_mouse(&mut self, x: i32, y: i32, coordinate: Coordinate) -> InputResult<()>;
    fn button(&mut self, button: Button, direction: Direction) -> InputResult<()>;
    fn scroll(&mut self, length: i32, axis: Axis) -> InputResult<()>;
    fn location(&self) -> InputResult<Point>;
    fn key(&mut self, key: Key, direction: Direction) -> InputResult<()>;
    fn text(&mut self, text: &str) -> InputResult<()>;
}

impl Hands for Enigo {
    fn move_mouse(&mut self, x: i32, y: i32, coordinate: Coordinate) -> InputResult<()> {
        Mouse::move_mouse(self, x, y, coordinate)
    }
    fn button(&mut self, button: Button, direction: Direction) -> InputResult<()> {
        Mouse::button(self, button, direction)
    }
    fn scroll(&mut self, length: i32, axis: Axis) -> InputResult<()> {
        Mouse::scroll(self, length, axis)
    }
    fn location(&self) -> InputResult<Point> {
        Mouse::location(self)
    }
    fn key(&mut self, key: Key, direction: Direction) -> InputResult<()> {
        Keyboard::key(self, key, direction)
    }
    fn text(&mut self, text: &str) -> InputResult<()> {
        Keyboard::text(self, text)
    }
}

pub type NewHands = Box<dyn Fn() -> Result<Box<dyn Hands>, String> + Send + Sync>;

/// Starts watching for Esc; dropping what it returns stops the watch.
pub type Watch = Box<dyn Fn(OnEscape) -> Result<Box<dyn Send>, String> + Send + Sync>;

fn new_hands() -> Result<Box<dyn Hands>, String> {
    // Unit tests must not move the mouse of the desktop they run on.
    if cfg!(test) {
        return Err("tests send no input".to_string());
    }
    let enigo = Enigo::new(&enigo::Settings::default()).map_err(|e| e.to_string())?;
    Ok(Box::new(enigo))
}

fn watch_keyboard(on_escape: OnEscape) -> Result<Box<dyn Send>, String> {
    // Unit tests must not hook the keyboard of the desktop they run on.
    if cfg!(test) {
        return Ok(Box::new(()));
    }
    Monitor::start(on_escape).map(|monitor| Box::new(monitor) as Box<dyn Send>)
}

/// The actions that move the mouse or press keys. `focus` is not one: it changes which window
/// has the keyboard, and the next input action is checked against that window.
pub fn is_input(action: &str) -> bool {
    matches!(
        action,
        "move" | "click" | "drag" | "scroll" | "key" | "type" | "set"
    )
}

pub struct Safety {
    lock_file: PathBuf,
    allow_apps: Vec<String>,
    pub(super) apps: Box<dyn Apps>,
    pub(super) hands: NewHands,
    pub(super) watch: Watch,
    abort: Arc<Abort>,
    lock: Arc<Mutex<Option<Lock>>>,
    monitor: Mutex<Option<Box<dyn Send>>>,
    cues: Arc<Cues>,
    /// The agents that hold the desktop: each passed the checks for input and has not ended.
    /// Deciding whether the lock and the watch are still wanted, and taking or dropping them,
    /// happens under this one guard.
    holders: Mutex<HashMap<String, Holder>>,
    /// The agents with a run under way. A call for any other (a script's) holds the desktop
    /// only until it returns. Locked after `holders` where both are.
    running: Mutex<HashSet<String>>,
}

#[derive(Default)]
struct Holder {
    /// A call passed the last check before its input: a later refusal gives nothing back.
    delivered: bool,
    /// Every call in flight keeps a clone, from its first passed check until its `Run` goes,
    /// however it ends.
    calls: Arc<()>,
    /// Takes the agent's overlay down when its run is cancelled.
    watcher: Option<JoinHandle<()>>,
}

impl Holder {
    fn stop_watching(self) {
        if let Some(watcher) = self.watcher {
            watcher.abort();
        }
    }
}

/// The way to the overlay. Nothing is shown for a run that must stop, and the gate keeps a cue
/// sent at that moment from arriving after the hide. It is only held to hand a message on, so
/// the keyboard hook's thread never waits for the overlay.
struct Cues {
    abort: Arc<Abort>,
    overlay: Arc<dyn Overlay>,
    gate: Mutex<Gate>,
}

#[derive(Default)]
struct Gate {
    /// The agent that showed something last.
    last: String,
    /// The calls of each agent that are sending input right now.
    acting: HashMap<String, u32>,
}

impl Cues {
    fn show(&self, agent: &str, cancel: &CancellationToken, cue: Cue) {
        let mut gate = locked(&self.gate);
        if !self.abort.is_aborted() && !cancel.is_cancelled() {
            agent.clone_into(&mut gate.last);
            self.overlay.cue(cue);
        }
    }

    fn hide(&self) {
        let _gate = locked(&self.gate);
        self.overlay.cue(Cue::Hide);
    }

    /// Hides what `agent` showed, unless another agent is acting: the overlay is then its too.
    fn hide_for(&self, agent: &str) {
        let gate = locked(&self.gate);
        if gate.last == agent && gate.acting.keys().all(|other| other == agent) {
            self.overlay.cue(Cue::Hide);
        }
    }

    /// An Esc went down; returns whether it was the user's.
    fn escape(&self, now: Instant) -> bool {
        let users = self.abort.escape_pressed(now);
        if users {
            self.hide();
        }
        users
    }
}

/// One input call with the overlay up. Dropping it hides the overlay unless the input it
/// announced went through: an error or a panic leaves nothing behind.
pub struct Showing<'a> {
    cues: &'a Cues,
    agent: &'a str,
    /// Where the pointer was; `None` when nothing is drawn.
    pub from: Option<Point>,
    done: bool,
}

impl Showing<'_> {
    pub fn done(mut self) {
        self.done = true;
    }
}

impl Drop for Showing<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.cues.hide_for(self.agent);
        }
        let mut gate = locked(&self.cues.gate);
        if let Some(calls) = gate.acting.get_mut(self.agent) {
            *calls -= 1;
            if *calls == 0 {
                gate.acting.remove(self.agent);
            }
        }
    }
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
        let abort: Arc<Abort> = Arc::default();
        Safety {
            lock_file: home.join("screen.lock"),
            allow_apps,
            apps: Box::new(scope::Desktop),
            hands: Box::new(new_hands),
            watch: Box::new(watch_keyboard),
            cues: Arc::new(Cues {
                abort: abort.clone(),
                overlay: Arc::new(NoOverlay),
                gate: Mutex::default(),
            }),
            abort,
            lock: Arc::default(),
            monitor: Mutex::new(None),
            holders: Mutex::default(),
            running: Mutex::default(),
        }
    }

    /// The user's Esc, for a test of what it stops.
    #[cfg(test)]
    pub(super) fn escape_for_test(&self) -> bool {
        self.abort.escape_pressed(Instant::now())
    }

    /// Shows the user what input does, through `overlay`.
    pub fn with_overlay(mut self, overlay: Arc<dyn Overlay>) -> Safety {
        self.cues = Arc::new(Cues {
            abort: self.abort.clone(),
            overlay,
            gate: Mutex::default(),
        });
        self
    }

    /// Takes down what `agent` shows when `cancel` fires: a cancelled run ends without a `Stop`
    /// event, and a `screen` call may not be running to notice.
    fn hide_on_cancel(&self, agent: &str, cancel: &CancellationToken) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if let Some(holder) = locked(&self.holders).get_mut(agent) {
            let (cues, cancel, agent) = (self.cues.clone(), cancel.clone(), agent.to_string());
            let task = runtime.spawn(async move {
                cancel.cancelled().await;
                cues.hide_for(&agent);
            });
            if let Some(old) = holder.watcher.replace(task) {
                old.abort();
            }
        }
    }

    /// Keeps the overlay out of a capture for as long as the guard lives.
    pub fn conceal(&self) -> Option<Box<dyn Send + '_>> {
        self.cues.overlay.conceal()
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

    /// Refuses an application `[screen] allow_apps` does not list; `which` says where it is and
    /// `remedy` what to do about it.
    fn listed(&self, names: &[String], which: &str, remedy: &str) -> Result<(), String> {
        if scope::permits(&self.allow_apps, names) {
            return Ok(());
        }
        Err(format!(
            "input refused: the application {which} is `{}`, and `[screen] allow_apps` lists only {}; \
             {remedy}",
            names.first().map_or("unknown", String::as_str),
            self.allow_apps.join(", ")
        ))
    }

    /// Whether `[screen] allow_apps` limits where input may go.
    pub fn restricted(&self) -> bool {
        !self.allow_apps.is_empty()
    }

    /// Refuses a window of an unlisted application.
    fn window_listed(&self, id: u32) -> Result<(), String> {
        if !self.restricted() {
            return Ok(());
        }
        let names = self.apps.window(id)?;
        self.listed(&names, "of that window", "use a window of a listed one")
    }

    /// Refuses unless the application that has the keyboard is listed.
    fn front_listed(&self) -> Result<(), String> {
        if !self.restricted() {
            return Ok(());
        }
        let names = self.apps.foreground()?;
        self.listed(&names, "in the foreground", "focus one of them first")
    }

    /// Takes the lock and starts watching for Esc, unless both are done, and only then counts
    /// `agent` among those that hold the desktop. Returns what marks a call as in flight.
    fn hold(
        &self,
        holders: &mut HashMap<String, Holder>,
        session: &str,
        agent: &str,
        cancel: &CancellationToken,
    ) -> Result<Arc<()>, String> {
        {
            let mut held = locked(&self.lock);
            if held.is_none() {
                *held = Some(Lock::acquire(&self.lock_file, session, pid_alive)?);
            }
        }
        self.arm()?;
        self.abort.watch(agent, cancel);
        Ok(holders.entry(agent.to_string()).or_default().calls.clone())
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
    ) -> Result<Arc<()>, String> {
        self.stopped(cancel)?;
        match window {
            Some(id) => self.window_listed(id)?,
            None => self.front_listed()?,
        }
        self.hold(&mut locked(&self.holders), session, agent, cancel)
    }

    /// The applications that would receive input now: the one in front, and those under
    /// `points`, where the pointer acts (`None`: where it is).
    fn receivers(&self, points: &[Option<Point>]) -> Result<(), String> {
        if !self.restricted() {
            return Ok(());
        }
        self.front_listed()?;
        for &point in points {
            if let Some(names) = self.apps.at(point) {
                let place = point.map_or("under the pointer".to_string(), |(x, y)| {
                    format!("at screen {x},{y}")
                });
                for names in names? {
                    self.listed(&names, &place, "point at a window of a listed one")?;
                }
            }
        }
        Ok(())
    }

    /// The last check, right before the input is sent: focusing may have failed, or another
    /// window may have come up.
    fn deliver(
        &self,
        session: &str,
        agent: &str,
        cancel: &CancellationToken,
        points: &[Option<Point>],
    ) -> Result<Arc<()>, String> {
        self.stopped(cancel)?;
        self.receivers(points)?;
        let mut holders = locked(&self.holders);
        let call = self.hold(&mut holders, session, agent, cancel)?;
        if let Some(holder) = holders.get_mut(agent) {
            holder.delivered = true;
        }
        Ok(call)
    }

    /// Starts watching the keyboard for the user's Esc.
    fn arm(&self) -> Result<(), String> {
        let mut monitor = locked(&self.monitor);
        if monitor.is_some() {
            return Ok(());
        }
        let (cues, lock) = (self.cues.clone(), self.lock.clone());
        let started = (self.watch)(Arc::new(move || {
            // The lock goes at once: whoever aborts has taken the desktop back.
            if cues.escape(Instant::now()) {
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

    /// A run of `agent` begins: what its calls take stays with it until the run is over.
    pub fn run_started(&self, agent: &str) {
        locked(&self.running).insert(agent.to_string());
    }

    pub fn run_ended(&self, agent: &str) {
        let mut holders = locked(&self.holders);
        locked(&self.running).remove(agent);
        self.drop_holder(&mut holders, agent, |_| true);
    }

    /// `agent` stopped. The last one to leave takes the Esc watch, the lock and the overlay
    /// with it; an abort stays until the user asks for something new.
    pub fn release(&self, agent: &str) {
        self.drop_holder(&mut locked(&self.holders), agent, |_| true);
    }

    /// Gives back what a refused call of `agent` took, unless input of that agent went through.
    fn give_back(&self, agent: &str) {
        let mut holders = locked(&self.holders);
        self.drop_holder(&mut holders, agent, |holder| !holder.delivered);
    }

    /// A call of `agent` returned: without a run nothing else would ever give back its hold.
    fn call_ended(&self, agent: &str) {
        let mut holders = locked(&self.holders);
        if !locked(&self.running).contains(agent) {
            self.drop_holder(&mut holders, agent, |_| true);
        }
    }

    /// Removes the holder of `agent` if `wanted`, but never one with a call in flight.
    fn drop_holder(
        &self,
        holders: &mut HashMap<String, Holder>,
        agent: &str,
        wanted: impl Fn(&Holder) -> bool,
    ) {
        let free = holders
            .get(agent)
            .is_some_and(|holder| Arc::strong_count(&holder.calls) == 1 && wanted(holder));
        if free && let Some(holder) = holders.remove(agent) {
            holder.stop_watching();
            self.abort.forget(agent);
            self.left(holders, agent);
        }
    }

    fn left(&self, holders: &HashMap<String, Holder>, agent: &str) {
        if holders.is_empty() {
            self.let_go();
        } else {
            self.cues.hide_for(agent);
        }
    }

    fn let_go(&self) {
        *locked(&self.monitor) = None;
        release(&self.lock);
        self.cues.hide();
    }

    /// Lets go of the desktop, whoever holds it. No call may be in flight (see `new_request`).
    fn drop_all(&self, holders: &mut HashMap<String, Holder>) {
        for (agent, holder) in holders.drain() {
            holder.stop_watching();
            self.abort.forget(&agent);
        }
        self.let_go();
    }

    /// The user asked for something new: an abort is over. A call that is in flight keeps the
    /// lock, the watch and the overlay, and the next Esc still cancels its run.
    pub fn new_request(&self) {
        let mut holders = locked(&self.holders);
        if holders
            .values()
            .all(|holder| Arc::strong_count(&holder.calls) == 1)
        {
            self.drop_all(&mut holders);
        }
        self.abort.reset();
    }

    /// The session ended. A call still in flight keeps the watch and the lock until it
    /// returns, as no run is left to hold them.
    pub fn reset(&self) {
        let mut holders = locked(&self.holders);
        locked(&self.running).clear();
        let agents: Vec<String> = holders.keys().cloned().collect();
        for agent in agents {
            self.drop_holder(&mut holders, &agent, |_| true);
        }
        if holders.is_empty() {
            self.let_go();
        }
        self.abort.reset();
        self.abort.forget_shut_out();
    }
}

/// What one `screen` call needs while it acts.
pub struct Run {
    pub(super) safety: Arc<Safety>,
    cancel: CancellationToken,
    session: String,
    agent: String,
    /// Held from the first passed check on, so that the call counts as in flight.
    in_flight: Mutex<Option<Arc<()>>>,
    /// The window the call named, checked again before its input is sent.
    target: Mutex<Option<u32>>,
    /// The window, with its process, that has to be in front when real input is sent.
    front: Mutex<Option<(u32, u32)>>,
    /// The extension script that makes this call, when one does.
    pub(super) script: Option<String>,
}

/// The extension behind a call id of `azazel.tools.call`, `lua-<script>-<number>`.
pub(super) fn script_of(call_id: &str) -> Option<String> {
    let (script, _) = call_id.strip_prefix("lua-")?.rsplit_once('-')?;
    Some(script.to_string())
}

impl Drop for Run {
    fn drop(&mut self) {
        self.end_call();
    }
}

impl Run {
    /// The call no longer counts as in flight; nothing when it already does not.
    fn end_call(&self) {
        if locked(&self.in_flight).take().is_none() {
            return;
        }
        if let Some(script) = &self.script {
            self.safety.abort.script_done(script);
        }
        self.safety.call_ended(&self.agent);
    }

    pub fn new(safety: &Arc<Safety>, ctx: &ToolCtx) -> Run {
        let mut run = Run::of(safety.clone(), ctx.cancel.clone(), &ctx.session_id, &ctx.agent_id);
        run.script = script_of(&ctx.call_id);
        run
    }

    pub(super) fn of(safety: Arc<Safety>, cancel: CancellationToken, session: &str, agent: &str) -> Run {
        Run {
            safety,
            cancel,
            session: session.to_string(),
            agent: agent.to_string(),
            in_flight: Mutex::default(),
            target: Mutex::default(),
            front: Mutex::default(),
            script: None,
        }
    }

    /// Keeps the overlay out of a capture for as long as the guard lives.
    pub fn conceal(&self) -> Option<Box<dyn Send + '_>> {
        self.safety.conceal()
    }

    /// Whether the call must stop: the run was cancelled or the user pressed Esc.
    pub fn stopped(&self) -> bool {
        self.cancel.is_cancelled() || self.safety.abort.is_aborted() || self.shut_out()
    }

    fn shut_out(&self) -> bool {
        let script = self.script.as_deref();
        script.is_some_and(|script| self.safety.abort.is_shut_out(script))
    }

    /// The error that says why the call stopped.
    pub fn why_stopped(&self) -> String {
        if self.safety.abort.is_aborted() || self.shut_out() {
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
        if self.shut_out() {
            return Err(ABORTED_BY_ESC.to_string());
        }
        let call = self
            .safety
            .check(&self.session, &self.agent, &self.cancel, window)?;
        *locked(&self.target) = window;
        self.taken(call)?;
        focus().inspect_err(|_| self.give_back())
    }

    /// From here on real input goes only while `window` of the process `pid` is in front.
    pub fn require_front(&self, window: u32, pid: u32) {
        *locked(&self.front) = Some((window, pid));
    }

    fn still_in_front(&self) -> Result<(), String> {
        match *locked(&self.front) {
            Some(wanted) if self.safety.apps.front() != Some(wanted) => Err(format!(
                "nothing was sent: window {} is not in front, and input would go to another one; \
                 `focus` it and try again",
                wanted.0
            )),
            _ => Ok(()),
        }
    }

    /// The last check before input the driver sends in the background: cancel, Esc, the window
    /// still of the process `pid` and of a listed application, and the desktop still this
    /// agent's. The application in front does not matter.
    pub fn allow_background(&self, pid: u32, points: &[Point]) -> Result<(), String> {
        let safety = &self.safety;
        safety
            .stopped(&self.cancel)
            .and_then(|()| match *locked(&self.target) {
                Some(window) if safety.apps.owner(window) != Some(pid) => {
                    Err("nothing was sent: that window is gone".to_string())
                }
                _ => Ok(()),
            })
            .and_then(|()| self.target_listed())
            .and_then(|()| self.inner_listed(points))
            .and_then(|()| {
                let mut holders = locked(&safety.holders);
                let call = safety.hold(&mut holders, &self.session, &self.agent, &self.cancel)?;
                if let Some(holder) = holders.get_mut(&self.agent) {
                    holder.delivered = true;
                }
                *locked(&self.in_flight) = Some(call);
                Ok(())
            })
            .inspect_err(|_| self.give_back())
    }

    /// Takes the lock and watches for Esc ahead of the checks for input, before a wait that
    /// precedes them: an Esc during it then stops what follows.
    pub fn watch_ahead(&self) -> Result<(), String> {
        if self.stopped() {
            return Err(self.why_stopped());
        }
        let safety = &self.safety;
        let call = safety.hold(
            &mut locked(&safety.holders),
            &self.session,
            &self.agent,
            &self.cancel,
        )?;
        self.taken(call)
    }

    /// Counts `call` as this run's, and makes a script's known to an Esc.
    fn taken(&self, call: Arc<()>) -> Result<(), String> {
        let first = locked(&self.in_flight).replace(call).is_none();
        if let Some(script) = self.script.as_ref().filter(|_| first) {
            self.safety.abort.watch_script(script);
            // An Esc since the check did not know the script yet.
            if self.safety.abort.is_aborted() {
                self.safety.abort.shut_out(script);
                self.give_back();
                return Err(ABORTED_BY_ESC.to_string());
            }
        }
        Ok(())
    }

    /// As for the real pointer, another program's window inside the named one has to be of a
    /// listed application too.
    fn inner_listed(&self, points: &[Point]) -> Result<(), String> {
        let safety = &self.safety;
        let Some(window) = (*locked(&self.target)).filter(|_| safety.restricted()) else {
            return Ok(());
        };
        for &point in points {
            if let Some(names) = safety.apps.inner(window, point)? {
                let which = format!("inside that window at screen {},{}", point.0, point.1);
                safety.listed(&names, &which, "use a window of a listed one")?;
            }
        }
        Ok(())
    }

    /// The window the call named is of a listed application still.
    fn target_listed(&self) -> Result<(), String> {
        let target = *locked(&self.target);
        target.map_or(Ok(()), |id| self.safety.window_listed(id))
    }

    /// Whether `[screen] allow_apps` limits where input may go.
    pub fn restricted(&self) -> bool {
        self.safety.restricted()
    }

    /// Refuses a window of an unlisted application.
    pub fn window_listed(&self, id: u32) -> Result<(), String> {
        self.safety.window_listed(id)
    }

    /// Refuses unless the application that has the keyboard is listed.
    pub fn front_listed(&self) -> Result<(), String> {
        self.safety.front_listed()
    }

    /// The check before anything is shown, for a call that checks again after the cursor has
    /// travelled: it takes and keeps nothing.
    pub fn may_deliver(&self, points: &[Option<Point>]) -> Result<(), String> {
        self.safety
            .stopped(&self.cancel)
            .and_then(|()| self.target_listed())
            .and_then(|()| self.still_in_front())
            .and_then(|()| self.safety.receivers(points))
            .inspect_err(|_| self.give_back())
    }

    /// Call right before sending input; `points` are where the pointer acts (see
    /// `Safety::deliver`).
    pub fn allow_delivery(&self, points: &[Option<Point>]) -> Result<(), String> {
        self.target_listed()
            .and_then(|()| self.still_in_front())
            .and_then(|()| {
                self.safety
                    .deliver(&self.session, &self.agent, &self.cancel, points)
            })
            .map(|call| *locked(&self.in_flight) = Some(call))
            .inspect_err(|_| self.give_back())
    }

    /// Gives back what this agent took, unless input of it went through.
    pub fn give_back(&self) {
        // Off the count first, or the call would keep its own holder.
        let counted = locked(&self.in_flight).take().is_some();
        self.safety.give_back(&self.agent);
        if counted {
            if let Some(script) = &self.script {
                self.safety.abort.script_done(script);
            }
            self.safety.call_ended(&self.agent);
        }
    }

    /// A new sender of input.
    pub fn hands(&self) -> Result<Box<dyn Hands>, String> {
        (self.safety.hands)()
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

    /// Input is about to happen: shows the frame on the monitor of `target` (without one, of the
    /// window in front) and the agent's cursor at the pointer.
    /// As [`Run::showing`], for input that leaves the real pointer alone: nothing starts there.
    pub fn showing_background(&self, target: Option<Point>) -> Showing<'_> {
        self.show_from(None, target)
    }

    pub fn showing(&self, target: Option<Point>) -> Showing<'_> {
        // Read only when something is drawn there.
        let from = if self.safety.cues.overlay.draws() {
            self.hands().ok().and_then(|hands| hands.location().ok())
        } else {
            None
        };
        self.show_from(from, target)
    }

    fn show_from(&self, from: Option<Point>, target: Option<Point>) -> Showing<'_> {
        *locked(&self.safety.cues.gate)
            .acting
            .entry(self.agent.clone())
            .or_default() += 1;
        self.safety.hide_on_cancel(&self.agent, &self.cancel);
        self.cue(Cue::Frame(target));
        if let Some(at) = from {
            self.cursor(at);
        }
        Showing {
            cues: &self.safety.cues,
            agent: &self.agent,
            from,
            done: false,
        }
    }

    pub fn cue(&self, cue: Cue) {
        self.safety.cues.show(&self.agent, &self.cancel, cue);
    }

    /// Puts the agent's cursor at `at`, under its name.
    pub fn cursor(&self, at: Point) {
        let name = if self.agent == "lead" {
            "azazel"
        } else {
            &self.agent
        };
        self.cue(Cue::Cursor {
            at,
            name: name.to_string(),
        });
    }

    /// Moves the drawn cursor from `from` to `to` along an eased path; the real pointer stays
    /// where it is until the action jumps it. Nothing, and no delay, without a start to show.
    /// `true` when the call must stop.
    pub fn glide(&self, from: Option<Point>, to: Point) -> bool {
        let Some(from) = from else {
            return self.stopped();
        };
        let time = glide_time(from, to);
        let begun = Instant::now();
        while !time.is_zero() {
            if self.pause(GLIDE_STEP) {
                return true;
            }
            let part = begun.elapsed().as_secs_f64() / time.as_secs_f64();
            self.cursor(glide_point(from, to, part));
            if part >= 1.0 {
                break;
            }
        }
        self.cursor(to);
        self.stopped()
    }

    /// The tool is about to press `keys` for `hold`: if that is Esc, it is not the user's.
    pub fn expect_escape(&self, keys: &str, hold: Duration) {
        if sends_escape(keys) {
            self.safety.abort.expect_escape(hold, Instant::now());
        }
    }
}

/// Lets go of the desktop when an agent stops or the session ends, and lifts an abort at the
/// user's next request. A run that ends any other way is reported through `on_run_end`.
pub struct Lifecycle(pub Arc<Safety>);

#[async_trait]
impl EventHandler for Lifecycle {
    async fn handle(&self, ev: &mut Event, _: &ExtCtx) -> Outcome {
        match ev {
            Event::SessionEnd => self.0.reset(),
            Event::UserPrompt { .. } => self.0.new_request(),
            Event::Stop { agent, .. } => self.0.release(&agent.id),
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
        fn owner(&self, id: u32) -> Option<u32> {
            Some(id)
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
        safety.run_started("lead");
        let run = Run::of(Arc::new(safety), CancellationToken::new(), "s1", "lead");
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
        run.safety.reset();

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

    /// Remembers what it was asked to show.
    #[derive(Default)]
    struct Shown(Mutex<Vec<Cue>>);

    impl Overlay for Shown {
        fn cue(&self, cue: Cue) {
            locked(&self.0).push(cue);
        }
    }

    impl Shown {
        fn take(&self) -> Vec<Cue> {
            std::mem::take(&mut *locked(&self.0))
        }
    }

    fn watched(home: &std::path::Path, agent: &str) -> (Arc<Shown>, Run) {
        let fake = Arc::new(Shown::default());
        let safety = Arc::new(Safety::new(home, Vec::new()).with_overlay(fake.clone()));
        let run = Run::of(safety, CancellationToken::new(), "s1", agent);
        (fake, run)
    }

    fn cursor(name: &str) -> Cue {
        Cue::Cursor {
            at: (3, 4),
            name: name.to_string(),
        }
    }

    /// Another run of the same desktop.
    fn also(run: &Run, agent: &str) -> Run {
        Run::of(run.safety.clone(), CancellationToken::new(), "s1", agent)
    }

    /// An input call that passes its checks and goes through.
    fn act(run: &Run) {
        let run = &Run::of(run.safety.clone(), run.cancel.clone(), "s1", &run.agent);
        run.safety.run_started(&run.agent);
        run.allow_input(None, || Ok(())).unwrap();
        run.allow_delivery(&[]).unwrap();
        run.showing(None).done();
    }

    #[test]
    fn input_shows_the_overlay_and_letting_go_hides_it() {
        let home = tempfile::tempdir().unwrap();
        let (fake, run) = watched(home.path(), "coder-2");
        run.safety.run_started("coder-2");
        let call = also(&run, "coder-2");
        call.allow_input(None, || Ok(())).unwrap();
        call.showing(Some((1, 2))).done();
        call.cursor((3, 4));
        drop(call);
        // A sub-agent works under its own name.
        assert_eq!(fake.take(), [Cue::Frame(Some((1, 2))), cursor("coder-2")]);
        run.safety.release("coder-2");
        assert_eq!(fake.take(), [Cue::Hide]);
        assert!(!home.path().join("screen.lock").exists());
        // An agent that never sent input takes nothing down.
        run.safety.release("lead");
        assert_eq!(fake.take(), []);
    }

    #[test]
    fn one_agent_ending_leaves_the_others_their_desktop() {
        let home = tempfile::tempdir().unwrap();
        let (fake, lead) = watched(home.path(), "lead");
        let tester = also(&lead, "playtester-1");
        act(&tester);
        act(&lead);
        // The tester is in the middle of an action when the lead's turn ends.
        let acting = tester.showing(None);
        fake.take();
        lead.safety.release("lead");
        assert_eq!(fake.take(), []);
        assert!(home.path().join("screen.lock").exists());
        acting.done();

        // What the lead showed last goes with it; the desktop stays with the tester.
        act(&lead);
        fake.take();
        lead.safety.release("lead");
        assert_eq!(fake.take(), [Cue::Hide]);
        assert!(home.path().join("screen.lock").exists());

        tester.safety.release("playtester-1");
        assert!(!home.path().join("screen.lock").exists());
    }

    #[test]
    fn input_that_fails_or_panics_leaves_nothing_on_screen() {
        let home = tempfile::tempdir().unwrap();
        let (fake, run) = watched(home.path(), "lead");
        let failing = || -> Result<(), String> {
            let showing = run.showing(None);
            Err::<(), _>("injection failed".to_string())?;
            showing.done();
            Ok(())
        };
        assert!(failing().is_err());
        assert_eq!(fake.take(), [Cue::Frame(None), Cue::Hide]);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _showing = run.showing(None);
            panic!("in the middle of an action");
        }));
        assert!(panicked.is_err());
        assert_eq!(fake.take(), [Cue::Frame(None), Cue::Hide]);
    }

    #[test]
    fn the_users_escape_hides_the_overlay_and_nothing_brings_it_back() {
        let home = tempfile::tempdir().unwrap();
        let (fake, run) = watched(home.path(), "lead");
        act(&run);
        fake.take();
        assert!(run.safety.cues.escape(Instant::now()));
        assert_eq!(fake.take(), [Cue::Hide]);
        run.cue(Cue::Click);
        run.showing(None).done();
        assert_eq!(fake.take(), []);
        // The run ending does not lift the abort.
        run.safety.release("lead");
        assert!(run.safety.abort.is_aborted());

        // The tool's own Esc hides nothing.
        let (fake, run) = watched(home.path(), "lead");
        run.expect_escape("Escape", Duration::ZERO);
        assert!(!run.safety.cues.escape(Instant::now()));
        assert_eq!(fake.take(), []);
    }

    #[tokio::test]
    async fn cancelling_a_run_hides_what_its_agent_showed() {
        let home = tempfile::tempdir().unwrap();
        let (fake, lead) = watched(home.path(), "lead");
        let tester = also(&lead, "playtester-1");
        act(&lead);
        act(&tester);
        fake.take();
        // The tester showed last: the lead's cancel is not about it.
        lead.cancel.cancel();
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(fake.take(), []);
        tester.cancel.cancel();
        for _ in 0..100 {
            if !locked(&fake.0).is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(fake.take(), [Cue::Hide]);
        lead.safety.reset();
    }

    #[test]
    fn a_refusal_gives_back_only_what_its_call_took() {
        let home = tempfile::tempdir().unwrap();
        let (first, front) = restricted(home.path(), "game.exe");
        first.allow_input(None, || Ok(())).unwrap();
        first.allow_delivery(&[]).unwrap();
        // A later call of the same agent is refused: what it held before stays.
        let later = also(&first, "lead");
        later.allow_input(None, || Ok(())).unwrap();
        *locked(&front) = "mail.exe";
        later.allow_delivery(&[]).unwrap_err();
        assert!(home.path().join("screen.lock").exists());
        first.safety.reset();
    }

    /// Counts the keyboard watches that are up.
    fn counted(safety: &mut Safety) -> Arc<Mutex<u32>> {
        struct Up(Arc<Mutex<u32>>);
        impl Drop for Up {
            fn drop(&mut self) {
                *locked(&self.0) -= 1;
            }
        }
        let up: Arc<Mutex<u32>> = Arc::default();
        let seen = up.clone();
        safety.watch = Box::new(move |_| {
            *locked(&seen) += 1;
            Ok(Box::new(Up(seen.clone())))
        });
        up
    }

    #[test]
    fn a_refusal_gives_back_the_watch_unless_input_went_through() {
        let home = tempfile::tempdir().unwrap();
        let front = Arc::new(Mutex::new("game.exe"));
        let mut safety = Safety::new(home.path(), vec!["game".to_string()]);
        safety.apps = Box::new(Fake { front: front.clone() });
        let up = counted(&mut safety);
        let run = Run::of(Arc::new(safety), CancellationToken::new(), "s1", "lead");

        for check in [Run::may_deliver, Run::allow_delivery] {
            run.allow_input(None, || Ok(())).unwrap();
            assert_eq!(*locked(&up), 1);
            *locked(&front) = "mail.exe";
            check(&run, &[]).unwrap_err();
            assert_eq!(*locked(&up), 0);
            assert!(!home.path().join("screen.lock").exists());
            *locked(&front) = "game.exe";
        }
        // The check before showing takes nothing by itself: its refusal twice over is harmless,
        // and a passing one does not count as input.
        run.allow_input(None, || Ok(())).unwrap();
        run.may_deliver(&[]).unwrap();
        *locked(&front) = "mail.exe";
        run.allow_delivery(&[]).unwrap_err();
        assert_eq!(*locked(&up), 0);
    }

    #[test]
    fn a_watch_that_cannot_start_refuses_input_and_keeps_nothing() {
        let home = tempfile::tempdir().unwrap();
        let mut safety = Safety::new(home.path(), Vec::new());
        safety.watch = Box::new(|_| Err("no hook".to_string()));
        let run = Run::of(Arc::new(safety), CancellationToken::new(), "s1", "lead");
        let outcome = run.allow_input(None, || Ok(()));
        // Elsewhere there is no Esc watch to miss.
        if cfg!(windows) {
            assert!(outcome.unwrap_err().contains("Esc key cannot be watched"));
            assert!(!home.path().join("screen.lock").exists());
            assert!(locked(&run.safety.holders).is_empty());
        } else {
            outcome.unwrap();
        }
    }

    #[test]
    fn a_prompt_during_input_keeps_the_desktop_and_esc_still_cancels_the_run() {
        let home = tempfile::tempdir().unwrap();
        let mut safety = Safety::new(home.path(), Vec::new());
        let up = counted(&mut safety);
        let run = Run::of(Arc::new(safety), CancellationToken::new(), "s1", "lead");
        // Past the first check only: nothing is shown yet, and the call already counts.
        run.allow_input(None, || Ok(())).unwrap();
        run.safety.new_request();
        assert_eq!(*locked(&up), 1);
        assert!(home.path().join("screen.lock").exists());
        assert!(run.safety.cues.escape(Instant::now()));
        assert!(run.cancel.is_cancelled());

        // Once the call is over, the next request lets go.
        let (safety, cancel) = (run.safety.clone(), run.cancel.clone());
        drop(run);
        safety.new_request();
        assert_eq!(*locked(&up), 0);
        assert!(!home.path().join("screen.lock").exists());
        // And an Esc is no longer about that run.
        let next = Run::of(safety, CancellationToken::new(), "s1", "scout-1");
        next.allow_input(None, || Ok(())).unwrap();
        assert!(!locked(&next.safety.holders).contains_key("lead"));
        assert!(next.safety.cues.escape(Instant::now()));
        assert!(next.cancel.is_cancelled() && cancel.is_cancelled());
    }

    #[test]
    fn a_call_without_a_run_gives_everything_back_when_it_returns() {
        let home = tempfile::tempdir().unwrap();
        let lock = home.path().join("screen.lock");
        let front = Arc::new(Mutex::new("game.exe"));
        let mut safety = Safety::new(home.path(), vec!["game".to_string()]);
        safety.apps = Box::new(Fake { front: front.clone() });
        let up = counted(&mut safety);
        let safety = Arc::new(safety);
        let call = || Run::of(safety.clone(), CancellationToken::new(), "s1", "lead");
        let free = |how: &str| {
            assert_eq!(*locked(&up), 0, "{how}");
            assert!(!lock.exists(), "{how}");
        };

        let run = call();
        run.allow_input(None, || Ok(())).unwrap();
        run.allow_delivery(&[]).unwrap();
        assert!(lock.exists());
        drop(run);
        free("success");

        // Input went through, then something failed.
        let run = call();
        run.allow_delivery(&[]).unwrap();
        run.give_back();
        drop(run);
        free("error");

        let run = call();
        run.allow_input(None, || Ok(())).unwrap();
        *locked(&front) = "mail.exe";
        run.allow_delivery(&[]).unwrap_err();
        drop(run);
        free("refusal");
        *locked(&front) = "game.exe";

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let run = call();
            run.allow_delivery(&[]).unwrap();
            panic!("in the middle of an action");
        }));
        assert!(panicked.is_err());
        free("panic");
    }

    #[test]
    fn a_run_or_session_ending_under_a_call_keeps_watch_and_lock_until_it_returns() {
        for session_ends in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let lock = home.path().join("screen.lock");
            let mut safety = Safety::new(home.path(), Vec::new());
            let up = counted(&mut safety);
            let safety = Arc::new(safety);
            safety.run_started("lead");
            let script = Run::of(safety.clone(), CancellationToken::new(), "s1", "lead");
            script.allow_delivery(&[]).unwrap();
            if session_ends {
                safety.reset();
            } else {
                safety.release("lead");
                safety.run_ended("lead");
            }
            assert_eq!(*locked(&up), 1);
            assert!(lock.exists());
            drop(script);
            assert_eq!(*locked(&up), 0);
            assert!(!lock.exists());
        }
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

    /// Window 1 is the game until another program takes its handle.
    struct Changing(Arc<Mutex<&'static str>>);

    impl Apps for Changing {
        fn foreground(&self) -> Result<scope::Names, String> {
            Ok(vec!["game.exe".to_string()])
        }
        fn window(&self, _: u32) -> Result<scope::Names, String> {
            Ok(vec![locked(&self.0).to_string()])
        }
        fn owner(&self, id: u32) -> Option<u32> {
            Some(id)
        }
        fn at(&self, _: Option<(i32, i32)>) -> Option<Result<[scope::Names; 2], String>> {
            None
        }
    }

    #[test]
    fn the_named_window_is_checked_again_before_its_input_is_sent() {
        let home = tempfile::tempdir().unwrap();
        let owner = Arc::new(Mutex::new("game.exe"));
        let mut safety = Safety::new(home.path(), vec!["game".to_string()]);
        safety.apps = Box::new(Changing(owner.clone()));
        let run = Run::of(Arc::new(safety), CancellationToken::new(), "s1", "lead");
        run.allow_input(Some(1), || Ok(())).unwrap();
        *locked(&owner) = "mail.exe";
        for error in [run.may_deliver(&[]), run.allow_delivery(&[])] {
            let error = error.unwrap_err();
            assert!(error.contains("is `mail.exe`"), "{error}");
        }
    }

    #[test]
    fn a_pause_ends_early_when_the_run_is_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let safety = Arc::new(Safety::new(home.path(), Vec::new()));
        let run = Run::of(safety, cancel.clone(), "s1", "lead");
        assert!(!run.pause(Duration::from_millis(10)));
        cancel.cancel();
        let begun = Instant::now();
        assert!(run.pause(Duration::from_secs(30)));
        assert!(begun.elapsed() < Duration::from_secs(5));
    }
}
