//! `expect` and `wait_for`: conditions on what a window shows, checked against a fresh reading.
//!
//! They see what `elements` shows and no more. A value that is not shown there is not compared
//! either: a yes or no about it would tell it, one guess at a time.

use serde::Deserialize;
use tokio::time::Instant;

use super::driven::{blocking, locked, said};
use super::elements::{self, Row};
use super::*;

const MAX_CONDITIONS: usize = 8;
/// The longest text of a condition.
const MAX_TEXT: usize = 200;
/// Elements named where an expected one is missing.
const MAX_SEEN: usize = 5;
/// How long an expectation may take to come true after its action.
pub(super) const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });
/// Between two readings of a window that is waited on.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 250 });

/// One thing that is to be true of a window.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Condition {
    /// The role as `elements` names it.
    role: Option<String>,
    /// Part of the name of an element or of a text, ignoring case.
    text: Option<String>,
    /// The whole value of the element.
    value: Option<String>,
    value_contains: Option<String>,
    /// No element has this role and text.
    gone: bool,
    /// Part of the window's title, ignoring case.
    title: Option<String>,
}

impl Condition {
    fn check(&self) -> Result<(), String> {
        let texts = [
            &self.role,
            &self.text,
            &self.value,
            &self.value_contains,
            &self.title,
        ];
        if texts
            .iter()
            .any(|t| t.as_ref().is_some_and(|t| t.chars().count() > MAX_TEXT))
        {
            return Err(format!(
                "the texts of a condition are at most {MAX_TEXT} characters"
            ));
        }
        let empty = |t: &Option<String>| t.as_ref().is_some_and(|t| t.is_empty());
        if empty(&self.role) || empty(&self.text) || empty(&self.title) {
            return Err("`role`, `text` and `title` of a condition cannot be empty".to_string());
        }
        let named = self.role.is_some() || self.text.is_some();
        let valued = self.value.is_some() || self.value_contains.is_some();
        match &self.title {
            Some(_) if named || valued || self.gone => {
                Err("`title` is a condition of its own; put it in a second one".to_string())
            }
            None if !named => Err("a condition needs `role`, `text` or `title`".to_string()),
            _ if self.gone && valued => Err("`gone` takes no value".to_string()),
            _ => Ok(()),
        }
    }

    /// The condition as the model wrote it, on one line.
    fn describe(&self) -> String {
        if let Some(title) = &self.title {
            return format!("a title containing \"{}\"", elements::clean(title));
        }
        let mut out = String::from(if self.gone { "no " } else { "" });
        out.push_str(&elements::clean(self.role.as_deref().unwrap_or("element")));
        if let Some(text) = &self.text {
            out.push_str(&format!(" \"{}\"", elements::clean(text)));
        }
        if let Some(value) = &self.value {
            out.push_str(&format!(" with value \"{}\"", elements::clean(value)));
        }
        if let Some(part) = &self.value_contains {
            out.push_str(&format!(" with a value containing \"{}\"", elements::clean(part)));
        }
        out
    }

    fn names(&self, row: &Row) -> bool {
        self.role.as_ref().is_none_or(|role| *role == row.role)
            && self
                .text
                .as_ref()
                .is_none_or(|text| row.label.to_lowercase().contains(&text.to_lowercase()))
    }
}

/// One condition or a list of them, which all have to hold.
#[derive(Debug, Deserialize)]
#[serde(try_from = "Value")]
pub(super) struct Conditions(Vec<Condition>);

impl TryFrom<Value> for Conditions {
    type Error = String;

    fn try_from(value: Value) -> Result<Self, String> {
        let list = match value {
            Value::Array(list) => list,
            one => vec![one],
        };
        if list.is_empty() || list.len() > MAX_CONDITIONS {
            return Err(format!("give 1 to {MAX_CONDITIONS} conditions"));
        }
        let list: Vec<Condition> = list
            .into_iter()
            .map(|one| {
                let one: Condition = serde_json::from_value(one).map_err(|e| format!("a condition: {e}"))?;
                one.check()?;
                Ok::<_, String>(one)
            })
            .collect::<Result<_, _>>()?;
        Ok(Conditions(list))
    }
}

/// What a check came to.
#[derive(Debug)]
pub(super) enum Verdict {
    Met,
    /// What is expected and what is there instead.
    NotMet(String),
    /// A condition asks about a value that is not to be read.
    Refused,
    /// The window could not be read, or not enough of it.
    Unchecked(String),
}

pub(super) const REFUSED: &str = "a condition asks for the value of a password field, or of a field not known \
                       to be none, and such a value is never read or compared; leave it out, or \
                       narrow `text` to another field";

