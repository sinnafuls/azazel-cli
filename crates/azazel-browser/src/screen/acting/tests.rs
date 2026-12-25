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
    fn find(&self, _: &Value) -> Result<scope::Window, String> {
        Ok(scope::Window {
            id: 1,
            pid: 10,
            title: "Game".to_string(),
        })
    }
    fn place(&self, _: u32) -> Result<Placement, String> {
        Ok(PLACE)
    }
    fn is_password(&self, _: u32, _: &scope::Wanted) -> Result<bool, String> {
        let mut desk = locked(&self.0);
        (desk.meanwhile)(&mut desk);
        desk.password.clone()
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
    let bench = bench(json!({ "calls": calls, "state": state.clone() }));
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
    tool.state
        .captures()
        .add_driven(Target::Window(1), PLACE, mapping);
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
        "drag": "injected",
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
    let text = rig
        .sent(json!({ "action": "drag", "from": [0, 0], "to": [10, 20] }))
        .await;
    assert!(text.contains("flick your real pointer"), "{text}");
    let names: Vec<String> = rig.actions().into_iter().map(|a| a.0).collect();
    assert_eq!(
        names,
        ["click", "type_text", "drag"],
        "each once, none in the foreground"
    );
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
        "http://127.0.0.1:1",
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
    use std::process::{Child, Command};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

    use super::super::super::cua::WindowRead;
    use super::*;

    /// A WinForms window that is shown without being activated, and writes what happens to it.
    /// Single quotes only: it is one argument of PowerShell.
    const WINDOW: &str = r"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition '
public class Quiet : System.Windows.Forms.Form {
    protected override bool ShowWithoutActivation { get { return true; } }
}'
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
$script:clicks = 0; $script:drag = ''
$button.Add_Click({ $script:clicks++ })
$name = add TextBox name 10 50 300 24
$rich = add RichTextBox rich 10 90 300 80
$list = add ListBox list 10 180 200 100
1..100 | ForEach-Object { [void]$list.Items.Add('item ' + $_) }
$pad = add Panel pad 10 300 300 120
$pad.BackColor = 'Silver'
$pad.Add_MouseDown({ $script:drag = 'down' })
$pad.Add_MouseUp({ if ($script:drag -eq 'down') { $script:drag = 'dragged' } })
Add-Type -AssemblyName PresentationFramework, WindowsFormsIntegration
$doc = New-Object System.Windows.Controls.RichTextBox
[System.Windows.Automation.AutomationProperties]::SetAutomationId($doc, 'doc')
$hosted = New-Object System.Windows.Forms.Integration.ElementHost
$hosted.SetBounds(320, 90, 190, 80)
$hosted.Child = $doc
$f.Controls.Add($hosted)
if ($env:LIVE_SECRET) { (add TextBox secret 320 50 180 24).UseSystemPasswordChar = $true }
$t = New-Object System.Windows.Forms.Timer
$t.Interval = 100
$t.Add_Tick({
    $line = 'clicks=' + $script:clicks + ';name=' + $name.Text + ';rich=' + $rich.Text +
        ';doc=' + (New-Object System.Windows.Documents.TextRange($doc.Document.ContentStart, $doc.Document.ContentEnd)).Text.Trim() +
        ';top=' + $list.TopIndex + ';drag=' + $script:drag + ';'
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

    struct Live {
        home: tempfile::TempDir,
        tool: ScreenTool,
        ctx: ToolCtx,
        title: String,
        _window: Window,
    }

    async fn until<T>(what: &str, mut met: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(30);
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

    async fn live_window(secret: bool) -> Live {
        one_coordinate_space();
        let home = tempfile::tempdir().unwrap();
        let title = format!("azazel live test {}", std::process::id());
        let mut command = Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", WINDOW])
            .env("LIVE_TITLE", &title)
            .env("LIVE_STATE", home.path().join("state.txt"))
            // No console window of its own.
            .creation_flags(0x0800_0000);
        if secret {
            command.env("LIVE_SECRET", "1");
        }
        let window = Window(command.spawn().unwrap());
        let tool = ScreenTool {
            state: Arc::default(),
            safety: Arc::new(Safety::new(home.path(), Vec::new())),
            // The real pin: the first `elements` downloads it into this scratch directory.
            cua: Arc::new(Cua::new(home.path().join("cua-driver"), false)),
            driver: true,
            foreground: foreground::Gate::new(ScreenForeground::Ask),
        };
        let state = home.path().join("state.txt");
        until("the window is up", || state.exists().then_some(())).await;
        Live {
            home,
            tool,
            ctx: ctx(Services::default()),
            title,
            _window: window,
        }
    }

    impl Live {
        async fn call(&self, mut input: Value) -> String {
            if input.get("window").is_none() && input.get("ref").is_none() {
                input["window"] = self.title.clone().into();
            }
            let output = self.tool.call(input.clone(), &self.ctx).await;
            let said = format!("{:?}", output.content);
            assert!(!output.is_error, "{input}: {said}");
            said
        }

        /// The ref on the line of `elements` that names the control.
        async fn refs(&self, names: &[&str]) -> Vec<String> {
            let output = self
                .tool
                .call(json!({ "action": "elements", "window": self.title }), &self.ctx)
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

        async fn shows(&self, part: &str) {
            let state = self.home.path().join("state.txt");
            until(part, || {
                std::fs::read_to_string(&state)
                    .is_ok_and(|text| text.contains(part))
                    .then_some(())
            })
            .await;
        }
    }

    /// Reads only: nothing is sent to the window.
    #[tokio::test]
    #[ignore = "opens a window and downloads the real driver"]
    async fn live_password_query_finds_the_drivers_elements() {
        let before = front();
        let live = live_window(true).await;
        live.refs(&["press"]).await;
        assert_eq!(front(), before, "the window took the foreground");
        let apps = &live.tool.safety.apps;
        let found = apps.find(&json!(live.title)).unwrap();
        let read = WindowRead {
            pid: found.pid,
            window: u64::from(found.id),
            elements: true,
            picture: None,
        };
        let state = live.tool.cua.window_state(&read, &live.ctx.cancel).await.unwrap();
        let mut answers = Vec::new();
        for element in state.elements {
            let wanted = scope::Wanted {
                control: element.role.clone(),
                frame: element.frame,
                automation_id: element.automation_id.clone(),
            };
            let answer = apps.is_password(found.id, &wanted);
            println!(
                "{} {:?} id={:?} driver={:?} ours={answer:?}",
                element.role, element.label, element.automation_id, element.password
            );
            answers.push((element.automation_id, answer));
        }
        let of = |id: &str| answers.iter().find(|a| a.0 == id).map(|a| a.1.clone());
        assert_eq!(of("name"), Some(Ok(false)));
        assert_eq!(of("rich"), Some(Ok(false)));
        assert_eq!(of("doc"), Some(Ok(false)));
        assert_eq!(of("secret"), Some(Ok(true)));
        assert_eq!(apps.shows_password(found.id), Ok(true));
        live.tool.cua.shutdown().await;
        drop(live);

        let plain = live_window(false).await;
        let apps = &plain.tool.safety.apps;
        let found = apps.find(&json!(plain.title)).unwrap();
        assert_eq!(apps.shows_password(found.id), Ok(false));
    }

    /// Sends background input to its own window. The mouse must be left alone while it runs.
    #[tokio::test]
    #[ignore = "sends input to its own window: ask the user first"]
    async fn live_background_actions_leave_the_pointer_and_the_foreground() {
        let live = live_window(false).await;
        let names = ["press", "name", "doc", "rich", "list"];
        let [press, name, doc, _, list] = <[String; 5]>::try_from(live.refs(&names).await).unwrap();
        let untouched = (pointer(), front());
        let check = |after: &str| {
            assert_eq!((pointer(), front()), untouched, "after {after}");
        };

        println!("{}", live.call(json!({ "action": "click", "ref": press })).await);
        live.shows("clicks=1;").await;
        check("click by ref");

        let typed = json!({ "action": "type", "ref": name, "text": "abc" });
        println!("{}", live.call(typed).await);
        live.shows("name=abc;").await;
        check("type");

        let set = json!({ "action": "set", "ref": name, "text": "xyz" });
        println!("{}", live.call(set).await);
        live.shows("name=xyz;").await;
        check("set");

        let key = json!({ "action": "key", "ref": name, "keys": "End" });
        println!("{}", live.call(key).await);
        let more = json!({ "action": "key", "window": live.title, "keys": "1" });
        println!("{}", live.call(more).await);
        live.shows("name=xyz1;").await;
        check("key");

        // The driver does not say whether a document is a password field; we ask.
        let typed = json!({ "action": "type", "ref": doc, "text": "rich" });
        println!("{}", live.call(typed).await);
        live.shows("doc=rich;").await;
        check("type into a document");

        println!(
            "{}",
            live.call(json!({ "action": "scroll", "ref": list, "dy": 3 }))
                .await
        );
        until("the list scrolled", || {
            let state = std::fs::read_to_string(live.home.path().join("state.txt")).ok()?;
            (!state.contains("top=0;")).then_some(())
        })
        .await;
        check("scroll");

        live.call(json!({ "action": "capture" })).await;
        let map = live.tool.state.captures().find(None, None).unwrap().mapping;
        // A point of the window's client area as a pixel of the capture.
        let found = live.tool.safety.apps.find(&json!(live.title)).unwrap();
        let read = WindowRead {
            pid: found.pid,
            window: u64::from(found.id),
            elements: true,
            picture: None,
        };
        let state = live.tool.cua.window_state(&read, &live.ctx.cancel).await.unwrap();
        // Read again, so the capture still stands: a tree read keeps the picture's scale.
        let rich_frame = state
            .elements
            .iter()
            .find(|e| e.automation_id == "rich")
            .and_then(|e| e.frame)
            .unwrap();
        // The panel starts 210 logical pixels below the top of the rich text box, which is 80 high.
        let unit = f64::from(rich_frame.3) / 80.0;
        let pixel = |dx: f64, dy: f64| {
            let x = f64::from(rich_frame.0) + dx * unit;
            let y = f64::from(rich_frame.1) + dy * unit;
            [
                (x - f64::from(map.origin.0)) * f64::from(map.shown.0) / f64::from(map.extent.0),
                (y - f64::from(map.origin.1)) * f64::from(map.shown.1) / f64::from(map.extent.1),
            ]
        };
        let drag = json!({ "action": "drag", "from": pixel(20.0, 240.0), "to": pixel(200.0, 280.0) });
        println!("{}", live.call(drag).await);
        live.shows("drag=dragged;").await;
        check("drag");

        let [px, py] = pixel(20.0, 240.0);
        println!(
            "{}",
            live.call(json!({ "action": "click", "x": px, "y": py })).await
        );
        check("click by pixel");
        live.tool.cua.shutdown().await;
    }
}
