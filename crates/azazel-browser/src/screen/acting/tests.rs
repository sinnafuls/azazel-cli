//! Input through the stand-in driver, on a desktop that is made up. Nothing here reaches the real
//! one: a unit test has no hands and no keyboard hook, and the calls made are refused or go to
//! the stand-in.

use azazel_agent::{AgentInfo, Services, Tool as _, UpdateSink};
use azazel_core::config::ScreenForeground;
use azazel_core::ui::{ApprovalDecision, ApprovalRequest, Question, UiBridge, UiError};
use azazel_core::{Level, Ui};

use super::super::cua::tests::{Bench, bench};
use super::super::cua::{Cua, WindowState};
use super::*;

/// What the made-up desktop says. Window 1 is of the game, process 10.
struct Desk {
    app: &'static str,
    owner: Option<u32>,
    front: (u32, u32),
    /// Whether `bring` works.
    brings: bool,
    password: Result<bool, String>,
    shows_password: Result<bool, String>,
    /// What happens to the window while UI Automation is asked about a field.
    meanwhile: fn(&mut Desk),
    /// The window's class, then those inside it.
    classes: &'static [&'static str],
    /// The application of the window inside it, under any point.
    inner: Option<&'static str>,
    /// Whether two windows answer to a title.
    twins: bool,
    /// Whether the window is somewhere else each time it is looked at.
    drifts: bool,
    moved: i32,
    /// Whether a control of the window has its keyboard focus.
    focused: bool,
    /// What UI Automation says of an element, besides the password.
    takes_text: bool,
    scrolls: (bool, bool),
}

impl Default for Desk {
    fn default() -> Self {
        Desk {
            app: "game.exe",
            owner: Some(10),
            front: (9, 90),
            brings: true,
            password: Ok(false),
            shows_password: Ok(false),
            meanwhile: |_| {},
            classes: &["Notepad"],
            inner: None,
            twins: false,
            drifts: false,
            moved: 0,
            focused: false,
            takes_text: true,
            scrolls: (true, true),
        }
    }
}

type Shared = Arc<Mutex<Desk>>;

struct Faked(Shared);

impl scope::Apps for Faked {
    fn foreground(&self) -> Result<scope::Names, String> {
        Ok(vec!["editor.exe".to_string()])
    }
    fn window(&self, _: u32) -> Result<scope::Names, String> {
        Ok(vec![locked(&self.0).app.to_string()])
    }
    fn owner(&self, id: u32) -> Option<u32> {
        owner(&locked(&self.0), id)
    }
    fn at(&self, _: Option<(i32, i32)>) -> Option<Result<[scope::Names; 2], String>> {
        None
    }
    fn find(&self, selector: &Value) -> Result<scope::Window, String> {
        let id = selector
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .unwrap_or(1);
        Ok(scope::Window {
            id,
            pid: owner(&locked(&self.0), id).unwrap_or_default(),
            title: "Game".to_string(),
        })
    }
    fn matching(&self, selector: &Value) -> Result<Vec<scope::Window>, String> {
        let count = if locked(&self.0).twins { 2 } else { 1 };
        (0..count).map(|_| self.find(selector)).collect()
    }
    fn classes(&self, _: u32) -> Result<Vec<String>, String> {
        Ok(locked(&self.0).classes.iter().map(|c| c.to_string()).collect())
    }
    fn inner(&self, _: u32, _: (i32, i32)) -> Result<Option<scope::Names>, String> {
        Ok(locked(&self.0).inner.map(|app| vec![app.to_string()]))
    }
    fn place(&self, _: u32) -> Result<Placement, String> {
        let mut desk = locked(&self.0);
        desk.moved += i32::from(desk.drifts);
        let mut at = PLACE;
        at.origin.0 += desk.moved;
        Ok(at)
    }
    fn field(&self, _: u32, _: &scope::Wanted) -> Result<scope::Field, String> {
        let mut desk = locked(&self.0);
        (desk.meanwhile)(&mut desk);
        let password = desk.password.clone()?;
        Ok(scope::Field {
            password,
            takes_text: desk.takes_text,
            scrolls: desk.scrolls,
        })
    }
    fn holds_focus(&self, _: u32) -> bool {
        locked(&self.0).focused
    }
    fn shows_password(&self, _: u32) -> Result<bool, String> {
        locked(&self.0).shows_password.clone()
    }
    fn front(&self) -> Option<(u32, u32)> {
        Some(locked(&self.0).front)
    }
    fn bring(&self, id: u32, _: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        let mut desk = locked(&self.0);
        if desk.brings {
            desk.front = (id, owner(&desk, id).unwrap_or_default());
        }
        Ok(())
    }
}

/// Window 9 is the editor's and 7 the terminal's; every other is `desk.owner`'s.
fn owner(desk: &Desk, id: u32) -> Option<u32> {
    match id {
        9 => Some(90),
        7 => Some(70),
        _ => desk.owner,
    }
}

/// The user answers "this action" in the terminal, which is then in front.
struct InTerminal(Shared, Arc<Mutex<String>>);

#[async_trait::async_trait]
impl UiBridge for InTerminal {
    async fn ask(&self, _: &Question) -> Result<Vec<String>, UiError> {
        Err(UiError::NoUser)
    }
    async fn confirm(&self, _: &str) -> Result<bool, UiError> {
        Err(UiError::NoUser)
    }
    async fn select(&self, question: &str, _: &[String]) -> Result<usize, UiError> {
        *locked(&self.1) = question.to_string();
        locked(&self.0).front = (7, 70);
        Ok(0)
    }
    async fn input(&self, _: &str) -> Result<String, UiError> {
        Err(UiError::NoUser)
    }
    fn notify(&self, _: Level, _: &str) {}
    async fn approval(&self, _: ApprovalRequest) -> Option<ApprovalDecision> {
        None
    }
}

const PLACE: Placement = Placement {
    origin: (100, 200),
    extent: (400, 300),
};

struct Rig {
    home: tempfile::TempDir,
    bench: Bench,
    desk: Shared,
    tool: ScreenTool,
    ctx: ToolCtx,
}

/// The stand-in with `calls`, a window of two buttons-worth of fields: `e1`, known to be no
/// password field, and `e2`, of which the driver does not say.
async fn rig(calls: Value) -> Rig {
    rig_after(calls, Value::Null).await
}

/// [`rig`], with a window that reads as `after` once an action was sent.
async fn rig_after(calls: Value, after: Value) -> Rig {
    rig_with(calls, Value::Null, after).await
}

/// [`rig_after`], with a window whose elements are `first` instead, when they are given.
async fn rig_with(calls: Value, first: Value, after: Value) -> Rig {
    let row = |index: u64, role: &str, password: Value| {
        json!({
            "element_index": index, "role": role, "label": format!("field {index}"),
            "element_token": format!("s0000000a:{index}"), "is_password": password,
            "value": format!("value {index}"),
            "frame": { "x": 110, "y": 220, "w": 40, "h": 20 },
        })
    };
    let state = json!({
        "elements": [row(0, "Edit", json!(false)), row(1, "Document", Value::Null)],
        "window_bounds": { "x": 100, "y": 200, "width": 400, "height": 300 },
    });
    let state = match first {
        Value::Null => state,
        first => first,
    };
    let bench = bench(json!({ "calls": calls, "state": state.clone(), "after": after }));
    let home = tempfile::tempdir().unwrap();
    let desk = Shared::default();
    let mut safety = Safety::new(home.path(), vec!["game".to_string()]);
    safety.apps = Box::new(Faked(desk.clone()));
    // Starting the driver ends the refs given before it.
    let started = bench
        .cua
        .call(Tool::ListWindows, json!({}), &Default::default())
        .await;
    started.unwrap();
    let tool = ScreenTool {
        state: Arc::default(),
        safety: Arc::new(safety),
        cua: bench.cua.clone(),
        driver: true,
        foreground: foreground::Gate::new(ScreenForeground::Ask),
    };
    let read = WindowState::read(super::super::cua::Reply {
        data: state,
        text: String::new(),
        image: None,
        effect: Effect::None,
        next: None,
        epoch: 0,
    });
    locked(&tool.state.refs).list(1, 10, "Game", tool.cua.epoch(), &read, None);
    // A capture of the window at half its size.
    let shown = (200, 150);
    let mapping = Mapping {
        origin: PLACE.origin,
        extent: PLACE.extent,
        shown,
    };
    let id = tool
        .state
        .captures()
        .add_driven(Target::Window(1), PLACE, mapping);
    tool.state.captures().owned_by(id, Some(10));
    Rig {
        home,
        bench,
        desk,
        tool,
        ctx: ctx(Services::default()),
    }
}