impl Verdict {
    /// What the result of an action says of its `expect`.
    pub(super) fn expectation(&self) -> String {
        match self {
            Verdict::Met => "Expectation met".to_string(),
            Verdict::NotMet(seen) => format!("Expectation not met: {seen}"),
            Verdict::Refused => format!("The expectation was not checked: {REFUSED}"),
            Verdict::Unchecked(why) => format!("Could not check the expectation: {why}"),
        }
    }
}

/// Whether all `conditions` hold in `state`, the reading of a window with this title.
fn evaluate(conditions: &Conditions, state: &super::cua::WindowState, title: &str) -> Verdict {
    let rows = elements::rows(state);
    let mut unmet = Vec::new();
    let mut unknown = None;
    for condition in &conditions.0 {
        if let Some(part) = &condition.title {
            if !title.to_lowercase().contains(&part.to_lowercase()) {
                unmet.push(format!(
                    "expected {}; the title is \"{title}\"",
                    condition.describe()
                ));
            }
            continue;
        }
        let there: Vec<&Row> = rows.iter().filter(|row| condition.names(row)).collect();
        if condition.gone {
            if let Some(row) = there.first() {
                unmet.push(format!(
                    "expected {}; still there: {}",
                    condition.describe(),
                    shown(row)
                ));
            } else if state.truncated || rows.is_empty() {
                unknown = Some("not all of the window could be read, so nothing is known to be gone");
            }
            continue;
        }
        let valued = condition.value.is_some() || condition.value_contains.is_some();
        // Refused before any value is looked at, so that the answer does not depend on it.
        if valued && there.iter().any(|row| row.element.is_some_and(elements::closed)) {
            return Verdict::Refused;
        }
        let holds = |row: &&Row| {
            if !valued {
                return true;
            }
            row.element.is_some_and(|element| {
                let value = elements::visible(&element.value);
                condition
                    .value
                    .as_ref()
                    .is_none_or(|v| value == elements::visible(v))
                    && condition
                        .value_contains
                        .as_ref()
                        .is_none_or(|v| value.contains(&elements::visible(v)))
            })
        };
        if there.iter().any(holds) {
            continue;
        }
        if there.is_empty() && state.truncated {
            unknown = Some("not all of the window could be read, and it is not in what was");
            continue;
        }
        let seen = if there.is_empty() {
            let like: Vec<String> = rows
                .iter()
                .filter(|row| condition.role.as_ref().is_some_and(|role| *role == row.role))
                .take(MAX_SEEN)
                .map(shown)
                .collect();
            match like.is_empty() {
                true => "there is none".to_string(),
                false => format!("there is none, but there is {}", like.join(", ")),
            }
        } else {
            let found: Vec<String> = there
                .iter()
                .take(MAX_SEEN)
                .map(|row| {
                    let value = row.element.map(|e| elements::clean(&e.value));
                    format!("{} with value \"{}\"", shown(row), value.unwrap_or_default())
                })
                .collect();
            format!("seen {}", found.join(", "))
        };
        unmet.push(format!("expected {}; {seen}", condition.describe()));
    }
    if !unmet.is_empty() {
        Verdict::NotMet(unmet.join("; "))
    } else {
        match unknown {
            Some(why) => Verdict::Unchecked(why.to_string()),
            None => Verdict::Met,
        }
    }
}

fn shown(row: &Row) -> String {
    format!("{} \"{}\"", row.role, row.label)
}

/// Refuses `expect` and `wait_for` where they would not be looked at.
pub(super) fn fits(input: &Input) -> Result<(), String> {
    if input.expect.is_some() {
        if !matches!(
            input.action.as_str(),
            "click" | "type" | "set" | "key" | "scroll" | "drag"
        ) {
            return Err(
                "`expect` goes with click, type, set, key, scroll and drag; `wait` takes \
                        `wait_for`"
                    .to_string(),
            );
        }
        if input.foreground {
            return Err(
                "nothing was sent: `expect` works in the background only; leave it out \
                        with `foreground: true`"
                    .to_string(),
            );
        }
    }
    if input.wait_for.is_some() && input.action != "wait" {
        return Err("`wait_for` goes with `wait`; an action takes `expect`".to_string());
    }
    Ok(())
}

