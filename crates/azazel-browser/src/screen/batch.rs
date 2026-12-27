//! `steps`: several actions on one window in one call, each sent and checked as it would be
//! alone. Nothing is sent before the whole list was looked at, and the first step that does not
//! do what it was meant to ends it.

use tokio::time::Instant;

use super::acting::{click_step, key_names, scroll_steps};
use super::cua::Effect;
use super::cua::Fetch;
use super::driven::{locked, said};
use super::elements::{self, Named};
use super::expect::Verdict;
use super::*;

pub(super) const MAX_STEPS: usize = 10;
/// No step starts, and no wait goes on, after this.
const LIMIT: Duration = Duration::from_secs(60);
/// A wait looks for an Esc this often.
const SLICE: Duration = Duration::from_millis(100);

/// What a step may hold.
const FIELDS: &[&str] = &[
    "action",
    "window",
    "ref",
    "capture_id",
    "x",
    "y",
    "button",
    "double",
    "count",
    "modifiers",
    "from",
    "to",
    "duration_ms",
    "dx",
    "dy",
    "keys",
    "repeat",
    "hold_ms",
    "text",
    "ms",
    "expect",
    "wait_for",
    "foreground",
];

/// The steps as the user is asked to approve them, with all that is to be typed.
pub(super) fn listed(input: &Value, steps: &[Value]) -> String {
    let window = input.get("window").map(Value::to_string).unwrap_or_default();
    let mut out = format!("steps in window {}:", shown(&window));
    for (number, step) in steps.iter().enumerate() {
        out.push_str(&format!("\n{}. {}", number + 1, shown(&step.to_string())));
    }
    out
}

/// JSON with what would not be seen, or would reorder what is around it, written out.
fn shown(json: &str) -> String {
    json.chars()
        .map(|c| match elements::visible(&c.to_string()).is_empty() {
            true => c.escape_unicode().to_string(),
            false => c.to_string(),
        })
        .collect()
}

/// One step, as far as it can be judged without the window.
fn parse(step: &Value) -> Result<Input, String> {
    let fields = step.as_object().ok_or("a step is an object")?;
    if let Some((name, _)) = fields
        .iter()
        .find(|(name, value)| !value.is_null() && !FIELDS.contains(&name.as_str()))
    {
        return Err(format!("a step takes no `{}`", elements::clean(name)));
    }
    let input: Input = serde_json::from_value(step.clone()).map_err(|e| format!("invalid: {e}"))?;
    if input.foreground {
        return Err("`steps` works in the background only; leave `foreground` out".to_string());
    }
    let by_ref = input.reference.is_some();
    let text = || input.text.as_ref().ok_or("it needs `text`");
    match input.action.as_str() {
        "click" => {
            click_step(&input)?;
            if !by_ref && (input.x.is_none() || input.y.is_none()) {
                return Err("`click` needs `x` and `y`, or `ref`".to_string());
            }
        }
        "type" => {
            text()?;
        }
        "set" => {
            text()?;
            if !by_ref {
                return Err("`set` needs `ref`, from `elements`".to_string());
            }
        }
        "key" => {
            key_names(input.keys.as_deref().ok_or("`key` needs `keys`")?)?;
            key_repeats(input.repeat, Duration::ZERO)?;
            if input.hold_ms.is_some_and(|ms| ms > 0) {
                return Err("holding a key is not done in the background".to_string());
            }
        }
        "scroll" => {
            scroll_steps(&input)?;
            if !by_ref && input.x.is_some() != input.y.is_some() {
                return Err("`scroll` needs both `x` and `y`, or neither".to_string());
            }
        }
        "drag" => {
            if input.to.is_none() || (!by_ref && input.from.is_none()) {
                return Err("`drag` needs `to`, and `from` or `ref`".to_string());
            }
        }
        "wait" => match input.ms {
            Some(ms) if ms > MAX_WAIT_MS => return Err(format!("`ms` is at most {MAX_WAIT_MS}")),
            None if input.wait_for.is_none() => {
                return Err("`wait` needs `ms` or `wait_for`".to_string());
            }
            _ => {}
        },
        other => {
            return Err(format!(
                "`{}` is not a step; click, type, set, key, scroll, drag and wait are",
                elements::clean(other)
            ));
        }
    }
    expect::fits(&input)?;
    Ok(input)
}

/// What a step came to.
struct Ran {
    said: String,
    /// Why no further step runs.
    stop: Option<&'static str>,
}

