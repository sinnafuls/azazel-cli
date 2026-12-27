//! Input through Cua Driver, in the background: `click`, `type`, `set`, `key`, `scroll` and
//! `drag`, by `ref` or by pixels of a window capture. The real pointer, the keyboard focus and the
//! window order stay the user's. Nothing is sent twice, and nothing moves to the foreground.

use super::cua::{Check, Effect, Failure, Next, Reply, Rung, Tool, WindowRead};
use super::driven::{blocking, locked, writes};
use super::elements::Named;
use super::expect::{self, Verdict};
use super::safety::Showing;
use super::scope::Field;
use super::*;

/// The most wheel ticks the driver takes in one call.
const MAX_TICKS: u32 = 50;

/// One call of the driver, to be made on a window that passed the checks.
struct Step {
    tool: Tool,
    args: Value,
}

/// An action the driver was asked for.
pub(super) struct Sent {
    pub(super) said: String,
    pub(super) effect: Effect,
    window: u32,
    /// What `expect` came to, and whether the window was read for it.
    pub(super) expected: Option<(Verdict, bool)>,
}

/// The window input goes to.
struct Aim {
    window: u32,
    pid: u32,
    title: String,
    element: Option<Named>,
}

// Cua Driver 0.85.0's detectors. Paths are under `platform-windows/src/` of its tag, and a test
// fails when the pin changes so that they are read again. It asks each of the class of the window
// named to it; a class it cannot read matches none, which we refuse.

/// `hybrid_chromium.rs:65` `is_chromium_window_class`, asked of the window (`input/mouse.rs:505`)
/// and of every window inside it (`has_chromium_descendant`, `:534`).
pub(super) fn chromium(class: &str) -> bool {
    class.starts_with("Chrome_WidgetWin_")
        || class.starts_with("CefBrowser")
        || class == "Chrome_RenderWidgetHostHWND"
}

/// `input/delivery.rs:243` `is_wpf_target_window`.
fn wpf(class: &str) -> bool {
    class.starts_with("HwndWrapper")
}

/// `input/delivery.rs:253` `is_tk_class_name`.
fn tk(class: &str) -> bool {
    class == "TkTopLevel" || class.starts_with("TkTopLevel.")
}

/// `input/delivery.rs:280` `is_gtk_target_window`.
fn gtk(class: &str) -> bool {
    class.starts_with("gdkWindow") || class.starts_with("gdkSurface")
}

/// Whether the driver may carry out `tool` on a window of these classes (its own, then those
/// inside it) by injecting input, which lands on whatever is on top at those points and moves
/// the real pointer. It takes no argument that forbids that. The routes: `tools/click.rs:1208`,
/// `:1237`, `:1489`, `:1534`, `tools/impl_.rs:1212` for double and right clicks, and
/// `tools/drag.rs:276`, all decided by `would_be_silently_dropped` (`input/delivery.rs:63`).
///
/// `scroll` and the keyboard tools send input only for foreground delivery or for the desktop as
/// a whole, neither of which azazel sends. The one click `press_key` makes of its own, to focus
/// an element inside a `WebView` (`tools/press_key.rs:342`), is a single left one on a window
/// with a Chromium part, which is posted.
fn may_inject(tool: Tool, args: &Value, classes: &[String]) -> bool {
    let Some((top, inside)) = classes.split_first() else {
        return true;
    };
    let embeds = inside.iter().any(|class| chromium(class));
    match tool {
        Tool::Drag => chromium(top) || embeds || wpf(top),
        // A single left click on a Chromium window is posted, by element (`tools/click.rs:1141`)
        // and by pixel (`:1458`); both return before any route that injects:
        //     if delivery.is_background() && btn == "left" && count == 1
        //         && crate::input::is_chromium_target_window(hwnd)
        //     { .. crate::input::post_click_screen(hwnd, cx, cy, count, &btn) .. }
        // which delivers with `PostMessageW` only (`input/mouse.rs:254`). The driver's comments that
        // Chromium clicks go through `SendInput` (`tools/impl_.rs:1195`) do not hold for it.
        Tool::Click if chromium(top) => !(args["button"] == "left" && args["count"] == 1),
        Tool::Click | Tool::DoubleClick | Tool::RightClick => {
            chromium(top) || !embeds && (wpf(top) || tk(top) || gtk(top))
        }
        _ => false,
    }
}