impl ScreenTool {
    /// `wait` with `wait_for`.
    pub(super) async fn wait_for(&self, input: &Input, run: &Run, ctx: &ToolCtx) -> Done {
        let Some(conditions) = &input.wait_for else {
            return Err("`wait` needs `wait_for`".to_string());
        };
        let limit = input.ms.unwrap_or(MAX_WAIT_MS);
        if limit > MAX_WAIT_MS {
            return Err(format!("`ms` is at most {MAX_WAIT_MS}"));
        }
        let selector = input
            .window
            .as_ref()
            .ok_or("`wait_for` needs `window`, an id or part of a title")?;
        if !self.driver {
            return Err("`wait_for` needs Cua Driver, and `[screen] driver` is \"off\"".to_string());
        }
        let window = self.one_window(selector)?;
        run.window_listed(window.id)?;
        if !self.cua.installed().await.map_err(said)? {
            return Err(
                "`wait_for` needs Cua Driver; `elements` or `azazel screen install` \
                        installs it"
                    .to_string(),
            );
        }
        // So that Esc is watched for. Another session with the desktop does not stop a reading.
        if let Err(why) = run.watch_ahead()
            && run.stopped()
        {
            return Err(why);
        }
        let begun = Instant::now();
        let limit = Duration::from_millis(limit);
        let (verdict, read) = self
            .until(conditions, window.id, window.pid, limit, run, ctx)
            .await;
        run.give_back();
        let after = begun.elapsed().as_millis();
        let ended = ended(read, window.id);
        match verdict {
            Verdict::Met => say(format!("met after {after} ms{ended}")),
            Verdict::NotMet(seen) => say(format!("not met after {after} ms: {seen}{ended}")),
            Verdict::Refused => Err(format!("{REFUSED}{ended}")),
            Verdict::Unchecked(why) => Err(format!("could not check: {why}{ended}")),
        }
    }

    /// Reads the window until the conditions hold, `limit` is over or there is no use in going
    /// on. Also says whether the window was read at all.
    pub(super) async fn until(
        &self,
        conditions: &Conditions,
        window: u32,
        pid: u32,
        limit: Duration,
        run: &Run,
        ctx: &ToolCtx,
    ) -> (Verdict, bool) {
        let end = Instant::now() + limit;
        let mut read = false;
        loop {
            // A window that cannot be read ends it; a reading that does not settle the conditions,
            // as of one that is loading or too large, is made again.
            let verdict = match self.observe(conditions, window, pid, run, ctx).await {
                Ok(verdict) => verdict,
                Err(why) => return (Verdict::Unchecked(why), read),
            };
            read = true;
            let left = end.saturating_duration_since(Instant::now());
            let settled = matches!(verdict, Verdict::Met | Verdict::Refused);
            if settled || left.is_zero() {
                return (verdict, read);
            }
            tokio::select! {
                _ = tokio::time::sleep(left.min(POLL)) => {}
                _ = ctx.cancel.cancelled() => {}
            }
        }
    }

    /// One fresh reading of the window, and what the conditions say of it.
    async fn observe(
        &self,
        conditions: &Conditions,
        window: u32,
        pid: u32,
        run: &Run,
        ctx: &ToolCtx,
    ) -> Result<Verdict, String> {
        let (found, state) = self.fresh(window, pid, run, ctx).await?;
        Ok(evaluate(conditions, &state, &found.title))
    }

    /// A reading of the window made now, which ends the refs given for it.
    pub(super) async fn fresh(
        &self,
        window: u32,
        pid: u32,
        run: &Run,
        ctx: &ToolCtx,
    ) -> Result<(driven::Found, super::cua::WindowState), String> {
        if run.stopped() {
            return Err(run.why_stopped());
        }
        let gone = || "the window is gone: it closed, or its id is another program's now".to_string();
        if self.safety.apps.owner(window) != Some(pid) {
            return Err(gone());
        }
        run.window_listed(window)?;
        let safety = self.safety.clone();
        let found = blocking(move || {
            let title = safety.apps.find(&json!(window))?.title;
            Ok((elements::clean(&title), safety.apps.place(window)?))
        })
        .await?;
        let (title, at) = found;
        let found = driven::Found {
            id: u64::from(window),
            pid,
            title,
            at,
        };
        let mut state = self.read(&found, true, None, ctx).await.map_err(said)?;
        // The driver may know the elements of the earlier reading no longer.
        locked(&self.state.refs).retire(found.id);
        if self.safety.apps.owner(window) != Some(pid) {
            return Err(gone());
        }
        self.ask_about_passwords(found.id, &mut state).await?;
        Ok((found, state))
    }
}

pub(super) fn ended(read: bool, window: u32) -> String {
    match read {
        true => format!(". The refs of window {window} have ended; `elements` lists new ones"),
        false => String::new(),
    }
}