impl ScreenTool {
    /// The `steps` action.
    pub(super) async fn batch(
        &self,
        input: &Input,
        run: &Run,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Done {
        let nothing = |why: String| format!("nothing was sent: {why}");
        if input.foreground {
            return Err(nothing(
                "`steps` works in the background only; leave `foreground` out".to_string(),
            ));
        }
        let list = input.steps.as_deref().unwrap_or_default();
        if list.is_empty() || list.len() > MAX_STEPS {
            return Err(nothing(format!("`steps` takes 1 to {MAX_STEPS} steps")));
        }
        let mut steps = Vec::new();
        for (number, step) in list.iter().enumerate() {
            let step = parse(step).map_err(|why| nothing(format!("step {}: {why}", number + 1)))?;
            steps.push(step);
        }
        let selector = input
            .window
            .as_ref()
            .ok_or_else(|| nothing("`steps` needs `window`, an id or part of a title".to_string()))?;
        if !self.driver {
            return Err(nothing(
                "`steps` needs Cua Driver, and `[screen] driver` is \"off\"".to_string(),
            ));
        }
        let window = self.one_window(selector).map_err(nothing)?;
        run.window_listed(window.id).map_err(nothing)?;
        match self.fetch(run, ctx, true).await.map_err(nothing)? {
            Fetch::Ready => {}
            Fetch::NoPlatform => {
                return Err(nothing(
                    "Cua Driver is not available on this platform yet".to_string(),
                ));
            }
            Fetch::Failed(why) => return Err(nothing(why)),
        }
        // What can only be told with the window: that every step stays in it.
        let mut refs = Vec::new();
        for (number, step) in steps.iter_mut().enumerate() {
            let named = self
                .within(step, window.id, window.pid)
                .map_err(|why| nothing(format!("step {}: {why}", number + 1)))?;
            step.window = Some(json!(window.id));
            refs.push(named);
        }
        // So that Esc is watched for through a wait at the start.
        if let Err(why) = run.watch_ahead()
            && run.stopped()
        {
            return Err(nothing(why));
        }

        let limit = self.step_limit();
        let end = Instant::now() + limit;
        // Once a step has read the window, the driver may know the listed elements no longer.
        let mut read = false;
        let (mut lines, mut stopped, mut failed, mut ran) = (Vec::new(), None, false, 0);
        for (number, (mut step, named)) in steps.into_iter().zip(refs).enumerate() {
            let number = number + 1;
            let action = step.action.clone();
            if stopped.is_some() {
                lines.push(format!("{number}. {action}: not run"));
                continue;
            }
            let ready = if run.stopped() {
                Err(run.why_stopped())
            } else if Instant::now() >= end {
                Err(format!("the {} s for all steps are over", limit.as_secs()))
            } else if self.safety.apps.owner(window.id) != Some(window.pid) {
                Err("the window is gone".to_string())
            } else {
                match named.filter(|_| read) {
                    Some(named) => self
                        .again(&named, window.id, window.pid, run, ctx)
                        .await
                        .map(|named| {
                            step.named = Some(named);
                        }),
                    None => Ok(()),
                }
            };
            if let Err(why) = ready {
                lines.push(format!("{number}. {action}: not run: {why}"));
                stopped = Some(format!("Stopped before step {number}: {why}"));
                failed = true;
                continue;
            }
            read |= step.expect.is_some() || step.wait_for.is_some();
            let done = match action.as_str() {
                "wait" => self.wait_step(&step, window.id, window.pid, end, run, ctx).await,
                _ => self.action_step(&step, run, ctx).await,
            };
            match done {
                Ok(done) => {
                    ran += 1;
                    lines.push(format!("{number}. {action}: {}", done.said));
                    stopped = done.stop.map(|why| format!("Stopped at step {number}: {why}"));
                }
                Err(why) => {
                    lines.push(format!("{number}. {action}: failed: {why}"));
                    stopped = Some(format!("Stopped at step {number}: it failed"));
                    failed = true;
                }
            }
        }
        let title = elements::clean(&window.title);
        let mut text = format!(
            "{ran} of {} steps ran in \"{title}\" (window {}):\n{}",
            list.len(),
            window.id,
            lines.join("\n")
        );
        if let Some(why) = stopped {
            text.push_str(&format!("\n{why}. Nothing was retried."));
        }
        let listing = self.last_look(window.id, window.pid, run, ctx, store).await;
        let mut content = Vec::new();
        match listing {
            Ok(listing) => content.extend(listing),
            Err(why) => {
                // Without a new listing the refs end all the same: the window has changed.
                locked(&self.state.refs).retire(u64::from(window.id));
                text.push_str(&format!("\nThe window was not read again: {why}"));
            }
        }
        if failed {
            let listing: Vec<String> = content.iter().filter_map(text_of).collect();
            return Err(format!("{text}\n{}", listing.join("\n")));
        }
        content.insert(0, Block::text(text));
        Ok(content)
    }

    /// No step starts after this long.
    fn step_limit(&self) -> Duration {
        #[cfg(test)]
        if let Some(limit) = *locked(&self.state.step_limit) {
            return limit;
        }
        LIMIT
    }

    /// The element of a step's `ref`, after checking that the step stays in `window`.
    fn within(&self, step: &Input, window: u32, pid: u32) -> Result<Option<Named>, String> {
        if let Some(selector) = &step.window
            && self.one_window(selector)?.id != window
        {
            return Err("it names another window than the one of `steps`".to_string());
        }
        let named = match &step.reference {
            Some(reference) => {
                let named = locked(&self.state.refs).find(reference, self.cua.epoch())?;
                if named.window != u64::from(window) || named.pid != pid {
                    return Err("that element is not in the window of `steps`".to_string());
                }
                Some(named)
            }
            None => None,
        };
        let pixels = step.x.is_some() || step.y.is_some() || step.to.is_some();
        if pixels && (named.is_none() || step.action == "drag") {
            self.captured(&Input {
                window: Some(json!(window)),
                capture_id: step.capture_id,
                ..Input::default()
            })?;
        }
        Ok(named)
    }

    /// The listed element in a fresh reading, when it is certain which it is.
    async fn again(
        &self,
        named: &Named,
        window: u32,
        pid: u32,
        run: &Run,
        ctx: &ToolCtx,
    ) -> Result<Named, String> {
        let (found, state) = self.fresh(window, pid, run, ctx).await?;
        named.in_reading(&found.title, &state).ok_or_else(|| {
            "the window was read since its `ref` was listed, and which element is that one now is \
             not certain; use its new ref"
                .to_string()
        })
    }

    async fn action_step(&self, step: &Input, run: &Run, ctx: &ToolCtx) -> Result<Ran, String> {
        let sent = self.send_action(step, run, ctx).await?;
        let mut said = sent.said;
        let mut stop = match sent.effect {
            Effect::SuspectedNoop => Some("it probably did nothing"),
            Effect::Partial => Some("only part of it was done"),
            _ => None,
        };
        if let Some((verdict, _)) = sent.expected {
            said = format!("{said}. {}", verdict.expectation());
            stop = stop.or(match verdict {
                Verdict::Met => None,
                Verdict::NotMet(_) => Some("its expectation was not met"),
                Verdict::Refused | Verdict::Unchecked(_) => Some("its expectation was not checked"),
            });
        }
        Ok(Ran { said, stop })
    }

    async fn wait_step(
        &self,
        step: &Input,
        window: u32,
        pid: u32,
        end: Instant,
        run: &Run,
        ctx: &ToolCtx,
    ) -> Result<Ran, String> {
        let left = end.saturating_duration_since(Instant::now());
        let asked = Duration::from_millis(step.ms.unwrap_or(MAX_WAIT_MS));
        let begun = Instant::now();
        let Some(conditions) = &step.wait_for else {
            let until = begun + asked.min(left);
            loop {
                if run.stopped() {
                    return Err(run.why_stopped());
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(left.min(SLICE)) => {}
                    _ = ctx.cancel.cancelled() => {}
                }
            }
            return Ok(Ran {
                said: format!("waited {} ms", begun.elapsed().as_millis()),
                stop: (asked > left).then_some("the time for all steps is over"),
            });
        };
        let (verdict, _) = self
            .until(conditions, window, pid, asked.min(left), run, ctx)
            .await;
        let after = begun.elapsed().as_millis();
        let (said, stop) = match verdict {
            Verdict::Met => (format!("met after {after} ms"), None),
            Verdict::NotMet(seen) => (
                format!("not met after {after} ms: {seen}"),
                Some("what it waited for did not come"),
            ),
            Verdict::Refused => return Err(expect::REFUSED.to_string()),
            Verdict::Unchecked(why) => return Err(format!("could not check: {why}")),
        };
        Ok(Ran { said, stop })
    }

    /// One `elements` reading of the window the steps were in.
    async fn last_look(
        &self,
        window: u32,
        pid: u32,
        run: &Run,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Done {
        if run.stopped() {
            return Err(run.why_stopped());
        }
        if self.safety.apps.owner(window) != Some(pid) {
            return Err("it is gone".to_string());
        }
        run.window_listed(window)?;
        if !self.cua.installed().await.map_err(said)? {
            return Err("Cua Driver is gone".to_string());
        }
        let input = Input {
            window: Some(json!(window)),
            ..Input::default()
        };
        self.elements(&input, run, ctx, store).await
    }
}

fn text_of(block: &Block) -> Option<String> {
    match block {
        Block::Text { text, .. } => Some(text.clone()),
        _ => None,
    }
}