/// Why an action needs the user's own mouse or keyboard.
pub(super) fn needs_foreground(what: &str) -> String {
    format!(
        "{what} can only be done with your real mouse and keyboard; nothing was sent. \
         `foreground: true` asks the user for them"
    )
}

/// The driver's name of a key, and of the modifiers held with it.
pub(super) fn key_names(keys: &str) -> Result<(String, Vec<&'static str>), String> {
    let parsed = page::parse_keys(keys)?;
    let name = parsed.key.to_ascii_lowercase();
    let name = name.strip_prefix("arrow").unwrap_or(&name).to_string();
    // The driver finds the key of a symbol but not the Shift it needs.
    if name.chars().count() == 1 && name != " " && !name.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(format!("`key` cannot send `{name}`; use `type` for text"));
    }
    let modifiers = [(CONTROL, "ctrl"), (ALT, "alt"), (SHIFT, "shift"), (META, "win")]
        .into_iter()
        .filter(|(bit, _)| parsed.modifiers & bit != 0)
        .map(|(_, name)| name)
        .collect();
    Ok((name, modifiers))
}

pub(super) fn click_step(input: &Input) -> Result<(Tool, Value), String> {
    let button = input.button.as_deref().unwrap_or("left");
    mouse_button(input.button.as_deref())?;
    if input.modifiers.as_ref().is_some_and(|m| !m.is_empty()) {
        return Err(needs_foreground("a click with modifier keys"));
    }
    let count = click_count(input.count, input.double)?;
    Ok(match (button, count) {
        ("right", 1) => (Tool::RightClick, json!({})),
        ("right", _) => return Err("a right click is made once".to_string()),
        ("left", 2) => (Tool::DoubleClick, json!({})),
        _ => (Tool::Click, json!({ "button": button, "count": count })),
    })
}

/// The driver's `direction` and `amount` for each axis of a scroll.
pub(super) fn scroll_steps(input: &Input) -> Result<Vec<(&'static str, u32)>, String> {
    scroll_turns(input.dx, input.dy)?
        .into_iter()
        .map(|(axis, notches)| {
            let direction = match (axis, notches > 0) {
                (Axis::Vertical, true) => "down",
                (Axis::Vertical, false) => "up",
                (Axis::Horizontal, true) => "right",
                (Axis::Horizontal, false) => "left",
            };
            let ticks = notches.unsigned_abs();
            if ticks > MAX_TICKS {
                return Err(format!("`dx` and `dy` are at most {MAX_TICKS}"));
            }
            Ok((direction, ticks))
        })
        .collect()
}

/// What the model is told when the driver did not say the action failed.
fn told(action: &str, target: &str, effect: Effect) -> String {
    let done = match action {
        "click" => "clicked",
        "type" => "typed into",
        "set" => "set",
        "key" => "pressed keys in",
        "scroll" => "scrolled",
        _ => "dragged in",
    };
    let sent = format!("`{action}` sent to {target} in the background");
    let check = "check with `elements` or `capture` before doing it again";
    match effect {
        Effect::Confirmed => format!("{done} {target} (background, confirmed)"),
        Effect::SuspectedNoop => format!("{sent}, not confirmed: it probably did nothing; {check}"),
        Effect::Partial => format!(
            "{sent}, not confirmed: only part of it was done; look with `elements` or `capture` \
             and do only what is missing"
        ),
        Effect::Unconfirmed | Effect::None => {
            format!("{sent}, not confirmed: it cannot be verified; {check}")
        }
    }
}