fn ctx(services: Services) -> ToolCtx {
    let agent = AgentInfo {
        id: "lead".into(),
        def: "lead".into(),
        parent: None,
        depth: 0,
        session_id: "s".into(),
    };
    ToolCtx {
        agent_id: agent.id.clone(),
        session_id: agent.session_id.clone(),
        agent,
        call_id: "c1".into(),
        cwd: std::path::PathBuf::new(),
        cancel: tokio_util::sync::CancellationToken::new(),
        update: UpdateSink::default(),
        services: Arc::new(services),
    }
}

impl Rig {
    /// Whether the call failed, and what it said.
    async fn call(&self, input: Value) -> (bool, String) {
        let output = self.tool.call(input, &self.ctx).await;
        (output.is_error, format!("{:?}", output.content))
    }

    async fn sent(&self, input: Value) -> String {
        let (failed, text) = self.call(input).await;
        assert!(!failed, "{text}");
        text
    }

    async fn refused(&self, input: Value) -> String {
        let (failed, text) = self.call(input).await;
        assert!(failed, "{text}");
        text
    }

    /// The actions the driver was asked for: tool and arguments, without its session.
    fn actions(&self) -> Vec<(String, Value)> {
        self.bench
            .got("tools/call")
            .into_iter()
            .map(|message| {
                let mut params = message["params"].clone();
                let name = params["name"].as_str().unwrap_or_default().to_string();
                if let Some(args) = params["arguments"].as_object_mut() {
                    args.remove("session");
                }
                (name, params["arguments"].take())
            })
            .filter(|(name, _)| !["list_windows", "get_window_state", "end_session"].contains(&name.as_str()))
            .collect()
    }

    async fn done(self) {
        self.bench.cua.shutdown().await;
    }
}

#[tokio::test]
async fn each_action_goes_to_the_driver_in_the_background_as_typed_fields() {
    let rig = rig(json!({})).await;
    let by_ref = "s0000000a:0";
    let background = |mut args: Value| {
        args["pid"] = 10.into();
        args["window_id"] = 1.into();
        args["delivery_mode"] = "background".into();
        args
    };
    let text = rig.sent(json!({ "action": "click", "ref": "e1" })).await;
    assert!(
        text.contains("clicked e1") && text.contains("confirmed"),
        "{text}"
    );
    // Pixel 10,20 of the half-size capture is screen 120,240: 20,40 of the window.
    rig.sent(json!({ "action": "click", "x": 10, "y": 20 })).await;
    rig.sent(json!({ "action": "click", "ref": "e1", "button": "right" }))
        .await;
    rig.sent(json!({ "action": "click", "ref": "e1", "double": true }))
        .await;
    rig.sent(json!({ "action": "type", "ref": "e1", "text": "a</b>" }))
        .await;
    rig.sent(json!({ "action": "set", "ref": "e1", "text": "v" }))
        .await;
    rig.sent(json!({ "action": "key", "window": 1, "keys": "Enter" }))
        .await;
    rig.sent(json!({ "action": "key", "window": 1, "keys": "Control+Shift+a" }))
        .await;
    rig.sent(json!({ "action": "scroll", "ref": "e1", "dy": 3 }))
        .await;
    rig.sent(json!({ "action": "drag", "from": [0, 0], "to": [10, 20] }))
        .await;

    let token = |args: Value| {
        let mut args = background(args);
        args["element_token"] = by_ref.into();
        args
    };
    let expected = [
        ("click", token(json!({ "button": "left", "count": 1 }))),
        (
            "click",
            background(json!({ "button": "left", "count": 1, "x": 20, "y": 40 })),
        ),
        ("right_click", token(json!({}))),
        ("double_click", token(json!({}))),
        ("type_text", token(json!({ "text": "a</b>", "literal": true }))),
        (
            "set_value",
            json!({ "pid": 10, "window_id": 1, "element_token": by_ref, "value": "v" }),
        ),
        ("press_key", background(json!({ "key": "enter" }))),
        ("hotkey", background(json!({ "keys": ["ctrl", "shift", "a"] }))),
        ("scroll", token(json!({ "direction": "down", "amount": 3 }))),
        (
            "drag",
            background(json!({ "from_x": 0, "from_y": 0, "to_x": 20, "to_y": 40 })),
        ),
    ];
    let actions = rig.actions();
    assert_eq!(actions.len(), expected.len(), "{actions:?}");
    for ((name, args), (want, with)) in actions.iter().zip(&expected) {
        assert_eq!((name.as_str(), args), (*want, with));
    }
    rig.done().await;
}

#[tokio::test]
async fn an_unconfirmed_or_refused_action_is_told_and_never_sent_again() {
    let rig = rig(json!({
        "click": "unsure",
        "type_text": "refuse:background_unavailable",
    }))
    .await;
    let text = rig.sent(json!({ "action": "click", "ref": "e1" })).await;
    assert!(
        text.contains("not confirmed") && text.contains("before doing it again"),
        "{text}"
    );
    let typed = json!({ "action": "type", "ref": "e1", "text": "a" });
    let text = rig.refused(typed).await;
    assert!(
        text.contains("nothing was sent") && text.contains("foreground: true"),
        "{text}"
    );
    let names: Vec<String> = rig.actions().into_iter().map(|a| a.0).collect();
    assert_eq!(names, ["click", "type_text"], "each once, none in the foreground");
    rig.done().await;
}

#[tokio::test]
async fn the_recommended_next_step_is_passed_on() {
    let rig = rig(json!({
        "click": "effect:suspected_noop:px",
        "type_text": "effect:unverifiable:foreground",
        "scroll": "effect:partial:page",
        "set_value": "effect:refused:foreground",
    }))
    .await;
    let text = rig.sent(json!({ "action": "click", "ref": "e1" })).await;
    assert!(text.contains("probably did nothing"), "{text}");
    assert!(
        text.contains("`capture` with `window: 1`, then `click` with `x`,`y`"),
        "{text}"
    );
    // The driver's reason is marked as its own and stays on its line.
    assert!(text.contains("Cua Driver says: \\\"not 'here' - e9"), "{text}");
    // `ref` works in the background only, so the way to the foreground is by pixels.
    let typed = json!({ "action": "type", "ref": "e1", "text": "a" });
    let text = rig.sent(typed).await;
    assert!(text.contains("cannot be verified"), "{text}");
    assert!(
        text.contains("`type` with `window: 1` and no `ref`, both with `foreground: true`"),
        "{text}"
    );
    let text = rig
        .sent(json!({ "action": "scroll", "ref": "e1", "dy": 1 }))
        .await;
    assert!(text.contains("only part of it was done"), "{text}");
    assert!(text.contains("`browser` tool"), "{text}");
    let set = json!({ "action": "set", "ref": "e1", "text": "v" });
    let text = rig.refused(set).await;
    assert!(
        text.contains("nothing was sent") && text.contains("Next: "),
        "{text}"
    );
    assert!(!text.contains("sent to"), "{text}");
    let actions = rig.actions();
    let names: Vec<&str> = actions.iter().map(|a| a.0.as_str()).collect();
    assert_eq!(names, ["click", "type_text", "scroll", "set_value"]);
    assert!(
        actions.iter().all(|a| a.1["delivery_mode"] != "foreground"),
        "{actions:?}"
    );
    rig.done().await;
}

/// The window after an action: the first field holds `typed`, the second is a password field.
fn typed_state() -> Value {
    let row = |index: u64, label: &str, value: &str, password: bool| {
        json!({
            "element_index": index, "role": "Edit", "label": label, "value": value,
            "element_token": format!("s0000000b:{index}"), "is_password": password,
            "frame": { "x": 110, "y": 220, "w": 40, "h": 20 },
        })
    };
    json!({
        "elements": [row(0, "Name", "typed", false), row(1, "Secret", "hunter2", true)],
        "observations": [{ "role": "Text", "label": "Saved" }],
        "window_bounds": { "x": 100, "y": 200, "width": 400, "height": 300 },
    })
}