/// The driver's recommendation as calls of this tool. Never made here.
fn next_step(next: &Next, input: &Input, window: u32) -> String {
    let action = input.action.as_str();
    let element = input.reference.is_some() || action == "set";
    let capture = format!("`capture` with `window: {window}`");
    // What has no pixels of its own is clicked into first.
    let into = format!("{capture}, `click` the field with `x`,`y`, then");
    let step = match next.rung {
        Rung::Page => "if this is a web page, open it with the `browser` tool and act there".to_string(),
        Rung::Pixels => match action {
            "click" | "scroll" => format!("{capture}, then `{action}` with `x`,`y` and no `ref`"),
            "drag" => format!("{capture}, then `drag` with `from` and `to` and no `ref`"),
            "key" => format!("{into} `key` with `window: {window}` and no `ref`"),
            _ => format!("{into} `type` with `window: {window}` and no `ref` (it adds to what is there)"),
        },
        // `ref` and `set` work in the background only.
        Rung::Foreground if !element => format!("the same `{action}` with `foreground: true`"),
        Rung::Foreground => match action {
            "click" | "scroll" => {
                format!("{capture}, then `{action}` with `x`,`y` and `foreground: true`")
            }
            "drag" => format!("{capture}, then `drag` with `from`, `to` and `foreground: true`"),
            "key" => {
                format!("{into} `key` with `window: {window}` and no `ref`, both with `foreground: true`")
            }
            _ => format!(
                "{into} `type` with `window: {window}` and no `ref`, both with `foreground: true` \
                 (it adds to what is there)"
            ),
        },
    };
    let asks = match next.rung {
        Rung::Foreground => ", which asks the user",
        _ => "",
    };
    let why = next.why.as_ref().map(|why| format!(". {why}"));
    format!("Next: {step}{asks}{}", why.unwrap_or_default())
}

/// A failure as the model is told it, with what to try where the driver or azazel knows.
fn refused(failure: Failure, input: &Input, window: u32) -> String {
    let next = match &failure {
        Failure::Unavailable(_, next) => Some(next.clone().unwrap_or(Next {
            rung: Rung::Foreground,
            why: None,
        })),
        Failure::Refused(_, next) => next.clone(),
        _ => None,
    };
    let text = elements::visible(&failure.to_string());
    let text: String = text.chars().take(700).collect();
    match next {
        Some(next) => format!("{text}. {}", next_step(&next, input, window)),
        None => text,
    }
}

impl ScreenTool {
    /// Performs `input` through the driver.
    pub(super) async fn act_in_background(&self, input: &Input, run: &Run, ctx: &ToolCtx) -> Done {
        let sent = self.send_action(input, run, ctx).await?;
        let mut said = sent.said;
        if let Some((verdict, read)) = sent.expected {
            let window = sent.window;
            said = format!("{said}. {}{}", verdict.expectation(), expect::ended(read, window));
        }
        say(said)
    }

    /// One action, with all its checks.
    pub(super) async fn send_action(&self, input: &Input, run: &Run, ctx: &ToolCtx) -> Result<Sent, String> {
        let done = self.perform_in_background(input, run, ctx).await;
        if done.is_err() {
            run.give_back();
        }
        done
    }

    async fn perform_in_background(&self, input: &Input, run: &Run, ctx: &ToolCtx) -> Result<Sent, String> {
        if run.stopped() {
            return Err(run.why_stopped());
        }
        let action = input.action.as_str();
        match action {
            "move" => return Err(needs_foreground("`move`")),
            "focus" => return Err(needs_foreground("`focus`")),
            "key" if input.hold_ms.is_some_and(|ms| ms > 0) => {
                return Err(needs_foreground("holding a key"));
            }
            "set" if input.reference.is_none() => {
                return Err("`set` needs `ref`, from `elements`".to_string());
            }
            _ => {}
        }
        let aim = self.aim(input)?;
        // The lock, Esc and `allow_apps`. The application in front does not matter: the input
        // does not go to it.
        run.allow_input(Some(aim.window), || Ok(()))?;
        let field = self.no_password(input, &aim).await?;
        self.element_takes(input, &aim, field).await?;
        let (steps, points) = self.steps(input, &aim, ctx).await?;
        let point = points.first().copied();
        let target = match (&aim.element, point) {
            (Some(element), _) => {
                format!(
                    "{} \"{}\" in \"{}\"",
                    input.reference.as_deref().unwrap_or(""),
                    element.label,
                    aim.title
                )
            }
            (None, Some((x, y))) => format!("screen {x},{y} in \"{}\"", aim.title),
            (None, None) => format!("\"{}\"", aim.title),
        };
        let showing = self.show(run, &aim, point, action);
        let mut effect = None;
        let mut next = None;
        let mut sent = 0;
        let again = if action == "key" {
            key_repeats(input.repeat, Duration::ZERO)?
        } else {
            1
        };
        for round in 0..again {
            if round > 0 && run.pause(KEY_GAP) {
                return Err(format!("{}. Earlier presses were sent", run.why_stopped()));
            }
            for step in &steps {
                // The last checks, once nothing but the call is left: a cancel, an Esc, a window
                // that changed hands, and one the driver could only reach by injecting. A
                // window inside it can still come or go before the driver reads the classes
                // itself; it has no switch against that.
                let mut check = || {
                    run.allow_background(aim.pid, &points)?;
                    self.no_injection(input, step, &aim)?;
                    self.not_lost(step, &aim)
                };
                let reply = self.send(step, input, &aim, ctx, &mut check).await;
                let reply = reply.map_err(|why| {
                    if sent == 0 {
                        return why;
                    }
                    format!(
                        "{why}. Earlier parts of this `{action}` were already sent: look before \
                         doing it again"
                    )
                })?;
                sent += 1;
                effect = Some(effect.map_or(reply.effect, |all: Effect| all.and(reply.effect)));
                if reply.effect != Effect::Confirmed {
                    next = reply.next.or(next);
                }
            }
        }
        if point.is_some() && self.visible(&aim, point) {
            run.cue(Cue::Click);
        }
        showing.done();
        // Every action is at least one call.
        let effect = effect.unwrap_or(Effect::Unconfirmed);
        let mut said = told(action, &target, effect);
        if let Some(next) = next {
            said = format!("{said}. {}", next_step(&next, input, aim.window));
        }
        let expected = match &input.expect {
            Some(conditions) => Some(
                self.until(conditions, aim.window, aim.pid, expect::SETTLE, run, ctx)
                    .await,
            ),
            None => None,
        };
        Ok(Sent {
            said,
            effect,
            window: aim.window,
            expected,
        })
    }

    async fn send(
        &self,
        step: &Step,
        input: &Input,
        aim: &Aim,
        ctx: &ToolCtx,
        check: Check<'_>,
    ) -> Result<Reply, String> {
        let sent = self
            .cua
            .call_if(step.tool, step.args.clone(), &ctx.cancel, check)
            .await;
        #[cfg(test)]
        if let Ok(reply) = &sent {
            locked(&self.state.replies).push(reply.text.clone());
        }
        sent.map_err(|failure| {
            if failure == Failure::Stale {
                locked(&self.state.refs).retire(u64::from(aim.window));
            }
            refused(failure, input, aim.window)
        })
    }

    fn no_injection(&self, input: &Input, step: &Step, aim: &Aim) -> Result<(), String> {
        if !matches!(
            step.tool,
            Tool::Click | Tool::DoubleClick | Tool::RightClick | Tool::Drag
        ) {
            return Ok(());
        }
        let classes = self.safety.apps.classes(aim.window)?;
        if !may_inject(step.tool, &step.args, &classes) {
            return Ok(());
        }
        Err(format!(
            "nothing was sent: Cua Driver could do this `{}` on this kind of window only by \
             injecting input, which lands on whatever is on top and moves your pointer. `capture` \
             the window and use `x` and `y` with `foreground: true`",
            input.action
        ))
    }