#[tokio::test]
async fn an_expectation_that_fails_says_what_was_seen() {
    let rig = rig_after(json!({}), typed_state()).await;
    let click = |expect: Value| json!({ "action": "click", "window": 1, "x": 10, "y": 20, "expect": expect });
    let met = json!([
        { "role": "textbox", "text": "name", "value": "typed" },
        { "text": "saved" },
        { "text": "Loading", "gone": true },
        { "title": "gam" },
    ]);
    let text = rig.sent(click(met)).await;
    assert!(text.contains("Expectation met"), "{text}");
    let unmet = json!([
        { "role": "textbox", "text": "Name", "value": "other" },
        { "text": "Saved", "gone": true },
    ]);
    let text = rig.sent(click(unmet)).await;
    assert!(text.contains("sent to") || text.contains("clicked"), "{text}");
    assert!(text.contains("Expectation not met"), "{text}");
    assert!(text.contains(r#"with value \"typed\""#), "{text}");
    assert!(text.contains("still there"), "{text}");
    // Once for each call: a failed expectation repeats nothing.
    let actions = rig.actions();
    assert_eq!(actions.len(), 2, "{actions:?}");
    assert!(
        actions.iter().all(|a| a.1["delivery_mode"] == "background"),
        "{actions:?}"
    );
    // A window that is gone is not one that shows what was expected.
    locked(&rig.desk).owner = Some(11);
    let text = rig.refused(click(json!({ "title": "Game" }))).await;
    assert!(!text.contains("Expectation met"), "{text}");
    rig.done().await;

    let rig = rig_after(json!({ "get_window_state": "refuse:no" }), typed_state()).await;
    let set = json!({ "action": "set", "ref": "e1", "text": "v", "expect": { "text": "Saved" } });
    let text = rig.sent(set).await;
    assert!(
        text.contains("set e1") && text.contains("Could not check"),
        "{text}"
    );
    assert!(!text.contains("not met"), "{text}");
    rig.done().await;
}

#[tokio::test]
async fn wait_for_ends_at_its_limit() {
    let rig = rig_after(json!({}), typed_state()).await;
    let wait = |ms: u64| json!({ "action": "wait", "window": 1, "ms": ms, "wait_for": { "text": "Saved" } });
    let reads = || {
        let calls = rig.bench.got("tools/call");
        calls
            .iter()
            .filter(|c| c["params"]["name"] == "get_window_state")
            .count()
    };
    let begun = Instant::now();
    let text = rig.sent(wait(300)).await;
    assert!(text.contains("not met after"), "{text}");
    assert!(begun.elapsed() >= Duration::from_millis(300));
    assert!(reads() > 1, "it looks again until the limit");
    // By pixels: the readings ended the refs.
    rig.sent(json!({ "action": "click", "x": 10, "y": 20 })).await;
    let text = rig.sent(wait(10_000)).await;
    assert!(text.contains("met after") && !text.contains("not met"), "{text}");
    let before = reads();
    rig.ctx.cancel.cancel();
    let text = rig.refused(wait(10_000)).await;
    assert!(
        text.contains("could not check") || text.contains("abort"),
        "{text}"
    );
    assert_eq!(reads(), before, "nothing is read after a cancel");
    rig.done().await;

    // What was not read may hold it: not "not met", and looked for until the limit all the same.
    let mut large = typed_state();
    large["truncated"] = true.into();
    let rig = rig_after(json!({}), large).await;
    rig.sent(json!({ "action": "click", "ref": "e1" })).await;
    let begun = Instant::now();
    let missing = json!({ "action": "wait", "window": 1, "ms": 300, "wait_for": { "text": "Done" } });
    let text = rig.refused(missing).await;
    assert!(
        text.contains("could not check") && !text.contains("not met"),
        "{text}"
    );
    assert!(begun.elapsed() >= Duration::from_millis(300));
    rig.done().await;
}

#[tokio::test]
async fn a_condition_on_a_password_field_is_refused() {
    let rig = rig_after(json!({}), typed_state()).await;
    rig.sent(json!({ "action": "click", "ref": "e1" })).await;
    let wait = |condition: Value| json!({ "action": "wait", "window": 1, "ms": 0, "wait_for": condition });
    let mut answers = Vec::new();
    for guess in ["hunter2", "wrong"] {
        let condition = json!({ "text": "Secret", "value": guess });
        answers.push(rig.refused(wait(condition)).await);
        let part = json!({ "role": "textbox", "value_contains": guess });
        answers.push(rig.refused(wait(part)).await);
    }
    assert!(answers[0].contains("password field"), "{}", answers[0]);
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
    // Its value names nothing either, and a listing of it shows none.
    let text = rig.sent(wait(json!({ "text": "hunter2" }))).await;
    assert!(text.contains("not met") && !text.contains("with value"), "{text}");
    rig.done().await;
}

fn steps(list: Value) -> Value {
    json!({ "action": "steps", "window": 1, "steps": list })
}

fn names(rig: &Rig) -> Vec<String> {
    rig.actions().into_iter().map(|action| action.0).collect()
}

#[tokio::test]
async fn steps_stop_at_the_first_failure() {
    let rig = rig(json!({ "scroll": "effect:suspected_noop:px" })).await;
    let click = json!({ "action": "click", "ref": "e1" });
    let scroll = json!({ "action": "scroll", "ref": "e1", "dy": 1 });
    // A bad third step: the first two are not sent either.
    for bad in [
        json!({ "action": "focus" }),
        json!({ "action": "steps", "steps": [] }),
        json!({ "action": "click", "ref": "e1", "foreground": true }),
        json!({ "action": "click", "ref": "e9" }),
        json!({ "action": "type", "ref": "e1" }),
        json!({ "action": "click", "ref": "e1", "query": "a" }),
        json!({ "action": "wait" }),
        json!(["click"]),
    ] {
        let text = rig.refused(steps(json!([click, click, bad]))).await;
        assert!(text.contains("nothing was sent: step 3"), "{text}");
    }
    assert_eq!(rig.actions(), []);

    let text = rig.sent(steps(json!([click, scroll, click]))).await;
    assert!(text.contains("2 of 3 steps ran"), "{text}");
    assert!(
        text.contains("Stopped at step 2: it probably did nothing"),
        "{text}"
    );
    assert!(text.contains("3. click: not run"), "{text}");
    assert!(
        text.contains("elements of"),
        "it ends with a fresh listing: {text}"
    );
    assert_eq!(names(&rig), ["click", "scroll"]);
    rig.done().await;

    // An expectation that fails stops the steps; after one that is met, a `ref` is found again.
    let rig = rig_after(json!({}), typed_state()).await;
    let expect = |text: &str| json!({ "action": "click", "x": 10, "y": 20, "expect": { "text": text } });
    let text = rig.sent(steps(json!([expect("Nothing"), click]))).await;
    assert!(text.contains("its expectation was not met"), "{text}");
    assert_eq!(names(&rig), ["click"]);
    // The window now reads as another one: e1 is not certain to be any element of it.
    let rig2 = rig_after(json!({}), typed_state()).await;
    let text = rig2.refused(steps(json!([expect("Saved"), click]))).await;
    assert!(
        text.contains("2. click: not run") && text.contains("not certain"),
        "{text}"
    );
    assert_eq!(names(&rig2), ["click"]);
    rig2.done().await;
    rig.done().await;

    // The same window read again: the element is found and clicked by its new token.
    let rig = rig_after(json!({}), Value::Null).await;
    let wait = json!({ "action": "wait", "ms": 0, "wait_for": { "role": "textbox", "text": "field 0" } });
    let text = rig.sent(steps(json!([wait, click]))).await;
    assert!(text.contains("2 of 2 steps ran"), "{text}");
    assert_eq!(names(&rig), ["click"]);
    rig.done().await;
}

#[tokio::test]
async fn a_step_cannot_leave_its_window() {
    let rig = rig(json!({})).await;
    let click = json!({ "action": "click", "ref": "e1" });
    let elsewhere = json!({ "action": "type", "window": 2, "text": "a" });
    let text = rig.refused(steps(json!([click, elsewhere]))).await;
    assert!(text.contains("step 2: it names another window"), "{text}");
    let other = json!({ "action": "steps", "window": 2, "steps": [click] });
    let text = rig.refused(other).await;
    assert!(
        text.contains("allow_apps") || text.contains("not in the window"),
        "{text}"
    );
    assert_eq!(rig.actions(), []);
    // A window that changes hands during a step takes nothing, and no later step runs.
    locked(&rig.desk).meanwhile = |desk| desk.owner = Some(11);
    let set = json!({ "action": "set", "ref": "e1", "text": "a" });
    let text = rig.refused(steps(json!([set, click]))).await;
    assert!(text.contains("2. click: not run"), "{text}");
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

#[tokio::test]
async fn a_password_field_is_refused_inside_a_batch() {
    let rig = rig(json!({})).await;
    locked(&rig.desk).password = Ok(true);
    let click = json!({ "action": "click", "ref": "e1" });
    let typed = json!({ "action": "type", "ref": "e2", "text": "a" });
    let text = rig.refused(steps(json!([click, typed, click]))).await;
    assert!(text.contains("that is a password field"), "{text}");
    assert!(text.contains("3. click: not run"), "{text}");
    assert_eq!(names(&rig), ["click"]);
    rig.done().await;
}

/// A button and a textbox with neither a name nor an id, as one page after another has them.
fn page(button: &str) -> Value {
    let row = |index: u64, role: &str, label: &str| {
        json!({
            "element_index": index, "role": role, "label": label, "is_password": false,
            "element_token": format!("s0000000a:{index}"),
            "frame": { "x": 110, "y": 220, "w": 40, "h": 20 },
        })
    };
    json!({
        "elements": [row(0, "Button", button), row(1, "Edit", "")],
        "window_bounds": { "x": 100, "y": 200, "width": 400, "height": 300 },
    })
}

#[tokio::test]
async fn a_nameless_element_is_not_found_again_after_a_reading() {
    let mut after = page("Next");
    after["observations"] = json!([{ "role": "Text", "label": "Step 2" }]);
    let rig = rig_with(json!({}), page("Next"), after).await;
    let next = json!({ "action": "click", "ref": "e1", "expect": { "text": "Step 2" } });
    let typed = json!({ "action": "type", "ref": "e2", "text": "a" });
    let text = rig.refused(steps(json!([next, typed]))).await;
    assert!(
        text.contains("2. type: not run") && text.contains("not certain"),
        "{text}"
    );
    assert_eq!(names(&rig), ["click"]);
    rig.done().await;
}

#[tokio::test]
async fn an_escape_or_a_cancel_during_a_wait_ends_the_steps() {
    for escape in [true, false] {
        let rig = rig(json!({})).await;
        let wait = json!({ "action": "wait", "ms": 10_000 });
        let click = json!({ "action": "click", "ref": "e1" });
        let lock = rig.home.path().join("screen.lock");
        // The desktop is taken once the steps are under way.
        let stop = async {
            while !lock.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            match escape {
                true => assert!(rig.tool.safety.escape_for_test()),
                false => rig.ctx.cancel.cancel(),
            }
        };
        let begun = Instant::now();
        let (text, ()) = tokio::join!(rig.refused(steps(json!([wait, click]))), stop);
        assert!(begun.elapsed() < Duration::from_secs(8), "the wait went on");
        assert!(text.contains("2. click: not run"), "{text}");
        assert_eq!(rig.actions(), []);
        assert!(!lock.exists(), "nothing was sent, so the desktop is given back");
        rig.done().await;
    }
}

#[tokio::test]
async fn no_step_starts_after_the_time_for_all_of_them() {
    let rig = rig(json!({})).await;
    let click = json!({ "action": "click", "ref": "e1" });
    let lock = rig.home.path().join("screen.lock");
    *locked(&rig.tool.state.step_limit) = Some(Duration::ZERO);
    let text = rig.refused(steps(json!([click, click]))).await;
    assert!(
        text.contains("1. click: not run") && text.contains("are over"),
        "{text}"
    );
    assert_eq!(rig.actions(), []);
    assert!(!lock.exists(), "a stopped batch gives the desktop back");

    *locked(&rig.tool.state.step_limit) = Some(Duration::from_millis(100));
    let wait = json!({ "action": "wait", "ms": 10_000 });
    // By pixels: the listing that ended the first batch ended its refs.
    let click = json!({ "action": "click", "x": 10, "y": 20 });
    let text = rig.sent(steps(json!([wait, click]))).await;
    assert!(text.contains("the time for all steps is over"), "{text}");
    assert!(text.contains("2. click: not run"), "{text}");
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

#[tokio::test]
async fn the_permission_rules_hold_for_every_step() {
    use azazel_agent::{Gate, GateDecision};
    use azazel_core::config::{Config, LoadOptions};
    use azazel_core::ext::{EventBus, ExtCtx};
    use azazel_core::permissions::{PermissionState, gate::PermissionGate};

    let rig = rig(json!({})).await;
    let input = steps(json!([
        { "action": "click", "x": 1, "y": 1 },
        { "action": "type", "text": "a" },
    ]));
    // What the gate says of the call under these rules; `None` when it may run.
    let verdict = async |rules: &str| {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".azazel")).unwrap();
        let home = project.path().join("home");
        let paths = azazel_core::paths::Paths::discover(project.path(), Some(&home.to_string_lossy()));
        std::fs::write(paths.project_config(), format!("[permissions]\n{rules}")).unwrap();
        let options = LoadOptions {
            trusted: true,
            ..LoadOptions::default()
        };
        let loaded = Config::load(&paths, &options).unwrap();
        let state = Arc::new(PermissionState::new(&paths, &loaded).unwrap());
        let services = Arc::new(Services::new());
        let bus = Arc::new(EventBus::new(ExtCtx {
            services: services.clone(),
            cwd: paths.cwd.clone(),
            session_id: "s".into(),
        }));
        let gate = PermissionGate::new(state, bus, services, true);
        match gate.before(&rig.ctx.agent, &rig.tool, "c1", &input).await {
            GateDecision::Allow { .. } => None,
            GateDecision::Deny { reason } => Some(reason),
        }
    };
    let denied = verdict("deny = [\"screen(type)\"]").await.unwrap();
    assert!(denied.contains("screen(type)"), "{denied}");
    // With nobody to ask, a call that would be asked about is refused.
    let part = "allow = [\"screen(steps)\", \"screen(click)\"]";
    let asked = verdict(part).await.unwrap();
    assert!(asked.contains("permission required"), "{asked}");
    let all = "allow = [\"screen(steps)\", \"screen(click)\", \"screen(type)\", \"screen(elements)\"]";
    assert_eq!(verdict(all).await, None);
    rig.done().await;
}

#[tokio::test]
async fn a_window_that_moved_while_it_was_read_gets_no_boxes() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(400, 300)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut state = page("Next");
    state["picture"] = base64::engine::general_purpose::STANDARD
        .encode(png.into_inner())
        .into();
    let mut rig = rig_with(json!({}), state, Value::Null).await;
    let services = Services::default();
    services.insert(Arc::new(ArtifactStore::new(rig.home.path().join("artifacts"))));
    rig.ctx = ctx(services);
    let list = json!({ "action": "elements", "window": 1, "image": true });
    let text = rig.sent(list.clone()).await;
    assert!(text.contains("capture ") && !text.contains("no boxes"), "{text}");
    locked(&rig.desk).drifts = true;
    let text = rig.sent(list).await;
    assert!(
        text.contains("no boxes in the picture: the window moved"),
        "{text}"
    );
    rig.done().await;
}

/// The driver posts these to a window that drops them, and answers that they were sent.
#[tokio::test]
async fn what_no_control_would_get_is_not_sent() {
    let rig = rig(json!({})).await;
    {
        let mut desk = locked(&rig.desk);
        desk.classes = &["Form", "Edit"];
        desk.takes_text = false;
        desk.scrolls = (false, true);
    }
    let key = json!({ "action": "key", "window": 1, "keys": "Enter" });
    for input in [
        key.clone(),
        json!({ "action": "scroll", "window": 1, "dy": 3 }),
        json!({ "action": "type", "ref": "e1", "text": "a" }),
        json!({ "action": "scroll", "ref": "e1", "dx": 3 }),
    ] {
        let text = rig.refused(input.clone()).await;
        assert!(
            text.contains("nothing was sent") && text.contains("foreground: true"),
            "{input}: {text}"
        );
    }
    assert_eq!(rig.actions(), []);

    // An element has its own window for a key, and this one scrolls up and down.
    rig.sent(json!({ "action": "key", "ref": "e1", "keys": "End" }))
        .await;
    rig.sent(json!({ "action": "scroll", "ref": "e1", "dy": 3 }))
        .await;
    locked(&rig.desk).focused = true;
    rig.sent(key.clone()).await;
    // A window with no window inside it gets what is posted to it.
    {
        let mut desk = locked(&rig.desk);
        desk.focused = false;
        desk.classes = &["Qt5QWindow"];
    }
    rig.sent(key).await;
    assert_eq!(rig.actions().len(), 4);
    rig.done().await;
}

#[tokio::test]
async fn a_failure_halfway_says_that_part_was_sent() {
    let rig = rig(json!({ "scroll": "once" })).await;
    let both = json!({ "action": "scroll", "ref": "e1", "dx": 1, "dy": 1 });
    let text = rig.refused(both).await;
    assert!(text.contains("already sent"), "{text}");
    assert_eq!(rig.actions().len(), 2);
    rig.done().await;
}

#[tokio::test]
async fn what_needs_the_real_pointer_or_a_target_is_refused_in_the_background() {
    let rig = rig(json!({})).await;
    for (input, why) in [
        (json!({ "action": "move", "x": 1, "y": 1 }), "foreground: true"),
        (json!({ "action": "focus", "window": 1 }), "foreground: true"),
        (
            json!({ "action": "key", "window": 1, "keys": "a", "hold_ms": 50 }),
            "foreground: true",
        ),
        (json!({ "action": "key", "keys": "a" }), "foreground: true"),
        (json!({ "action": "type", "text": "a" }), "foreground: true"),
        (json!({ "action": "click", "window": 1 }), "needs `ref`"),
        (json!({ "action": "set", "text": "a" }), "needs `ref`"),
        (
            json!({ "action": "click", "ref": "e1", "foreground": true }),
            "background only",
        ),
    ] {
        let text = rig.refused(input.clone()).await;
        assert!(text.contains(why), "{input}: {text}");
    }
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

#[tokio::test]
async fn text_goes_only_where_it_is_known_that_no_password_field_takes_it() {
    let rig = rig(json!({})).await;
    let set = json!({ "action": "set", "ref": "e2", "text": "a" });
    let typed = json!({ "action": "type", "ref": "e2", "text": "a" });
    let to_window = json!({ "action": "type", "window": 1, "text": "a" });

    locked(&rig.desk).password = Ok(true);
    locked(&rig.desk).shows_password = Ok(true);
    for input in [&set, &typed] {
        let text = rig.refused(input.clone()).await;
        assert!(text.contains("that is a password field"), "{text}");
    }
    let text = rig.refused(to_window.clone()).await;
    assert!(text.contains("shows a password field"), "{text}");

    locked(&rig.desk).password = Err("no certain match".to_string());
    locked(&rig.desk).shows_password = Err("no answer".to_string());
    let text = rig.refused(typed.clone()).await;
    assert!(text.contains("no certain match"), "{text}");
    let text = rig.refused(to_window.clone()).await;
    assert!(text.contains("no answer"), "{text}");
    assert_eq!(rig.actions(), []);

    // A click is no text; and where UI Automation says no, a rich editor takes it.
    rig.sent(json!({ "action": "click", "ref": "e2" })).await;
    locked(&rig.desk).password = Ok(false);
    locked(&rig.desk).shows_password = Ok(false);
    rig.sent(typed).await;
    rig.sent(to_window).await;
    assert_eq!(rig.actions().len(), 3);
    rig.done().await;
}

#[tokio::test]
async fn a_listing_shows_of_an_unknown_field_only_what_ui_automation_lets_it() {
    let rig = rig(json!({})).await;
    let list = json!({ "action": "elements", "window": 1 });
    for (answer, value, password) in [
        (Ok(false), true, false),
        (Ok(true), false, true),
        (Err("no certain match".to_string()), false, false),
    ] {
        locked(&rig.desk).password = answer.clone();
        let text = rig.sent(list.clone()).await;
        assert_eq!(text.contains("value 1"), value, "{answer:?}: {text}");
        assert_eq!(text.contains("(password)"), password, "{answer:?}: {text}");
        assert!(text.contains("value 0"), "the known field: {text}");
    }
    rig.done().await;
}

/// [`may_inject`] copies these from the driver's source.
#[test]
fn the_injection_rules_are_for_the_pinned_driver() {
    assert_eq!(
        super::super::cua::pin::VERSION,
        "0.85.0",
        "before moving the pin, read again in platform-windows/src: hybrid_chromium.rs, \
         input/delivery.rs (would_be_silently_dropped and the is_*_target_window detectors), \
         input/mouse.rs, tools/click.rs, tools/double_click.rs, tools/right_click.rs, \
         tools/drag.rs, tools/impl_.rs and tools/press_key.rs; then update `may_inject`"
    );
}

#[test]
fn each_of_the_drivers_detectors_is_covered() {
    let single = json!({ "button": "left", "count": 1 });
    let inject = |tool, classes: &[&str]| {
        let classes: Vec<String> = classes.iter().map(|class| class.to_string()).collect();
        may_inject(tool, &single, &classes)
    };
    let clicks = [Tool::Click, Tool::DoubleClick, Tool::RightClick];
    for chromium in [
        "Chrome_WidgetWin_0",
        "CefBrowserWindow",
        "Chrome_RenderWidgetHostHWND",
    ] {
        // A single left click is posted; every other one and a drag are not.
        assert!(!inject(Tool::Click, &[chromium]), "{chromium}");
        assert!(inject(Tool::DoubleClick, &[chromium]), "{chromium}");
        assert!(inject(Tool::RightClick, &[chromium]), "{chromium}");
        assert!(inject(Tool::Drag, &[chromium]), "{chromium}");
        // Inside another window: clicks are posted, a drag is not.
        for tool in clicks {
            assert!(!inject(tool, &["Host", chromium]), "{chromium}");
        }
        assert!(inject(Tool::Drag, &["Host", "Static", chromium]), "{chromium}");
    }
    for (class, drags) in [
        ("HwndWrapper[app;;1]", true),
        ("TkTopLevel", false),
        ("TkTopLevel.dialog", false),
        ("gdkWindowToplevel", false),
        ("gdkSurfaceToplevel", false),
    ] {
        for tool in clicks {
            assert!(inject(tool, &[class]), "{class}");
        }
        assert_eq!(inject(Tool::Drag, &[class]), drags, "{class}");
    }
    for tool in clicks.into_iter().chain([Tool::Drag]) {
        assert!(!inject(tool, &["Notepad", "Edit"]));
        // Nothing is known of the window.
        assert!(inject(tool, &[]));
    }
    assert!(!inject(Tool::Scroll, &["Chrome_WidgetWin_1"]));
}

/// The driver injects on these; nothing forbids it, so nothing is asked of it.
#[tokio::test]
async fn an_action_the_driver_could_only_inject_is_not_sent_under_never_either() {
    let mut rig = rig(json!({})).await;
    rig.tool.foreground = foreground::Gate::new(ScreenForeground::Never);
    // Nothing says the window is seen anywhere: it is covered.
    let drag = json!({ "action": "drag", "from": [0, 0], "to": [10, 20] });
    let right = json!({ "action": "click", "ref": "e1", "button": "right" });
    let left = json!({ "action": "click", "ref": "e1" });
    let double = json!({ "action": "click", "ref": "e1", "double": true });
    let refused: [(&[&str], &Value); 9] = [
        (&["Chrome_WidgetWin_1"], &double),
        (&["gdkWindowToplevel"], &left),
        (&["TkTopLevel"], &double),
        // A window whose classes cannot be read.
        (&[], &left),
        (&["Chrome_WidgetWin_1"], &drag),
        (&["Chrome_WidgetWin_1"], &right),
        (&["Notepad", "Chrome_RenderWidgetHostHWND"], &drag),
        (&["HwndWrapper[app]"], &drag),
        (&["HwndWrapper[app]"], &left),
    ];
    for (classes, input) in refused {
        locked(&rig.desk).classes = classes;
        let text = rig.refused(input.clone()).await;
        assert!(text.contains("nothing was sent"), "{classes:?}: {text}");
        assert!(text.contains("injecting input"), "{classes:?}: {text}");
    }
    assert_eq!(rig.actions(), []);

    // What it posts, it may: a single left click into Chromium, a drag in a plain window.
    locked(&rig.desk).classes = &["Chrome_WidgetWin_1"];
    rig.sent(left).await;
    locked(&rig.desk).classes = &["Notepad"];
    rig.sent(drag).await;
    // A host with a Chromium child gets its right click posted.
    locked(&rig.desk).classes = &["Notepad", "Chrome_RenderWidgetHostHWND"];
    rig.sent(json!({ "action": "click", "ref": "e1", "button": "right" }))
        .await;
    assert_eq!(rig.actions().len(), 3);
    rig.done().await;
}

#[tokio::test]
async fn another_programs_window_under_the_point_has_to_be_listed_too() {
    let rig = rig(json!({})).await;
    locked(&rig.desk).inner = Some("mail.exe");
    for input in [
        json!({ "action": "click", "ref": "e1" }),
        json!({ "action": "click", "x": 10, "y": 20 }),
        json!({ "action": "drag", "from": [0, 0], "to": [10, 20] }),
    ] {
        let text = rig.refused(input).await;
        assert!(text.contains("inside that window"), "{text}");
    }
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

#[tokio::test]
async fn pixels_of_a_capture_go_only_to_the_process_it_was_taken_of() {
    let rig = rig(json!({})).await;
    // The window's id is another process's now, at the same place.
    locked(&rig.desk).owner = Some(11);
    let click = json!({ "action": "click", "x": 10, "y": 20 });
    let text = rig.refused(click).await;
    assert!(text.contains("window of that capture is gone"), "{text}");
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

#[tokio::test]
async fn a_title_that_two_windows_have_names_neither() {
    let rig = rig(json!({})).await;
    locked(&rig.desk).twins = true;
    for input in [
        json!({ "action": "type", "window": "Game", "text": "a" }),
        json!({ "action": "key", "window": "Game", "keys": "Enter" }),
    ] {
        let text = rig.refused(input).await;
        assert!(text.contains("2 windows match"), "{text}");
        assert!(text.contains("by its id"), "{text}");
    }
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

/// The listing is old by the time of a write: a field may show its password as text since.
#[tokio::test]
async fn a_field_is_asked_about_again_before_a_write() {
    let rig = rig(json!({})).await;
    locked(&rig.desk).password = Ok(true);
    for action in ["type", "set"] {
        let text = rig
            .refused(json!({ "action": action, "ref": "e1", "text": "a" }))
            .await;
        assert!(text.contains("password field"), "{text}");
    }
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

/// What changes while the password question is out is seen by the check before sending.
#[tokio::test]
async fn the_window_and_its_application_are_checked_again_right_before_sending() {
    let typed = json!({ "action": "type", "ref": "e2", "text": "a" });
    for (meanwhile, why) in [
        (
            (|desk: &mut Desk| desk.app = "mail.exe") as fn(&mut Desk),
            "allow_apps",
        ),
        (|desk: &mut Desk| desk.owner = Some(11), "is gone"),
    ] {
        let rig = rig(json!({})).await;
        locked(&rig.desk).meanwhile = meanwhile;
        let text = rig.refused(typed.clone()).await;
        assert!(text.contains(why), "{text}");
        assert_eq!(rig.actions(), []);
        rig.done().await;
    }
}

#[tokio::test]
async fn a_ref_whose_window_changed_hands_sends_nothing() {
    let rig = rig(json!({})).await;
    locked(&rig.desk).owner = Some(11);
    let text = rig.refused(json!({ "action": "click", "ref": "e1" })).await;
    assert!(text.contains("is gone"), "{text}");
    // And it stays dead when the number is the first process's again.
    locked(&rig.desk).owner = Some(10);
    let text = rig.refused(json!({ "action": "click", "ref": "e1" })).await;
    assert!(text.contains("earlier reading"), "{text}");
    assert_eq!(rig.actions(), []);
    rig.done().await;
}

#[tokio::test]
async fn never_forbids_the_real_pointer_with_or_without_a_driver() {
    let click = json!({ "action": "click", "x": 1, "y": 1 });
    let mut rig = rig(json!({})).await;
    rig.tool.foreground = foreground::Gate::new(ScreenForeground::Never);
    let mut asked = click.clone();
    asked["foreground"] = true.into();
    let text = rig.refused(asked).await;
    assert!(text.contains("foreground = \\\"never\\\""), "{text}");

    rig.tool.driver = false;
    let text = rig.refused(click.clone()).await;
    assert!(text.contains("foreground = \\\"never\\\""), "driver off: {text}");

    // The download fails: nothing serves it at this address.
    rig.tool.driver = true;
    rig.tool.cua = Arc::new(Cua::missing_for_test(
        &rig.home.path().join("none"),
        "http://127.0.0.1:0",
    ));
    let text = rig.refused(click).await;
    assert!(text.contains("foreground = \\\"never\\\""), "no driver: {text}");
    rig.done().await;
}

#[tokio::test]
async fn an_escape_or_a_missing_leave_sends_nothing() {
    let rig = rig(json!({})).await;
    let real = json!({ "action": "click", "x": 1, "y": 1, "foreground": true });
    let text = rig.refused(real).await;
    assert!(text.contains("nobody is here to allow that"), "{text}");

    assert!(rig.tool.safety.escape_for_test());
    let text = rig.refused(json!({ "action": "click", "ref": "e1" })).await;
    assert!(text.contains("pressed Esc"), "{text}");
    assert_eq!(rig.actions(), []);
    assert!(!rig.home.path().join("screen.lock").exists());
    rig.done().await;
}

/// Only `route` is asked: what follows it would be real input.
#[tokio::test]
async fn after_the_question_input_goes_only_to_the_window_it_was_meant_for() {
    let rig = rig(json!({})).await;
    let asked: Arc<Mutex<String>> = Arc::default();
    let route = async |input: Value| {
        locked(&rig.desk).front = (9, 90);
        let services = Services::default();
        let ui = InTerminal(rig.desk.clone(), asked.clone());
        services.insert(Arc::new(Ui(Arc::new(ui))));
        let ctx = ctx(services);
        let input: Input = serde_json::from_value(input).unwrap();
        let run = Run::new(&rig.tool.safety, &ctx);
        let routed = rig.tool.route(&input, &run, &ctx).await;
        let front = locked(&rig.desk).front;
        // Something else takes the front before the input is sent.
        locked(&rig.desk).front = (7, 70);
        let later = run.may_deliver(&[]);
        (routed, front, later)
    };
    let key =
        |window: Option<u32>| json!({ "action": "key", "keys": "a", "window": window, "foreground": true });

    // The question names the window and the kind of action, never what is to be typed.
    let typed = json!({ "action": "type", "text": "hunter2", "window": 1, "foreground": true });
    route(typed).await.0.unwrap();
    let question = locked(&asked).clone();
    assert!(question.contains("`type` in the window \"Game\""), "{question}");
    assert!(!question.contains("hunter2"), "{question}");

    // With no window named, the one that was in front before the question comes back.
    let (routed, front, later) = route(key(None)).await;
    assert_eq!(routed, Ok(driven::Route::Real(None)));
    assert_eq!(front, (9, 90));
    assert!(later.unwrap_err().contains("is not in front"));

    let (routed, front, _) = route(key(Some(1))).await;
    assert_eq!(routed, Ok(driven::Route::Real(None)));
    assert_eq!(front, (1, 10));

    // Pixels are of the latest capture, whose window comes back rather than the one in front.
    let pixel = json!({ "action": "click", "x": 1, "y": 1, "foreground": true });
    let (routed, front, _) = route(pixel).await;
    assert_eq!(routed, Ok(driven::Route::Real(None)));
    assert_eq!(front, (1, 10));

    locked(&rig.desk).brings = false;
    let (routed, _, _) = route(key(Some(1))).await;
    let why = routed.unwrap_err();
    assert!(
        why.contains("could not be brought back") && why.contains("nothing was sent"),
        "{why}"
    );
    rig.done().await;
}

/// Against the real driver and a window of its own. Run by hand, never by the suite.
#[cfg(windows)]
mod live {
    use std::os::windows::process::CommandExt;
    use std::panic::{AssertUnwindSafe, resume_unwind};
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Instant;

    use futures::FutureExt as _;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

    use super::super::super::cua::{Fetch, WindowRead};
    use super::*;

    /// How long an effect may take to show in the window.
    const EFFECT: Duration = Duration::from_secs(8);

    /// A WinForms window that is shown without being activated, writes what happens to it, and
    /// closes when the test is gone or after two minutes. Single quotes only: it is one argument
    /// of PowerShell.
    const WINDOW: &str = r"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition '
public class Quiet : System.Windows.Forms.Form {
    protected override bool ShowWithoutActivation { get { return true; } }
    public static bool Pinned;
    protected override System.Windows.Forms.CreateParams CreateParams {
        get {
            var p = base.CreateParams;
            if (Pinned) p.ExStyle |= 8;
            return p;
        }
    }
}'
[Quiet]::Pinned = $env:LIVE_TOPMOST -eq '1'
$f = New-Object Quiet
$f.Text = $env:LIVE_TITLE
$f.StartPosition = 'Manual'
$f.Location = New-Object System.Drawing.Point(40, 40)
$f.ClientSize = New-Object System.Drawing.Size(520, 440)
function add($type, $name, $x, $y, $w, $h) {
    $c = New-Object ('System.Windows.Forms.' + $type)
    $c.Name = $name; $c.AccessibleName = $name
    $c.SetBounds($x, $y, $w, $h)
    $f.Controls.Add($c)
    $c
}
$button = add Button press 10 10 120 30
$button.Text = 'press'
$script:clicks = 0; $script:pads = 0; $script:drag = ''
$button.Add_Click({ $script:clicks++ })
$name = add TextBox name 10 50 300 24
$rich = add RichTextBox rich 10 90 300 80
$list = add ListBox list 10 180 200 100
1..100 | ForEach-Object { [void]$list.Items.Add('item ' + $_) }
$pad = add Panel pad 10 300 300 120
$pad.BackColor = 'Silver'
$pad.Add_Click({ $script:pads++ })
$pad.Add_MouseDown({ $script:drag = 'down' })
$pad.Add_MouseUp({ if ($script:drag -eq 'down') { $script:drag = 'dragged' } })
if ($env:LIVE_DOC) {
    Add-Type -AssemblyName PresentationFramework, WindowsFormsIntegration
    $doc = New-Object System.Windows.Controls.RichTextBox
    [System.Windows.Automation.AutomationProperties]::SetAutomationId($doc, 'doc')
    $hosted = New-Object System.Windows.Forms.Integration.ElementHost
    $hosted.SetBounds(320, 90, 190, 80)
    $hosted.Child = $doc
    $f.Controls.Add($hosted)
}
if ($env:LIVE_SECRET) { (add TextBox secret 320 50 180 24).UseSystemPasswordChar = $true }
$t = New-Object System.Windows.Forms.Timer
$t.Interval = 100
$script:deadline = (Get-Date).AddSeconds(120)
$t.Add_Tick({
    $orphan = -not (Get-Process -Id $env:LIVE_PARENT -ErrorAction SilentlyContinue)
    if ($orphan -or (Get-Date) -gt $script:deadline) { $f.Close() }
    $hosted_text = if ($doc) {
        (New-Object System.Windows.Documents.TextRange($doc.Document.ContentStart, $doc.Document.ContentEnd)).Text.Trim()
    }
    $line = 'clicks=' + $script:clicks + ';name=' + $name.Text + ';rich=' + $rich.Text +
        ';doc=' + $hosted_text +
        ';top=' + $list.TopIndex + ';pads=' + $script:pads + ';drag=' + $script:drag + ';'
    [System.IO.File]::WriteAllText($env:LIVE_STATE, $line)
})
$t.Start()
[System.Windows.Forms.Application]::Run($f)
";

    /// The window's process, ended by its own handle.
    struct Window(Child);

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Dropped in this order: the window's process ends before its directory goes.
    struct Live {
        tool: ScreenTool,
        ctx: ToolCtx,
        /// The window, whose process is the one started here.
        id: u32,
        _window: Window,
        home: tempfile::TempDir,
    }

    async fn until<T>(what: &str, mut met: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + EFFECT;
        loop {
            if let Some(found) = met() {
                return found;
            }
            assert!(Instant::now() < deadline, "never happened: {what}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn pointer() -> (i32, i32) {
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: writes to a local.
        unsafe { GetCursorPos(&mut at) };
        (at.x, at.y)
    }

    fn front() -> usize {
        // SAFETY: a plain query.
        (unsafe { GetForegroundWindow() }) as usize
    }

    /// Samples the pointer and the foreground window all the time, so that a change that is put
    /// back is seen too.
    struct Watch {
        stop: Arc<AtomicBool>,
        moved: Arc<Mutex<Option<String>>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Watch {
        fn start() -> Watch {
            let start = (pointer(), front());
            let stop = Arc::new(AtomicBool::new(false));
            let moved: Arc<Mutex<Option<String>>> = Arc::default();
            let (stopped, seen) = (stop.clone(), moved.clone());
            let thread = std::thread::spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    let now = (pointer(), front());
                    if now != start {
                        locked(&seen).get_or_insert_with(|| format!("{start:?} became {now:?}"));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            Watch {
                stop,
                moved,
                thread: Some(thread),
            }
        }

        /// Nothing moved, and the driver reported no injected input.
        fn check(&self, live: &Live, step: &str) {
            assert_eq!(*locked(&self.moved), None, "pointer or foreground, during {step}");
            for reply in locked(&live.tool.state.replies).iter() {
                let reply = reply.to_lowercase();
                assert!(!reply.contains("inject"), "injected, during {step}: {reply}");
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// What the window of a test holds and does.
    #[derive(Default)]
    struct Shape {
        /// A password field.
        secret: bool,
        /// A WPF document inside it.
        doc: bool,
        /// Above every other window.
        topmost: bool,
    }

    async fn live_window(shape: Shape) -> Live {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        one_coordinate_space();
        // Declared before the window, so that a panic here ends the window first.
        let home = tempfile::tempdir().unwrap();
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let title = format!("azazel live test {} {number}", std::process::id());
        let mut command = Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", WINDOW])
            .env("LIVE_TITLE", &title)
            .env("LIVE_STATE", home.path().join("state.txt"))
            .env("LIVE_PARENT", std::process::id().to_string())
            .env("LIVE_TOPMOST", if shape.topmost { "1" } else { "0" })
            // No console window of its own.
            .creation_flags(0x0800_0000);
        if shape.secret {
            command.env("LIVE_SECRET", "1");
        }
        if shape.doc {
            command.env("LIVE_DOC", "1");
        }
        let tool = ScreenTool {
            state: Arc::default(),
            safety: Arc::new(Safety::new(home.path(), vec!["powershell".to_string()])),
            // The real pin, downloaded into this scratch directory.
            cua: Arc::new(Cua::new(home.path().join("cua-driver"), false)),
            driver: true,
            foreground: foreground::Gate::new(ScreenForeground::Never),
        };
        // Before the window opens: its two minutes are not spent downloading.
        let cancel = tokio_util::sync::CancellationToken::new();
        let progress = |said| println!("{said}");
        let fetched = tool.cua.ensure("live", progress, &cancel).await;
        assert!(matches!(fetched, Ok(Fetch::Ready)), "no driver: {fetched:?}");
        let window = Window(command.spawn().unwrap());
        let state = home.path().join("state.txt");
        let deadline = Instant::now() + Duration::from_secs(20);
        let found = loop {
            let found = tool.safety.apps.matching(&json!(title)).unwrap();
            if state.exists() && !found.is_empty() {
                break found;
            }
            assert!(Instant::now() < deadline, "the window never came up");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(found.len(), 1, "more than one window has the title");
        assert_eq!(found[0].pid, window.0.id(), "the window is another process's");
        if shape.topmost {
            // Seen where it is, so that nothing of it is under another window.
            let at = tool.safety.apps.place(found[0].id).unwrap();
            let (width, height) = (at.extent.0 as i32, at.extent.1 as i32);
            for (x, y) in [(width / 2, height / 2), (30, 50), (width - 30, height - 30)] {
                let point = (at.origin.0 + x, at.origin.1 + y);
                let seen = tool.safety.apps.visible_at(found[0].id, point);
                assert!(seen, "another window covers {point:?}");
            }
        }
        let services = Services::default();
        // Where `capture` saves its picture.
        services.insert(Arc::new(ArtifactStore::new(home.path().join("artifacts"))));
        Live {
            id: found[0].id,
            tool,
            ctx: ctx(services),
            _window: window,
            home,
        }
    }

    /// Runs `body` on a window of its own, then ends the driver, the window and its directory in
    /// this order, also when `body` panics.
    async fn with_window(shape: Shape, body: impl AsyncFnOnce(&Live)) {
        let live = live_window(shape).await;
        let done = AssertUnwindSafe(body(&live)).catch_unwind().await;
        live.tool.cua.shutdown().await;
        drop(live);
        if let Err(panic) = done {
            resume_unwind(panic);
        }
    }

    impl Live {
        async fn call(&self, input: Value) -> String {
            let (failed, said) = self.tried(input.clone()).await;
            assert!(!failed, "{input}: {said}");
            said
        }

        /// Whether the call failed, and what it said.
        async fn tried(&self, mut input: Value) -> (bool, String) {
            if input.get("ref").is_none() {
                input["window"] = self.id.into();
            }
            let output = self.tool.call(input, &self.ctx).await;
            (output.is_error, format!("{:?}", output.content))
        }

        /// The ref on the line of `elements` that names the control.
        async fn refs(&self, names: &[&str]) -> Vec<String> {
            let output = self
                .tool
                .call(json!({ "action": "elements", "window": self.id }), &self.ctx)
                .await;
            assert!(!output.is_error, "{:?}", output.content);
            let text: String = output
                .content
                .iter()
                .filter_map(|block| match block {
                    azazel_ai::Block::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            println!("{text}");
            names
                .iter()
                .map(|name| {
                    let line = text
                        .lines()
                        .find(|line| line.contains(&format!("\"{name}\"")))
                        .unwrap_or_else(|| panic!("no element {name}"));
                    let start = line.find("[ref=").unwrap() + 5;
                    line[start..].split(']').next().unwrap().to_string()
                })
                .collect()
        }

        fn written(&self) -> String {
            std::fs::read_to_string(self.home.path().join("state.txt")).unwrap_or_default()
        }

        async fn shows(&self, part: &str) {
            until(part, || self.written().contains(part).then_some(())).await;
        }

        async fn elements(&self) -> WindowState {
            let found = self.tool.safety.apps.find(&json!(self.id)).unwrap();
            let read = WindowRead {
                pid: found.pid,
                window: u64::from(found.id),
                elements: true,
                picture: None,
            };
            self.tool.cua.window_state(&read, &self.ctx.cancel).await.unwrap()
        }
    }

    /// Reads only: nothing is sent to the window.
    #[tokio::test]
    #[ignore = "opens a window and downloads the real driver"]
    async fn live_password_query_finds_the_drivers_elements() {
        let before = front();
        let shape = Shape {
            secret: true,
            doc: true,
            ..Shape::default()
        };
        with_window(shape, async |live| {
            live.refs(&["press"]).await;
            // What the drag test starts with, tried here where nothing is sent.
            live.call(json!({ "action": "capture" })).await;
            assert!(live.tool.state.captures().find(None, None).is_ok());
            assert_eq!(front(), before, "the window took the foreground");
            let apps = &live.tool.safety.apps;
            let (mut answers, mut fields) = (Vec::new(), Vec::new());
            for element in live.elements().await.elements {
                let wanted = scope::Wanted {
                    control: element.role.clone(),
                    frame: element.frame,
                    automation_id: element.automation_id.clone(),
                };
                let field = apps.field(live.id, &wanted);
                let answer = field.clone().map(|field| field.password);
                println!(
                    "{} {:?} id={:?} driver={:?} ours={field:?}",
                    element.role, element.label, element.automation_id, element.password
                );
                answers.push((element.automation_id.clone(), answer));
                if let Ok(field) = field {
                    fields.push((element.automation_id, field));
                }
            }
            let field = |id: &str| fields.iter().find(|f| f.0 == id).map(|f| f.1);
            assert!(field("name").is_some_and(|f| f.takes_text));
            assert!(field("doc").is_some_and(|f| !f.takes_text));
            assert!(field("list").is_some_and(|f| f.scrolls.1));
            println!("a control has the focus: {}", apps.holds_focus(live.id));
            let of = |id: &str| answers.iter().find(|a| a.0 == id).map(|a| a.1.clone());
            assert_eq!(of("name"), Some(Ok(false)));
            assert_eq!(of("rich"), Some(Ok(false)));
            assert_eq!(of("doc"), Some(Ok(false)));
            assert_eq!(of("secret"), Some(Ok(true)));
            assert_eq!(apps.shows_password(live.id), Ok(true));
        })
        .await;
        let shape = Shape {
            doc: true,
            ..Shape::default()
        };
        with_window(shape, async |live| {
            assert_eq!(live.tool.safety.apps.shows_password(live.id), Ok(false));
        })
        .await;
    }

    /// Sends background input to its own window: nothing the driver could inject.
    #[tokio::test]
    #[ignore = "sends input to its own window: ask the user first"]
    async fn live_background_actions_leave_the_pointer_and_the_foreground() {
        let shape = Shape {
            doc: true,
            topmost: true,
            ..Shape::default()
        };
        with_window(shape, async |live| {
            let names = ["press", "name", "doc", "list"];
            let [press, name, doc, list] = <[String; 4]>::try_from(live.refs(&names).await).unwrap();
            let watch = Watch::start();

            println!("{}", live.call(json!({ "action": "click", "ref": press })).await);
            live.shows("clicks=1;").await;
            watch.check(live, "click by ref");

            let typed = json!({ "action": "type", "ref": name, "text": "abc" });
            println!("{}", live.call(typed).await);
            live.shows("name=abc;").await;
            watch.check(live, "type");

            let set = json!({ "action": "set", "ref": name, "text": "xyz" });
            println!("{}", live.call(set).await);
            live.shows("name=xyz;").await;
            watch.check(live, "set");

            // Each character shows where the key before it put the caret.
            for (keys, then) in [("End", None), ("1", Some("name=xyz1;"))]
                .into_iter()
                .chain([("Home", None), ("2", Some("name=2xyz1;"))])
            {
                let key = json!({ "action": "key", "ref": name, "keys": keys });
                println!("{}", live.call(key).await);
                if let Some(then) = then {
                    live.shows(then).await;
                }
                watch.check(live, "key by ref");
            }

            // Without `ref` a key goes to what has the focus, and is refused when nothing has.
            let focused = live.tool.safety.apps.holds_focus(live.id);
            let (failed, said) = live.tried(json!({ "action": "key", "keys": "3" })).await;
            println!("a control has the focus: {focused}; {said}");
            assert_eq!(failed, !focused, "{said}");
            assert!(focused || said.contains("nothing was sent"), "{said}");
            watch.check(live, "key to the window");

            // A WPF document has neither a value to set nor a window of its own.
            let typed = json!({ "action": "type", "ref": doc, "text": "rich" });
            let (failed, said) = live.tried(typed).await;
            println!("{said}");
            assert!(failed && said.contains("nothing was sent"), "{said}");
            assert!(live.written().contains("doc=;"), "{}", live.written());
            watch.check(live, "type into a document");

            let scroll = json!({ "action": "scroll", "ref": list, "dy": 3 });
            println!("{}", live.call(scroll).await);
            until("the list scrolled", || {
                (!live.written().contains("top=0;")).then_some(())
            })
            .await;
            watch.check(live, "scroll");
        })
        .await;
    }

    /// Conditions, several steps in one call and the numbered picture, which is left in
    /// `tmp/live-screen/` for a person to look at.
    #[tokio::test]
    #[ignore = "sends input to its own window: ask the user first"]
    async fn live_steps_conditions_and_numbered_picture() {
        let shape = Shape {
            secret: true,
            topmost: true,
            ..Shape::default()
        };
        with_window(shape, async |live| {
            let watch = Watch::start();
            let holds = |value: &str| json!({ "role": "textbox", "text": "name", "value": value });

            let [press, name] = <[String; 2]>::try_from(live.refs(&["press", "name"]).await).unwrap();
            let list = json!([
                { "action": "type", "ref": name, "text": "abc", "expect": holds("abc") },
                { "action": "click", "ref": press },
                { "action": "wait", "wait_for": { "title": "azazel live test" } },
                { "action": "click", "ref": press },
            ]);
            let said = live.call(json!({ "action": "steps", "steps": list })).await;
            println!("{said}");
            assert!(said.contains("4 of 4 steps ran"), "{said}");
            live.shows("clicks=2;name=abc;").await;
            watch.check(live, "steps");

            // An expectation that does not come true ends the call before the next step.
            let [press, name] = <[String; 2]>::try_from(live.refs(&["press", "name"]).await).unwrap();
            let list = json!([
                { "action": "set", "ref": name, "text": "xyz", "expect": holds("other") },
                { "action": "click", "ref": press },
            ]);
            let (_, said) = live.tried(json!({ "action": "steps", "steps": list })).await;
            println!("{said}");
            assert!(said.contains("2. click: not run"), "{said}");
            live.shows("clicks=2;name=xyz;").await;
            watch.check(live, "steps that stop");

            let wait = json!({ "action": "wait", "ms": 5000, "wait_for": holds("xyz") });
            println!("{}", live.call(wait).await);

            let picture = json!({ "action": "elements", "image": true });
            println!(
                "{}",
                live.call(picture).await.chars().take(3000).collect::<String>()
            );
            let to = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/live-screen");
            std::fs::create_dir_all(&to).unwrap();
            for file in std::fs::read_dir(live.home.path().join("artifacts")).unwrap() {
                let file = file.unwrap();
                std::fs::copy(file.path(), to.join(file.file_name())).unwrap();
            }
            watch.check(live, "numbered picture");
        })
        .await;
    }

    /// Pixels of a capture, in a test of its own: run it only after the one above passed.
    #[tokio::test]
    #[ignore = "drags in its own window: ask the user first"]
    async fn live_background_drag_and_pixel_click() {
        let shape = Shape {
            topmost: true,
            ..Shape::default()
        };
        with_window(shape, async |live| {
            live.call(json!({ "action": "capture" })).await;
            let map = live.tool.state.captures().find(None, None).unwrap().mapping;
            // A read of the elements keeps the picture's scale.
            let state = live.elements().await;
            let rich = state.elements.iter().find(|e| e.automation_id == "rich");
            let frame = rich.and_then(|e| e.frame).unwrap();
            // The panel starts 210 logical pixels below the top of the rich text box, which is
            // 80 high. A point of it as a pixel of the capture, once the window is what is seen
            // there.
            let unit = f64::from(frame.3) / 80.0;
            let pixel = |dx: f64, dy: f64| {
                let x = f64::from(frame.0) + dx * unit;
                let y = f64::from(frame.1) + dy * unit;
                let apps = &live.tool.safety.apps;
                assert!(
                    apps.visible_at(live.id, (x as i32, y as i32)),
                    "another window covers {x},{y}"
                );
                [
                    (x - f64::from(map.origin.0)) * f64::from(map.shown.0) / f64::from(map.extent.0),
                    (y - f64::from(map.origin.1)) * f64::from(map.shown.1) / f64::from(map.extent.1),
                ]
            };
            let watch = Watch::start();

            let [x, y] = pixel(20.0, 240.0);
            let click = json!({ "action": "click", "x": x, "y": y });
            println!("{}", live.call(click).await);
            live.shows("pads=1;").await;
            watch.check(live, "click by pixel");

            let (from, to) = (pixel(20.0, 240.0), pixel(200.0, 280.0));
            let drag = json!({ "action": "drag", "from": from, "to": to });
            println!("{}", live.call(drag).await);
            live.shows("drag=dragged;").await;
            watch.check(live, "drag");
        })
        .await;
    }
}