    /// Refuses what Cua Driver 0.85.0 would post to the window itself and report as sent,
    /// though nothing in it gets it.
    fn not_lost(&self, step: &Step, aim: &Aim) -> Result<(), String> {
        let apps = &self.safety.apps;
        // A window with none inside it is the only place there is.
        let alone = || apps.classes(aim.window).map(|classes| classes.len() == 1);
        match step.tool {
            // `input/keyboard.rs` `post_key`: the window with the focus, else the frame. One
            // that is not in front has as a rule none. An element's key goes to its own window
            // or is refused (`tools/press_key.rs`), and a chord is refused but for a menu's.
            Tool::PressKey if aim.element.is_none() => {
                if apps.holds_focus(aim.window) || alone()? {
                    return Ok(());
                }
                Err(
                    "nothing was sent: no control of that window has the keyboard focus, so a \
                     key without `ref` would reach none. Name the control with `ref`, or use \
                     `foreground: true` with `window`"
                        .to_string(),
                )
            }
            // `tools/scroll.rs`: without an element's own scrolling, a message to the frame.
            Tool::Scroll if aim.element.is_none() => {
                if alone()? {
                    return Ok(());
                }
                Err(
                    "nothing was sent: a scroll of the window would not reach what is inside \
                     it. Name the element that scrolls with `ref`, or use `foreground: true` \
                     with `x` and `y`"
                        .to_string(),
                )
            }
            _ => Ok(()),
        }
    }

    /// The same for the element of a `ref`: asked of UI Automation before the driver.
    async fn element_takes(&self, input: &Input, aim: &Aim, field: Option<Field>) -> Result<(), String> {
        let Some(element) = &aim.element else {
            return Ok(());
        };
        match input.action.as_str() {
            // `tools/type_text.rs`: else to whatever has the focus, which may be anything.
            "type" if !field.is_some_and(|field| field.takes_text) => Err(
                "nothing was sent: that element has no value to set and no window of its own, \
                 so the text would go to whatever has the focus. `capture` the window, then \
                 `click` into it and `type` with `foreground: true`"
                    .to_string(),
            ),
            "scroll" => {
                let safety = self.safety.clone();
                let (window, wanted) = (aim.window, element.wanted());
                let asked = |by: Option<i32>| by.is_some_and(|by| by != 0);
                let (sideways, down) = (asked(input.dx), asked(input.dy));
                blocking(move || {
                    if safety.apps.classes(window)?.len() == 1 {
                        return Ok(());
                    }
                    let (x, y) = safety.apps.field(window, &wanted)?.scrolls;
                    if (x || !sideways) && (y || !down) {
                        return Ok(());
                    }
                    Err("that element cannot be told to scroll that way".to_string())
                })
                .await
                .map_err(|why| {
                    format!(
                        "nothing was sent: {why}, and a scroll of the window would not reach it. \
                         Name the element that scrolls, or use `foreground: true` with `x` and `y`"
                    )
                })
            }
            _ => Ok(()),
        }
    }

    /// The one window `selector` names: what is sent in the background nobody sees arrive.
    pub(super) fn one_window(&self, selector: &Value) -> Result<scope::Window, String> {
        let mut found = self.safety.apps.matching(selector)?;
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(format!(
                "no window matches {selector}; list them with the `windows` action"
            )),
            many => Err(format!(
                "{many} windows match {selector}; name one by its id, from the `windows` action"
            )),
        }
    }

    /// The window a `ref`, a capture or `window` names.
    fn aim(&self, input: &Input) -> Result<Aim, String> {
        if let Some(reference) = &input.reference {
            // A step of `steps` was told its element before the first one ran.
            let named = match &input.named {
                Some(named) => named.clone(),
                None => locked(&self.state.refs).find(reference, self.cua.epoch())?,
            };
            let window = u32::try_from(named.window).map_err(|e| e.to_string())?;
            if self.safety.apps.owner(window) != Some(named.pid) {
                locked(&self.state.refs).retire(named.window);
                return Err("the window of that element is gone; run `elements` again".to_string());
            }
            if let Some(selector) = &input.window
                && self.one_window(selector)?.id != window
            {
                return Err("that element is not in the window `window` names".to_string());
            }
            return Ok(Aim {
                window,
                pid: named.pid,
                title: named.title.clone(),
                element: Some(named),
            });
        }
        let pixels = input.x.is_some() || input.y.is_some() || input.to.is_some();
        let found = if pixels {
            let capture = self.captured(input)?;
            let Target::Window(window) = capture.target else {
                return Err(needs_foreground("a pixel of a display capture"));
            };
            self.safety.apps.find(&json!(window))?
        } else {
            if matches!(input.action.as_str(), "click" | "drag") {
                return Err(format!(
                    "`{}` needs `ref`, or pixels of a window capture",
                    input.action
                ));
            }
            let Some(selector) = &input.window else {
                return Err(needs_foreground("input to whatever has the focus"));
            };
            self.one_window(selector)?
        };
        Ok(Aim {
            window: found.id,
            pid: found.pid,
            title: elements::clean(&found.title),
            element: None,
        })
    }

    /// The capture whose pixels the call names, when its target is still where it was.
    pub(super) fn captured(&self, input: &Input) -> Result<Capture, String> {
        let apps = &self.safety.apps;
        let target = match (&input.window, input.display) {
            (Some(selector), _) => Some(Target::Window(u64::from(self.one_window(selector)?.id))),
            (None, display) => display.map(Target::Display),
        };
        let pick = Pick {
            id: input.capture_id,
            target,
        };
        let capture = self.state.current(pick, |target| match target {
            Target::Window(window) => apps.place(u32::try_from(window).map_err(|e| e.to_string())?),
            display => placement(display),
        })?;
        self.same_owner(&capture)?;
        Ok(capture)
    }

    /// Text never goes into a field that is, or may be, a password field.
    /// What UI Automation said of the element, where it was asked.
    async fn no_password(&self, input: &Input, aim: &Aim) -> Result<Option<Field>, String> {
        const ASK_THEM: &str = "ask the user to type it (for a web login, `browser` has \
                                `fill_login`)";
        let safety = self.safety.clone();
        let window = aim.window;
        let Some(element) = &aim.element else {
            if !matches!(input.action.as_str(), "type" | "key") {
                return Ok(None);
            }
            let shows = blocking(move || safety.apps.shows_password(window)).await;
            return match shows {
                Ok(false) => Ok(None),
                Ok(true) => Err(format!(
                    "nothing was sent: the window shows a password field and the focus may be in \
                     it; name a field with `ref`, or {ASK_THEM}"
                )),
                Err(why) => Err(format!(
                    "nothing was sent: whether the window shows a password field is not known \
                     ({why}); name a field with `ref`, or {ASK_THEM}"
                )),
            };
        };
        if !writes(input)? {
            return Ok(None);
        }
        // Asked again right before writing: a field can have changed since it was listed.
        let field = match element.password {
            Some(true) => Ok(None),
            _ => {
                let wanted = element.wanted();
                blocking(move || safety.apps.field(window, &wanted))
                    .await
                    .map(Some)
            }
        };
        match field {
            Ok(Some(field)) if !field.password => Ok(Some(field)),
            Ok(_) => Err(format!(
                "nothing was sent: that is a password field, or holds one; {ASK_THEM}"
            )),
            Err(why) => Err(format!(
                "nothing was sent: whether that is a password field is not known ({why}); \
                 {ASK_THEM}"
            )),
        }
    }

    /// The driver's calls for `input`, and the point of the screen they act at, if any.
    async fn steps(
        &self,
        input: &Input,
        aim: &Aim,
        ctx: &ToolCtx,
    ) -> Result<(Vec<Step>, Vec<Point>), String> {
        let token = aim.element.as_ref().map(|element| element.token.as_str());
        let centre = aim.element.as_ref().and_then(Named::centre);
        let step = |tool: Tool, extra: Value| {
            let mut args = json!({ "pid": aim.pid, "window_id": aim.window });
            if let (Some(token), false) = (token, tool == Tool::Drag) {
                args["element_token"] = token.into();
            }
            if tool != Tool::SetValue {
                args["delivery_mode"] = "background".into();
            }
            if let (Some(args), Value::Object(extra)) = (args.as_object_mut(), extra) {
                args.extend(extra);
            }
            Step { tool, args }
        };
        let points = |at: Option<Point>| at.into_iter().collect::<Vec<_>>();
        Ok(match input.action.as_str() {
            "click" => {
                let (tool, mut extra) = click_step(input)?;
                if token.is_some() {
                    (vec![step(tool, extra)], points(centre))
                } else {
                    let (Some(x), Some(y)) = (input.x, input.y) else {
                        return Err("`click` needs `x` and `y`, or `ref`".to_string());
                    };
                    let ([(at, pixel)], _) = self.pixels(input, aim, [[x, y]], ctx).await?;
                    extra["x"] = pixel.0.into();
                    extra["y"] = pixel.1.into();
                    (vec![step(tool, extra)], vec![at])
                }
            }
            "type" => {
                let text = input.text.as_deref().ok_or("`type` needs `text`")?;
                // `literal`: the driver otherwise drops what looks like a closing tag at the end.
                let extra = json!({ "text": text, "literal": true });
                (vec![step(Tool::TypeText, extra)], points(centre))
            }
            "set" => {
                let text = input.text.as_deref().ok_or("`set` needs `text`")?;
                (
                    vec![step(Tool::SetValue, json!({ "value": text }))],
                    points(centre),
                )
            }
            "key" => {
                let keys = input.keys.as_deref().ok_or("`key` needs `keys`")?;
                key_repeats(input.repeat, Duration::ZERO)?;
                let (key, modifiers) = key_names(keys)?;
                let sent = if modifiers.is_empty() {
                    step(Tool::PressKey, json!({ "key": key }))
                } else if token.is_some() {
                    step(Tool::PressKey, json!({ "key": key, "modifiers": modifiers }))
                } else {
                    let mut all: Vec<String> = modifiers.iter().map(|m| m.to_string()).collect();
                    all.push(key);
                    step(Tool::Hotkey, json!({ "keys": all }))
                };
                (vec![sent], points(centre))
            }
            "scroll" => {
                let mut at = centre;
                let mut pixel = None;
                if token.is_none() && (input.x.is_some() || input.y.is_some()) {
                    let (Some(x), Some(y)) = (input.x, input.y) else {
                        return Err("`scroll` needs both `x` and `y`, or neither".to_string());
                    };
                    let ([(screen, window)], _) = self.pixels(input, aim, [[x, y]], ctx).await?;
                    at = Some(screen);
                    pixel = Some(window);
                }
                let steps = scroll_steps(input)?
                    .into_iter()
                    .map(|(direction, amount)| {
                        let mut extra = json!({ "direction": direction, "amount": amount });
                        if let Some((x, y)) = pixel {
                            extra["x"] = x.into();
                            extra["y"] = y.into();
                        }
                        step(Tool::Scroll, extra)
                    })
                    .collect();
                (steps, points(at))
            }
            _ => {
                let to = input.to.ok_or("`drag` needs `to`, `[x, y]`")?;
                let (start, stop, from, end) = if token.is_some() {
                    let start = centre.ok_or("that element has no place to drag from")?;
                    // One reading maps both ends.
                    let ([(stop, to)], covers) = self.pixels(input, aim, [to], ctx).await?;
                    (start, stop, within(start, covers)?, to)
                } else {
                    let from = input.from.ok_or("`drag` needs `from` and `to`")?;
                    let ([(start, from), (stop, to)], _) = self.pixels(input, aim, [from, to], ctx).await?;
                    (start, stop, from, to)
                };
                let mut extra = json!({
                    "from_x": from.0, "from_y": from.1, "to_x": end.0, "to_y": end.1,
                });
                if let Some(ms) = input.duration_ms {
                    extra["duration_ms"] = (ms.min(MAX_DRAG.as_millis() as u64)).into();
                }
                (vec![step(Tool::Drag, extra)], vec![start, stop])
            }
        })
    }

    /// Where on screen the driver's picture of the window is now. A picture at the window's own
    /// size also makes its pixel coordinates those of the window; element tokens stay valid.
    async fn covers(&self, input: &Input, aim: &Aim, ctx: &ToolCtx) -> Result<Placement, String> {
        let read = WindowRead {
            pid: aim.pid,
            window: u64::from(aim.window),
            elements: false,
            picture: Some(0),
        };
        let _hidden = self.safety.conceal();
        let state = self.cua.window_state(&read, &ctx.cancel).await;
        let state = state.map_err(|failure| match failure {
            // Only a read so far: nothing was sent.
            Failure::Stopped => "cancelled; nothing was sent".to_string(),
            other => refused(other, input, aim.window),
        })?;
        let (x, y, width, height) = state
            .bounds
            .ok_or("Cua Driver does not say where its picture of the window is")?;
        Ok(Placement {
            origin: (x, y),
            extent: (width, height),
        })
    }

    /// Pixels of the capture as points of the screen and as pixels of the driver's picture.
    async fn pixels<const N: usize>(
        &self,
        input: &Input,
        aim: &Aim,
        of: [[f64; 2]; N],
        ctx: &ToolCtx,
    ) -> Result<([(Point, Point); N], Placement), String> {
        let capture = self.captured(input)?;
        if capture.target != Target::Window(u64::from(aim.window)) {
            return Err("that capture is not of the window of the element".to_string());
        }
        let covers = self.covers(input, aim, ctx).await?;
        let mut out = [((0, 0), (0, 0)); N];
        for (slot, [x, y]) in out.iter_mut().zip(of) {
            let screen = capture.mapping.to_screen(x, y)?;
            *slot = (screen, within(screen, covers)?);
        }
        Ok((out, covers))
    }

    fn visible(&self, aim: &Aim, point: Option<Point>) -> bool {
        point.is_some_and(|at| self.safety.apps.visible_at(aim.window, at))
    }

    /// Our cursor, where the window can be seen at the point; a note of what is done, never of
    /// the text.
    fn show<'a>(&self, run: &'a Run, aim: &Aim, point: Option<Point>, action: &str) -> Showing<'a> {
        let doing = match action {
            "click" => "Clicking",
            "type" | "set" => "Typing",
            "key" => "Pressing keys",
            "scroll" => "Scrolling",
            _ => "Dragging",
        };
        let showing = run.showing_background(point);
        match point {
            Some(at) if self.visible(aim, point) => run.cursor(at),
            _ => run.cue(Cue::NoCursor),
        }
        let what = aim
            .element
            .as_ref()
            .map(|e| e.label.as_str())
            .filter(|l| !l.is_empty());
        let what = what.map(|label| format!(" \"{label}\"")).unwrap_or_default();
        run.cue(Cue::Keys(format!("{doing}{what} in \"{}\"", aim.title)));
        showing
    }
}

/// `screen`, a point of the screen, as a pixel of the picture that covers `covers`.
fn within(screen: Point, covers: Placement) -> Result<Point, String> {
    let along = |at: i32, origin: i32, extent: u32| {
        let at = i64::from(at) - i64::from(origin);
        (0..i64::from(extent)).contains(&at).then_some(at as i32)
    };
    match (
        along(screen.0, covers.origin.0, covers.extent.0),
        along(screen.1, covers.origin.1, covers.extent.1),
    ) {
        (Some(x), Some(y)) => Ok((x, y)),
        _ => Err("that point is outside the window as it is now; capture it again".to_string()),
    }
}

#[cfg(test)]
mod tests;
