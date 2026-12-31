use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use azazel_agent::agent::{ABORTED_TEXT, CONTINUE_TEXT, INTERRUPTED_TEXT, TURN_LIMIT_TEXT, UNFINISHED_TEXT};
use azazel_agent::{
    Access, Agent, AgentCmd, AgentConfig, AgentEvent, AgentHandle, AgentHooks, AgentInfo, AllowAll,
    ArtifactSink, CategoryKind, CompactionSettings, ContextEntry, Deferral, Gate, GateDecision, Limits,
    NoHooks, Recovery, Resume, Services, Timeout, Tool, ToolCtx, ToolOutput, ToolPolicy, ToolSettings,
    TranscriptSink, UserInput,
};
use azazel_ai::testing::{MockProvider, MockStep};
use azazel_ai::{
    AiError, AssistantMeta, Block, Catalog, Message, ModelOverride, ModelSpec, Request, RetryPolicy, Role,
    Router, StopReason, StreamEvent, Usage, WireApi,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

// ---------------------------------------------------------------- test tools

struct WriteFile(PathBuf);

#[async_trait]
impl Tool for WriteFile {
    fn name(&self) -> &str {
        "write"
    }
    fn description(&self) -> &str {
        "write a file"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Write
    }
    fn subjects(&self, input: &Value) -> Vec<String> {
        vec![input["path"].as_str().unwrap_or_default().to_string()]
    }
    async fn call(&self, input: Value, _: &ToolCtx) -> ToolOutput {
        let path = self.0.join(input["path"].as_str().unwrap_or_default());
        match std::fs::write(&path, input["content"].as_str().unwrap_or_default()) {
            Ok(()) => ToolOutput::text("written"),
            Err(e) => ToolOutput::error(e.to_string()),
        }
    }
}

struct ReadFile(PathBuf);

#[async_trait]
impl Tool for ReadFile {
    fn name(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "read a file"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Read
    }
    fn subjects(&self, input: &Value) -> Vec<String> {
        vec![input["path"].as_str().unwrap_or_default().to_string()]
    }
    fn replay_safe(&self, _: &Value) -> bool {
        true
    }
    fn repeatable(&self, _: &Value) -> bool {
        true
    }
    async fn call(&self, input: Value, _: &ToolCtx) -> ToolOutput {
        match std::fs::read_to_string(self.0.join(input["path"].as_str().unwrap_or_default())) {
            Ok(text) => ToolOutput::text(text),
            Err(e) => ToolOutput::error(e.to_string()),
        }
    }
}

/// Sleeps `ms` (stopping early on cancellation), reports progress, returns `bytes` bytes of text.
struct Slow {
    name: &'static str,
    access: Access,
    ms: u64,
    bytes: usize,
}

#[async_trait]
impl Tool for Slow {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "sleep"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        self.access
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    async fn call(&self, _: Value, ctx: &ToolCtx) -> ToolOutput {
        ctx.update.send("working");
        tokio::select! {
            _ = ctx.cancel.cancelled() => ToolOutput::error("tool saw the cancel"),
            _ = tokio::time::sleep(Duration::from_millis(self.ms)) => ToolOutput::text("x".repeat(self.bytes)),
        }
    }
}

/// Fails with `failure` the first `failures` times it is called, then answers.
struct Flaky {
    name: &'static str,
    idempotent: bool,
    failures: usize,
    failure: &'static str,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl Tool for Flaky {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "fails at first"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Net
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    fn policy(&self, _: &Value) -> ToolPolicy {
        ToolPolicy {
            idempotent: self.idempotent,
            timeout: Timeout::Configured,
        }
    }
    async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if call < self.failures {
            ToolOutput::error(self.failure)
        } else {
            ToolOutput::text("fine")
        }
    }
}

/// Never answers.
struct Hung;

#[async_trait]
impl Tool for Hung {
    fn name(&self) -> &str {
        "hung"
    }
    fn description(&self) -> &str {
        "never returns"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Net
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    fn policy(&self, _: &Value) -> ToolPolicy {
        ToolPolicy {
            idempotent: false,
            timeout: Timeout::Configured,
        }
    }
    async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        std::future::pending().await
    }
}

fn tool_settings() -> ToolSettings {
    ToolSettings {
        cache_reads: true,
        retries: 2,
        call_timeout: Some(Duration::from_millis(100)),
        backoff: Duration::from_millis(1),
    }
}

struct Boom;

#[async_trait]
impl Tool for Boom {
    fn name(&self) -> &str {
        "boom"
    }
    fn description(&self) -> &str {
        "panics"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Exec
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        panic!("tool bug")
    }
}

// ---------------------------------------------------------------- recording seams

#[derive(Default)]
struct Recorder {
    messages: Mutex<Vec<Message>>,
    edits: Mutex<Vec<(String, String)>>,
    compactions: Mutex<Vec<(String, String, u64)>>,
    spills: Mutex<Vec<(String, usize)>>,
    /// What was recorded of the runs, in order.
    journal: Mutex<Vec<String>>,
    /// The requests handed over to be kept.
    kept: Mutex<Vec<(u32, Option<String>)>>,
}

impl TranscriptSink for Recorder {
    fn request(&self, record: Arc<azazel_agent::RequestRecord>) {
        self.kept.lock().unwrap().push((record.seq, record.model.clone()));
    }
    fn message(&self, message: &Message) -> String {
        let mut messages = self.messages.lock().unwrap();
        messages.push(message.clone());
        format!("m{}", messages.len())
    }
    fn context_edit(&self, target: &str, replacement: &str) {
        self.edits
            .lock()
            .unwrap()
            .push((target.to_string(), replacement.to_string()));
    }
    fn compaction(&self, summary: &str, first_kept: &str, tokens_before: u64) -> String {
        self.compactions
            .lock()
            .unwrap()
            .push((summary.to_string(), first_kept.to_string(), tokens_before));
        "compaction-1".to_string()
    }
    fn run_started(&self, request_id: Option<&str>) -> String {
        let mut journal = self.journal.lock().unwrap();
        let run = format!(
            "run-{}",
            journal.iter().filter(|line| line.starts_with("start")).count() + 1
        );
        journal.push(format!("start {run} {}", request_id.unwrap_or("-")));
        run
    }
    fn request_started(&self, model: &str, _via: Option<&str>) {
        self.journal.lock().unwrap().push(format!("request {model}"));
    }
    fn tool_started(&self, call_id: &str, name: &str, input: &Value, repairs: &[String]) {
        let mut line = format!("tool {call_id} {name} {input}");
        for repair in repairs {
            line.push_str(&format!(" [{repair}]"));
        }
        self.journal.lock().unwrap().push(line);
    }
    fn run_ended(&self, run_id: &str, stop: &str) {
        self.journal.lock().unwrap().push(format!("end {run_id} {stop}"));
    }
}

impl ArtifactSink for Recorder {
    fn spill(&self, call_id: &str, text: &str) -> Option<String> {
        self.spills
            .lock()
            .unwrap()
            .push((call_id.to_string(), text.len()));
        Some(format!("artifact://{call_id}"))
    }
}

// ---------------------------------------------------------------- harness

struct Setup {
    tools: Vec<Arc<dyn Tool>>,
    gate: Arc<dyn Gate>,
    hooks: Arc<dyn AgentHooks>,
    limits: Limits,
    compaction: CompactionSettings,
    context_window: u64,
    initial: Vec<ContextEntry>,
    roles: BTreeMap<String, Vec<ModelSpec>>,
    settings: Option<ToolSettings>,
    /// The mock provider is used through a subscription login.
    login: bool,
    /// `[tools] defer`, and whether the provider searches for tools itself.
    deferral: Option<(Deferral, bool)>,
    /// `cache.warming` keeps the prompt cache alive while the session idles.
    warmed: bool,
    /// Results lose "hunter2hunter2" (a `[tools] redact_output` stand-in).
    redact: bool,
    shaper: Option<Arc<dyn azazel_agent::ResultShaper>>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            tools: Vec::new(),
            gate: Arc::new(AllowAll),
            hooks: Arc::new(NoHooks),
            limits: Limits::default(),
            compaction: CompactionSettings::default(),
            context_window: 128_000,
            initial: Vec::new(),
            roles: BTreeMap::new(),
            settings: None,
            login: false,
            deferral: None,
            warmed: false,
            redact: false,
            shaper: None,
        }
    }
}

struct Session {
    mock: Arc<MockProvider>,
    agent: AgentHandle,
    events: mpsc::UnboundedReceiver<AgentEvent>,
    recorder: Arc<Recorder>,
}

fn start(setup: Setup) -> Session {
    let mock = Arc::new(MockProvider::new());
    let mut catalog = Catalog::default();
    let window = ModelOverride {
        context_window: Some(setup.context_window),
        ..ModelOverride::default()
    };
    catalog.apply_overrides(&BTreeMap::from([
        ("mock/a".to_string(), window.clone()),
        ("mock/b".to_string(), window.clone()),
        ("mock/s".to_string(), window),
    ]));
    let policy = RetryPolicy {
        max_attempts: 3,
        cooldown: Duration::from_secs(300),
        base_delay: Duration::from_millis(1),
        max_jitter: Duration::ZERO,
        transient_attempts: 5,
        max_stalls: 3,
    };
    let login = setup.login;
    let router = Arc::new(
        Router::new(vec![mock.clone()], catalog, setup.roles, policy).with_logins(Arc::new(move |_| login)),
    );
    let recorder = Arc::new(Recorder::default());
    let services = Arc::new(Services::new());
    if let Some(settings) = setup.settings {
        services.insert(Arc::new(settings));
    }
    if setup.redact {
        services.insert(Arc::new(azazel_agent::OutputRedactor::new(|text| {
            std::borrow::Cow::Owned(text.replace("hunter2hunter2", "[redacted:password]"))
        })));
    }
    if let Some(shaper) = setup.shaper {
        services.insert(Arc::new(azazel_agent::Shaper(shaper)));
    }
    if setup.warmed {
        services.insert(Arc::new(azazel_agent::CacheKeptWarm(Duration::from_secs(1800))));
    }
    if let Some((deferral, searching)) = setup.deferral {
        services.insert(Arc::new(deferral));
        mock.set_searches_tools(searching);
    }
    let agent = Agent::spawn(AgentConfig {
        info: AgentInfo {
            id: "lead".into(),
            def: "lead".into(),
            parent: None,
            depth: 0,
            session_id: "s1".into(),
        },
        system: vec![azazel_ai::SystemPart {
            text: "You are a test agent.".into(),
            name: String::new(),
            cache_boundary: true,
        }],
        tools: Arc::new(setup.tools),
        chain: vec!["mock/a".parse().unwrap()],
        thinking: None,
        router,
        gate: setup.gate,
        bus: setup.hooks,
        services,
        cwd: std::env::temp_dir(),
        initial_messages: setup.initial,
        sink: recorder.clone(),
        artifacts: Some(recorder.clone()),
        limits: setup.limits,
        compaction: setup.compaction,
    });
    let events = agent.subscribe();
    Session {
        mock,
        agent,
        events,
        recorder,
    }
}

impl Session {
    /// Events up to and including the next `Idle` / `Failed`.
    async fn until_terminal(&mut self) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), self.events.recv())
                .await
                .expect("agent went quiet")
                .expect("agent dropped its event stream");
            let terminal = event.is_terminal();
            seen.push(event);
            if terminal {
                return seen;
            }
        }
    }

    async fn run(&mut self, prompt: &str) -> Vec<AgentEvent> {
        assert!(self.agent.prompt(UserInput::text(prompt)));
        self.until_terminal().await
    }

    async fn wait_for(&mut self, what: impl Fn(&AgentEvent) -> bool) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), self.events.recv())
                .await
                .expect("agent went quiet")
                .expect("agent dropped its event stream");
            if what(&event) {
                return;
            }
        }
    }
}

fn kinds(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|e| !matches!(e, AgentEvent::Stream(_)))
        .map(|e| {
            let value = serde_json::to_value(e).unwrap();
            match e {
                AgentEvent::TurnStart { turn } => format!("turn_start {turn}"),
                _ => value["type"].as_str().unwrap().to_string(),
            }
        })
        .collect()
}

fn tool_outputs(events: &[AgentEvent]) -> Vec<(String, bool, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolEnd { call_id, output, .. } => {
                Some((call_id.clone(), output.is_error, output.text_content()))
            }
            _ => None,
        })
        .collect()
}

fn last_user_text(request: &Request) -> String {
    request
        .messages
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .map(Message::text)
        .unwrap_or_default()
}

fn result_texts(request: &Request) -> Vec<String> {
    request
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            Block::ToolResult { content, .. } => Some(
                content
                    .iter()
                    .map(|c| match c {
                        Block::Text { text } => text.clone(),
                        _ => String::new(),
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

fn slow(name: &'static str, access: Access, ms: u64, bytes: usize) -> Arc<dyn Tool> {
    Arc::new(Slow {
        name,
        access,
        ms,
        bytes,
    })
}

// ---------------------------------------------------------------- tests

/// Holds the first `write` call at the gate until released, so the test can act mid-batch.
struct HoldWrite {
    entered: mpsc::UnboundedSender<()>,
    release: Arc<Notify>,
}

#[async_trait]
impl Gate for HoldWrite {
    async fn before(&self, _: &AgentInfo, tool: &dyn Tool, _: &str, _: &Value) -> GateDecision {
        if tool.name() == "write" {
            let _ = self.entered.send(());
            self.release.notified().await;
        }
        GateDecision::Allow { input: None }
    }
    async fn after(&self, _: &AgentInfo, _: &dyn Tool, _: &str, _: &mut ToolOutput) {}
}

/// Sends the agent a message as its first turn ends, too late for the agent to look at its commands
/// before it builds the next request.
#[derive(Default)]
struct LastMoment {
    agent: std::sync::OnceLock<AgentHandle>,
    sent: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl AgentHooks for LastMoment {
    async fn turn_end(&self, _: &AgentInfo) {
        if !self.sent.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let agent = self.agent.get().unwrap();
            assert!(agent.send(AgentCmd::Append(UserInput::text("the port is 7"))));
        }
    }
}

#[tokio::test]
async fn what_is_appended_as_a_turn_ends_is_in_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let hooks = Arc::new(LastMoment::default());
    let mut session = start(Setup {
        tools: vec![Arc::new(ReadFile(dir.path().into()))],
        hooks: hooks.clone(),
        ..Setup::default()
    });
    assert!(hooks.agent.set(session.agent.clone()).is_ok());
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "read", json!({"path": "x.txt"}))]),
    );
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;

    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 2);
    assert_eq!(last_user_text(&requests[1]), "the port is 7");
}

#[tokio::test]
async fn write_then_read_then_answer_with_a_steer_during_the_tool_batch() {
    let dir = tempfile::tempdir().unwrap();
    let (entered, mut entered_rx) = mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    let mut session = start(Setup {
        tools: vec![
            Arc::new(WriteFile(dir.path().into())),
            Arc::new(ReadFile(dir.path().into())),
        ],
        gate: Arc::new(HoldWrite {
            entered,
            release: release.clone(),
        }),
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools(
            "",
            &[("c1", "write", json!({"path": "out.txt", "content": "hello"}))],
        ),
    );
    session.mock.push(
        "a",
        MockStep::tools("", &[("c2", "read", json!({"path": "out.txt"}))]),
    );
    session.mock.push("a", MockStep::text("done"));

    assert!(session.agent.prompt(UserInput::text("go")));
    entered_rx.recv().await.unwrap();
    assert!(session.agent.steer(UserInput::text("also keep it short")));
    release.notify_one();
    let events = session.until_terminal().await;

    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "hello"
    );
    assert_eq!(
        kinds(&events),
        [
            "agent_start",
            "turn_start 1",
            "message_start",
            "message_end",
            "tool_start",
            "tool_end",
            "turn_end",
            "turn_start 2",
            "message_start",
            "message_end",
            "tool_start",
            "tool_end",
            "turn_end",
            "turn_start 3",
            "message_start",
            "message_end",
            "turn_end",
            "idle",
        ]
    );
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    assert_eq!(
        tool_outputs(&events),
        [
            ("c1".to_string(), false, "written".to_string()),
            ("c2".to_string(), false, "hello".to_string())
        ]
    );

    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 3);
    assert_eq!(last_user_text(&requests[0]), "go");
    // The steer lands after the first tool batch and before the second request.
    let second: Vec<Role> = requests[1].messages.iter().map(|m| m.role).collect();
    assert_eq!(second, [Role::User, Role::Assistant, Role::Tool, Role::User]);
    assert_eq!(last_user_text(&requests[1]), "also keep it short");
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["write", "read"]
    );
    // Everything the agent said and saw went to the transcript, in order.
    let recorded: Vec<Role> = session
        .recorder
        .messages
        .lock()
        .unwrap()
        .iter()
        .map(|m| m.role)
        .collect();
    assert_eq!(
        recorded,
        [
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant
        ]
    );
}

#[tokio::test]
async fn abort_cancels_the_running_tool_and_records_an_aborted_result() {
    let mut session = start(Setup {
        tools: vec![slow("wait", Access::Exec, 60_000, 1)],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "wait", json!({})), ("c2", "wait", json!({}))]),
    );
    session.mock.push("a", MockStep::text("after"));

    let started = Instant::now();
    assert!(session.agent.prompt(UserInput::text("go")));
    session
        .wait_for(|e| matches!(e, AgentEvent::ToolUpdate { text, .. } if text == "working"))
        .await;
    assert!(session.agent.abort());
    let events = session.until_terminal().await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Aborted
        })
    ));
    // The running call and the one that never started both end as aborted.
    assert_eq!(
        tool_outputs(&events),
        [
            ("c1".to_string(), true, ABORTED_TEXT.to_string()),
            ("c2".to_string(), true, ABORTED_TEXT.to_string())
        ]
    );

    session.run("continue").await;
    let requests = session.mock.requests_for("a");
    assert_eq!(result_texts(&requests[1]), [ABORTED_TEXT, ABORTED_TEXT]);
    assert_eq!(last_user_text(&requests[1]), "continue");
}

#[tokio::test]
async fn an_aborted_tool_run_is_continued_with_a_note_after_its_results() {
    let mut session = start(Setup {
        tools: vec![slow("wait", Access::Exec, 60_000, 1)],
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "wait", json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    assert!(session.agent.prompt(UserInput::text("go")));
    session
        .wait_for(|e| matches!(e, AgentEvent::ToolUpdate { text, .. } if text == "working"))
        .await;
    assert!(session.agent.abort());
    session.until_terminal().await;

    assert!(session.agent.send(AgentCmd::Continue {
        request_id: Some("req".into()),
        aborted: true,
    }));
    session.until_terminal().await;
    let requests = session.mock.requests_for("a");
    assert_eq!(result_texts(&requests[1]), [ABORTED_TEXT]);
    assert_eq!(last_user_text(&requests[1]), CONTINUE_TEXT);
    // A run of its own, under the name of the prompt, and each run has one end.
    let journal = session.recorder.journal.lock().unwrap().clone();
    let runs: Vec<&str> = journal
        .iter()
        .filter(|line| line.starts_with("start") || line.starts_with("end"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        runs,
        [
            "start run-1 -",
            "end run-1 aborted",
            "start run-2 req",
            "end run-2 stop"
        ]
    );
}

#[tokio::test]
async fn a_reply_aborted_while_it_streamed_is_kept_and_gone_on_from() {
    let mut session = start(Setup::default());
    // What a provider sends when its request is cancelled half-way through a reply.
    let partial = Message::assistant(
        vec![Block::text("half a sent")],
        AssistantMeta {
            provider: "mock".into(),
            model: "a".into(),
            api: WireApi::OpenAiChat,
            usage: Usage::default(),
            stop: StopReason::Error,
            response_id: None,
            duration_ms: 0,
            sources: Vec::new(),
            phases: Vec::new(),
        },
    );
    session.mock.push(
        "a",
        MockStep {
            events: vec![
                StreamEvent::Start,
                StreamEvent::Error {
                    error: AiError::Aborted,
                    partial: Some(partial),
                },
            ],
            ..MockStep::default()
        },
    );
    session.mock.push("a", MockStep::text("ence."));
    session.run("go").await;

    assert!(session.agent.send(AgentCmd::Continue {
        request_id: None,
        aborted: true,
    }));
    session.until_terminal().await;
    let request = &session.mock.requests_for("a")[1];
    let said: Vec<(Role, String)> = request
        .messages
        .iter()
        .map(|message| (message.role, message.text()))
        .collect();
    assert_eq!(
        said,
        [
            (Role::User, "go".to_string()),
            (Role::Assistant, "half a sent".to_string()),
            (Role::User, CONTINUE_TEXT.to_string()),
        ]
    );
}

#[tokio::test]
async fn a_stopped_reply_keeps_neither_its_calls_nor_what_follows_its_last_words() {
    let thought = |text: &str| Block::Thinking {
        text: text.into(),
        signature: Some("sig".into()),
        redacted: false,
    };
    let stopped = |content: Vec<Block>| {
        let mut partial = asking(&[]);
        partial.content = content;
        MockStep {
            events: vec![
                StreamEvent::Start,
                StreamEvent::Error {
                    error: AiError::Aborted,
                    partial: Some(partial),
                },
            ],
            ..MockStep::default()
        }
    };
    let call = Block::ToolCall {
        id: "c1".into(),
        name: "write".into(),
        input: json!({}),
        signature: None,
    };
    let mut session = start(Setup::default());
    session.mock.push(
        "a",
        stopped(vec![thought("one"), Block::text("said"), thought("two"), call]),
    );
    session.mock.push("a", stopped(vec![thought("only thought")]));
    session.mock.push("a", MockStep::text("ok"));
    session.run("go").await;
    session.run("again").await;
    session.run("more").await;

    let kept: Vec<Vec<Block>> = session.mock.requests_for("a")[2]
        .messages
        .iter()
        .filter(|message| message.role != Role::User)
        .map(|message| message.content.clone())
        .collect();
    assert_eq!(kept, [vec![thought("one"), Block::text("said")]]);
}

#[tokio::test]
async fn continuing_adds_a_note_only_when_the_conversation_alone_would_not_go_on() {
    let go = || Message::user("go");
    let call = || asking(&[("c1", "write", json!({"path": "a.txt", "content": "x"}))]);
    let done = || Message::tool(vec![Block::tool_result("c1", "written", false)]);
    let reply = || {
        let mut message = asking(&[]);
        message.content = vec![Block::text("half a sent")];
        message
    };
    // What the conversation holds, whether the run was stopped, and whether a note follows.
    for (before, aborted, noted) in [
        // Cut off in the middle of a reply.
        (vec![go(), reply()], true, true),
        // Stopped before anything came back, or the request failed: sent again as it was.
        (vec![go()], true, false),
        (vec![go()], false, false),
        // The request after the results failed.
        (vec![go(), call(), done()], false, false),
        // A call with no result is answered, not run.
        (vec![go(), call()], true, true),
    ] {
        let mut session = start(Setup {
            initial: entries(before.clone()),
            ..Setup::default()
        });
        session.mock.push("a", MockStep::text("ok"));
        assert!(session.agent.send(AgentCmd::Continue {
            request_id: None,
            aborted,
        }));
        session.until_terminal().await;
        let request = &session.mock.requests_for("a")[0];
        assert_ne!(request.messages.last().unwrap().role, Role::Assistant);
        assert_eq!(last_user_text(request) == CONTINUE_TEXT, noted, "{before:?}");
        if before.len() == 2 && before[1].tool_calls().count() == 1 {
            assert_eq!(result_texts(request), [UNFINISHED_TEXT]);
        }
    }
}

#[tokio::test]
async fn read_only_calls_run_concurrently_and_others_in_order() {
    let mut session = start(Setup {
        tools: vec![
            slow("peek", Access::Read, 300, 1),
            slow("poke", Access::Exec, 300, 1),
        ],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "peek", json!({})), ("c2", "peek", json!({}))]),
    );
    session.mock.push(
        "a",
        MockStep::tools("", &[("c3", "peek", json!({})), ("c4", "poke", json!({}))]),
    );
    session.mock.push("a", MockStep::text("done"));

    assert!(session.agent.prompt(UserInput::text("go")));
    let mut batch_start = Instant::now();
    let mut batches = Vec::new();
    let mut ends = 0;
    loop {
        let event = session.events.recv().await.unwrap();
        match &event {
            AgentEvent::TurnStart { .. } => batch_start = Instant::now(),
            AgentEvent::ToolEnd { .. } => {
                ends += 1;
                if ends % 2 == 0 {
                    batches.push(batch_start.elapsed());
                }
            }
            _ => {}
        }
        if event.is_terminal() {
            break;
        }
    }
    assert!(
        batches[0] < Duration::from_millis(550),
        "two reads should overlap: {:?}",
        batches[0]
    );
    assert!(
        batches[1] >= Duration::from_millis(600),
        "a mixed batch runs in order: {:?}",
        batches[1]
    );
}

struct Policy;

#[async_trait]
impl Gate for Policy {
    async fn before(&self, _: &AgentInfo, tool: &dyn Tool, _: &str, input: &Value) -> GateDecision {
        match tool.name() {
            "write" => GateDecision::Deny {
                reason: "writes are not allowed here".to_string(),
            },
            "read" if input["path"] == "secret.txt" => GateDecision::Allow {
                input: Some(json!({"path": "public.txt"})),
            },
            _ => GateDecision::Allow { input: None },
        }
    }
    async fn after(&self, _: &AgentInfo, tool: &dyn Tool, _: &str, output: &mut ToolOutput) {
        if tool.name() == "read" {
            output.content.push(Block::text("(checked)"));
        }
    }
}

#[tokio::test]
async fn gate_can_deny_rewrite_input_and_amend_output() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("public.txt"), "public").unwrap();
    std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
    let mut session = start(Setup {
        tools: vec![
            Arc::new(WriteFile(dir.path().into())),
            Arc::new(ReadFile(dir.path().into())),
        ],
        gate: Arc::new(Policy),
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools(
            "",
            &[
                ("c1", "write", json!({"path": "new.txt", "content": "x"})),
                ("c2", "read", json!({"path": "secret.txt"})),
            ],
        ),
    );
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;

    assert_eq!(
        tool_outputs(&events),
        [
            ("c1".to_string(), true, "writes are not allowed here".to_string()),
            ("c2".to_string(), false, "public\n(checked)".to_string())
        ]
    );
    assert!(!dir.path().join("new.txt").exists());
    assert_eq!(
        result_texts(&session.mock.requests_for("a")[1]),
        ["writes are not allowed here", "public(checked)"]
    );
}

#[tokio::test]
async fn bad_calls_become_error_results_and_the_agent_carries_on() {
    let mut session = start(Setup {
        tools: vec![Arc::new(Boom)],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools(
            "",
            &[
                ("c1", "missing", json!({})),
                ("c2", "boom", json!({"_invalid_json": "{oops"})),
                ("c3", "boom", json!({})),
            ],
        ),
    );
    session.mock.push("a", MockStep::text("recovered"));
    let events = session.run("go").await;

    let outputs = tool_outputs(&events);
    assert_eq!(
        outputs[0],
        ("c1".to_string(), true, "unknown tool `missing`".to_string())
    );
    assert!(
        outputs[1].1 && outputs[1].2.contains("not valid JSON"),
        "{outputs:?}"
    );
    assert_eq!(
        outputs[2],
        ("c3".to_string(), true, "tool `boom` panicked".to_string())
    );
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
}

/// Answers with the input it got, so a test sees what the call ran with.
struct Echo {
    name: &'static str,
    schema: Value,
}

#[async_trait]
impl Tool for Echo {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "echo"
    }
    fn schema(&self) -> Value {
        self.schema.clone()
    }
    fn access(&self, _: &Value) -> Access {
        Access::Read
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    async fn call(&self, input: Value, _: &ToolCtx) -> ToolOutput {
        ToolOutput::text(input.to_string())
    }
}

#[tokio::test]
async fn input_that_does_not_fit_the_schema_is_refused_with_the_expected_fields() {
    let echo = Echo {
        name: "echo",
        schema: json!({
            "type": "object",
            "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}},
            "required": ["path"]
        }),
    };
    let mut session = start(Setup {
        tools: vec![Arc::new(echo)],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools(
            "",
            &[
                ("c1", "echo", json!({"limit": 3})),
                ("c2", "echo", json!({"path": ["a"]})),
                ("c3", "echo", json!({"_invalid_json": "{\"path\": \"a"})),
            ],
        ),
    );
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    let outputs = tool_outputs(&events);
    assert_eq!(
        outputs[0].2,
        "`echo`: required field `path` is missing. Expected fields: path (string, required), limit (integer)"
    );
    assert!(
        outputs[1]
            .2
            .starts_with("`echo`: `path` must be string, not an array."),
        "{outputs:?}"
    );
    assert!(
        outputs[2]
            .2
            .contains("`echo`: the arguments were not valid JSON (often cut off")
            && outputs[2].2.contains("split large content"),
        "{outputs:?}"
    );
    assert!(outputs.iter().all(|o| o.1));
}

#[tokio::test]
async fn malformed_calls_are_mended_before_they_run_and_the_result_says_how() {
    let shell = Echo {
        name: "shell",
        schema: json!({
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "timeout": {"type": "integer"},
                "background": {"type": "boolean"}
            },
            "required": ["command"]
        }),
    };
    let edit = Echo {
        name: "edit",
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "edits": {"type": "array", "items": {"type": "object"}}
            },
            "required": ["path", "edits"],
            "additionalProperties": false
        }),
    };
    let read = Echo {
        name: "read",
        schema: json!({
            "type": "object",
            "properties": {"path": {"type": "string"}, "offset": {"type": "integer"}},
            "required": ["path"]
        }),
    };
    let mut session = start(Setup {
        tools: vec![Arc::new(shell), Arc::new(edit), Arc::new(read)],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools(
            "",
            &[
                (
                    "c1",
                    "bash",
                    json!({"command": "make", "timeout": "20", "background": "false"}),
                ),
                (
                    "c2",
                    "str_replace",
                    json!({"path": "a.rs", "edits": "[{\"old\": \"a\", \"new\": \"b\"}]", "dry_run": true}),
                ),
                ("c3", "Read", json!({"path": "a.rs", "offset": null})),
                ("c4", "read", json!({"path": "a.rs", "offset": 3})),
            ],
        ),
    );
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;

    let outputs = tool_outputs(&events);
    let ran: Vec<Value> = outputs
        .iter()
        .map(|(_, _, text)| serde_json::from_str(text.lines().next().unwrap()).unwrap())
        .collect();
    assert_eq!(
        ran[0],
        json!({"command": "make", "timeout": 20, "background": false})
    );
    assert_eq!(
        ran[1],
        json!({"path": "a.rs", "edits": [{"old": "a", "new": "b"}]})
    );
    assert_eq!(ran[2], json!({"path": "a.rs"}));
    let notes: Vec<Option<&str>> = outputs.iter().map(|(_, _, text)| text.lines().nth(1)).collect();
    assert_eq!(
        notes[0],
        Some(
            "note: called as `bash`; the tool is `shell`; `timeout` was a number in a string, read as a number; \
             `background` was `false` in a string, read as a boolean"
        )
    );
    assert!(
        notes[1]
            .unwrap()
            .starts_with("note: called as `str_replace`; the tool is `edit`; ")
    );
    assert!(
        notes[1]
            .unwrap()
            .contains("`dry_run` is not a field of this tool, dropped")
    );
    assert_eq!(
        notes[2],
        Some("note: called as `Read`; the tool is `read`; `offset` was null, left out")
    );
    // A call that was right gets no note.
    assert_eq!(notes[3], None);

    // The cards are of the real tools, and the model sees the note in the result.
    let started: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolStart { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(started, ["shell", "edit", "read", "read"]);
    let sent = session.mock.requests_for("a");
    assert!(result_texts(&sent[1])[0].ends_with("the tool is `shell`; `timeout` was a number in a string, read as a number; `background` was `false` in a string, read as a boolean"));

    // The session records what was mended with the call.
    let journal = session.recorder.journal.lock().unwrap().clone();
    assert!(
        journal.contains(&r#"tool c3 read {"path":"a.rs"} [called as `Read`; the tool is `read`] [`offset` was null, left out]"#.to_string()),
        "{journal:?}"
    );
    assert!(journal.contains(&r#"tool c4 read {"path":"a.rs","offset":3}"#.to_string()));
}

#[tokio::test]
async fn oversized_results_are_cut_and_spilled() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 10_000)],
        limits: Limits {
            max_turns: None,
            max_result_bytes: 1000,
            stop_hook_retries: 3,
        },
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "shell", json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;

    assert_eq!(
        *session.recorder.spills.lock().unwrap(),
        [("s1-c1".to_string(), 10_000)]
    );
    let results = result_texts(&session.mock.requests_for("a")[1]);
    assert_eq!(
        results[0],
        format!(
            "{}
[bytes 401-9400 of 10000 cut; full output saved to artifact://s1-c1 (one long line; `read` returns it whole)]
{}",
            "x".repeat(400),
            "x".repeat(600)
        )
    );
}

fn big_rounds(session: &Session, rounds: usize) {
    for i in 0..rounds {
        let id = format!("c{}", i + 1);
        session
            .mock
            .push("a", MockStep::tools("", &[(id.as_str(), "shell", json!({}))]));
    }
}

#[tokio::test]
async fn old_tool_results_are_elided_once_the_context_passes_the_micro_threshold() {
    // 1600-byte results are ~400 tokens each; the window is 2000, so eliding starts above 1000.
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 100,
            keep_recent_tokens: 300,
            keep_tool_results: 1,
            micro_threshold: 0.5,
            micro_min_savings: 0.0,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    big_rounds(&session, 3);
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compaction { .. })));

    let note = "[result elided: 1600 bytes; re-run the tool if needed]";
    let requests = session.mock.requests_for("a");
    assert_eq!(
        result_texts(&requests[2]),
        ["x".repeat(1600), "x".repeat(1600)],
        "below the threshold"
    );
    assert_eq!(
        result_texts(&requests[3]),
        [note.to_string(), note.to_string(), "x".repeat(1600)]
    );
    // The two edits were recorded against the transcript ids of the first two tool messages.
    assert_eq!(
        *session.recorder.edits.lock().unwrap(),
        [
            ("m3".to_string(), note.to_string()),
            ("m5".to_string(), note.to_string())
        ]
    );
}

/// Runs `rounds` tool calls and an answer, waits `pause`, sends a second prompt, and counts the
/// results elided in the request that prompt caused. The thresholds never fire on their own.
async fn elided_after_pause(rounds: usize, pause: Duration) -> usize {
    elided_after_cache_pause(rounds, pause, None, false).await
}

/// As `elided_after_pause`; the first response reports a cache lifetime of `first_ttl` seconds
/// and the later ones none, and `warmed` says the cache is kept warm while the session idles.
async fn elided_after_cache_pause(
    rounds: usize,
    pause: Duration,
    first_ttl: Option<u64>,
    warmed: bool,
) -> usize {
    let mut session = start(Setup {
        warmed,
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 100_000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 100,
            keep_recent_tokens: 300,
            keep_tool_results: 1,
            micro_threshold: 1.0,
            micro_min_savings: 0.9,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    for i in 0..rounds {
        let id = format!("c{}", i + 1);
        let mut step = MockStep::tools("", &[(id.as_str(), "shell", json!({}))]);
        if let Some(ttl) = first_ttl.filter(|_| i == 0) {
            step = step.with_usage(Usage {
                cache_ttl_secs: Some(ttl),
                ..Usage::default()
            });
        }
        session.mock.push("a", step);
    }
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    tokio::time::advance(pause).await;
    session.mock.push("a", MockStep::text("again"));
    session.run("more").await;
    let requests = session.mock.requests_for("a");
    result_texts(requests.last().unwrap())
        .iter()
        .filter(|text| text.starts_with("[result elided"))
        .count()
}

#[tokio::test(start_paused = true)]
async fn old_results_are_elided_when_the_prompt_cache_has_expired() {
    // Three results of 400 tokens in a 100k window: far below the savings gate and the threshold.
    assert_eq!(elided_after_pause(3, Duration::from_secs(301)).await, 2);
}

#[tokio::test(start_paused = true)]
async fn old_results_are_kept_while_the_prompt_cache_is_warm() {
    assert_eq!(elided_after_pause(3, Duration::from_secs(299)).await, 0);
}

#[tokio::test(start_paused = true)]
async fn a_cache_lifetime_once_reported_is_kept_when_later_responses_report_none() {
    // The first response says 1 h; the answers after it say nothing, which is not 5 minutes.
    assert_eq!(
        elided_after_cache_pause(3, Duration::from_secs(600), Some(3600), false).await,
        0
    );
    assert_eq!(
        elided_after_cache_pause(3, Duration::from_secs(3601), Some(3600), false).await,
        2
    );
}

#[tokio::test(start_paused = true)]
async fn a_cache_kept_warm_is_not_taken_for_expired_after_a_pause() {
    assert_eq!(
        elided_after_cache_pause(3, Duration::from_secs(1200), None, true).await,
        0
    );
}

#[tokio::test(start_paused = true)]
async fn a_warmer_that_has_stopped_leaves_the_cache_to_expire() {
    // Warm for 30 minutes, then one more lifetime (5 minutes) from the last ping.
    assert_eq!(
        elided_after_cache_pause(3, Duration::from_secs(1800 + 299), None, true).await,
        0
    );
    assert_eq!(
        elided_after_cache_pause(3, Duration::from_secs(1800 + 301), None, true).await,
        2
    );
}

#[tokio::test(start_paused = true)]
async fn an_expired_cache_with_nothing_to_elide_changes_nothing() {
    assert_eq!(elided_after_pause(1, Duration::from_secs(3600)).await, 0);
}

/// How often a request did not start with the messages of the one before it: each time, the
/// provider's prompt cache misses and the whole conversation is written to it again.
async fn history_rewrites(micro_min_savings: f64) -> usize {
    // 1600-byte results are ~400 tokens; eliding starts above 3000 of a 10000-token window. The
    // conversation before them (~3500 tokens) keeps the context above that line, as in a long
    // session, where eliding never brings it back below.
    let mut session = start(Setup {
        initial: vec![ContextEntry {
            id: "i0".to_string(),
            message: Message::user("y".repeat(14_000)),
            summary: false,
        }],
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 10_000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 100,
            keep_recent_tokens: 300,
            keep_tool_results: 1,
            micro_threshold: 0.3,
            micro_min_savings,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    big_rounds(&session, 20);
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compaction { .. })));
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 21);
    let elided = result_texts(requests.last().unwrap())
        .iter()
        .filter(|text| text.starts_with("[result elided"))
        .count();
    assert!(elided >= 5, "old results are still elided: {elided}");
    requests
        .windows(2)
        .filter(|pair| !pair[1].messages.starts_with(&pair[0].messages))
        .count()
}

#[tokio::test]
async fn eliding_old_results_rewrites_cached_history_in_batches_not_every_turn() {
    // One result per turn, as before the batching: nearly every request breaks the cache.
    let every_turn = history_rewrites(0.0).await;
    assert!(every_turn >= 15, "{every_turn}");
    // In batches of 20% of the window (five results): a few rewrites in twenty requests.
    let batched = history_rewrites(0.2).await;
    assert!(batched <= 3, "{batched}");
}

/// The tools of the first request as `(name, deferred)`, and its system prompt, with `[tools] defer`
/// naming `browser` and `mcp__*`, on a provider that searches for tools itself or not.
async fn offered_with(searching: bool) -> (Vec<(String, bool)>, String) {
    let mut session = start(Setup {
        tools: vec![
            slow("read", Access::Read, 0, 10),
            slow("browser", Access::Read, 0, 10),
            slow("mcp__srv__thing", Access::Read, 0, 10),
        ],
        deferral: Some((Deferral(vec!["browser".into(), "mcp__*".into()]), searching)),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    let request = session.mock.requests_for("a").remove(0);
    let tools = request.tools.iter().map(|t| (t.name.clone(), t.defer)).collect();
    let system = request
        .system
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (tools, system)
}

#[tokio::test]
async fn seldom_used_tools_are_deferred_only_where_the_provider_searches_for_them() {
    let (tools, system) = offered_with(true).await;
    let mut deferred: Vec<_> = tools
        .iter()
        .filter(|(_, d)| *d)
        .map(|(n, _)| n.as_str())
        .collect();
    deferred.sort_unstable();
    assert_eq!(deferred, vec!["browser", "mcp__srv__thing"], "{tools:?}");
    assert_eq!(tools.len(), 3);
    // The model is told what it can search for.
    assert!(system.contains("browser, mcp__srv__thing"), "{system}");

    // Elsewhere every tool is sent in full and the prompt says nothing of a search.
    let (tools, system) = offered_with(false).await;
    assert!(tools.iter().all(|(_, d)| !d), "{tools:?}");
    assert_eq!(tools.len(), 3);
    assert!(!system.contains("tool search"), "{system}");
}

#[tokio::test]
async fn a_deferred_tool_the_model_found_can_be_called() {
    let mut session = start(Setup {
        tools: vec![
            slow("read", Access::Read, 0, 10),
            slow("browser", Access::Read, 0, 10),
        ],
        deferral: Some((Deferral(vec!["browser".into()]), true)),
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "browser", json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    let second = session.mock.requests_for("a").remove(1);
    let result = second
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            Block::ToolResult { is_error, .. } => Some(*is_error),
            _ => None,
        });
    assert_eq!(result, Some(false), "{:?}", second.messages);
}

/// Whether four rounds of ~400-token results in a 100k window are summarised, on a login or not,
/// when a login's context is kept to 2000 tokens.
async fn summarised_with(login: bool) -> bool {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 100_000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 500,
            keep_recent_tokens: 500,
            keep_tool_results: 100,
            micro_threshold: 1.0,
            micro_min_savings: 0.0,
            login_max_tokens: 2000,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        login,
        ..Setup::default()
    });
    big_rounds(&session, 4);
    session.mock.push("a", MockStep::text("## Goal\nship it"));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    events.iter().any(|e| matches!(e, AgentEvent::Compaction { .. }))
}

#[tokio::test]
async fn a_subscription_login_summarises_long_before_the_model_window_is_full() {
    assert!(summarised_with(true).await);
    // Paid by the token, the same context is far from the model's window.
    assert!(!summarised_with(false).await);
}

#[tokio::test]
async fn full_compaction_summarises_the_old_span_and_keeps_the_recent_tail() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 500,
            keep_recent_tokens: 500,
            keep_tool_results: 100,
            micro_threshold: 1.0,
            micro_min_savings: 0.0,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    big_rounds(&session, 4);
    session.mock.push("a", MockStep::text("## Goal\nship it"));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;

    let (before, after) = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::Compaction {
                tokens_before,
                tokens_after,
            } => Some((*tokens_before, *tokens_after)),
            _ => None,
        })
        .expect("a compaction event");
    assert!(before > 1500 && after < before, "{before} -> {after}");

    let requests = session.mock.requests_for("a");
    // Request 5 is the summariser: fixed headings in the system prompt, no tools, the old span inside.
    let summariser = &requests[4];
    // The summary is asked for with an explicit output limit, no more than the reserve.
    assert_eq!(summariser.max_output, Some(500));
    assert!(summariser.tools.is_empty());
    assert!(summariser.system[0].text.contains("## Work state"));
    assert!(
        summariser.messages[0]
            .text()
            .starts_with("<conversation>\nUser: go\n\nAssistant called shell")
    );
    // Transcript ids: m1 user, m2/m3 round 1, m4/m5 round 2, m6/m7 round 3, m8/m9 round 4.
    // Keeping ~500 tokens covers rounds 3-4; the cut backs up from tool m7 to its assistant m6.
    assert_eq!(
        *session.recorder.compactions.lock().unwrap(),
        [(
            "## Goal\nship it\n\nYour last messages from the summarised part, word for word:\n<user-message>\ngo\n</user-message>".to_string(),
            "m6".to_string(),
            before
        )]
    );
    let resumed = &requests[5];
    assert!(
        resumed.messages[0]
            .text()
            .starts_with("Summary of the conversation so far:\n\n## Goal\nship it"),
        "{}",
        resumed.messages[0].text()
    );
    assert_eq!(
        resumed.messages.iter().map(|m| m.role).collect::<Vec<_>>(),
        [
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
            Role::Tool
        ]
    );
    assert_eq!(session.agent.status().requests, 6);
}

#[tokio::test]
async fn with_the_recall_tool_elided_results_and_summaries_name_the_entries_that_hold_the_originals() {
    // The same shape as the elision test, with a tool of the recall tool's name on offer.
    let mut session = start(Setup {
        tools: vec![
            slow("shell", Access::Read, 0, 1600),
            slow("session_recall", Access::Read, 0, 1),
        ],
        context_window: 2000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 100,
            keep_recent_tokens: 300,
            keep_tool_results: 1,
            micro_threshold: 0.5,
            micro_min_savings: 0.0,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    big_rounds(&session, 3);
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    let requests = session.mock.requests_for("a");
    assert_eq!(
        result_texts(&requests[3]),
        [
            "[result elided: 1600 bytes; session_recall expand=m3]".to_string(),
            "[result elided: 1600 bytes; session_recall expand=m5]".to_string(),
            "x".repeat(1600)
        ]
    );
    assert_eq!(
        *session.recorder.edits.lock().unwrap(),
        [
            (
                "m3".to_string(),
                "[result elided: 1600 bytes; session_recall expand=m3]".to_string()
            ),
            (
                "m5".to_string(),
                "[result elided: 1600 bytes; session_recall expand=m5]".to_string()
            )
        ]
    );

    // A full compaction: the span is labelled with entry ids for the summariser, and the stored
    // summary ends by naming the newest entry it covers.
    let mut session = start(Setup {
        tools: vec![
            slow("shell", Access::Read, 0, 1600),
            slow("session_recall", Access::Read, 0, 1),
        ],
        context_window: 2000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 500,
            keep_recent_tokens: 500,
            keep_tool_results: 100,
            micro_threshold: 1.0,
            micro_min_savings: 0.0,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    big_rounds(&session, 4);
    session.mock.push("a", MockStep::text("## Goal\nship it [m3]\n"));
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    let requests = session.mock.requests_for("a");
    let summariser = &requests[4];
    assert!(
        summariser.messages[0].text().starts_with(
            "<conversation>\nUser [m1]: go\n\nAssistant called shell [m2]: {}\n\nTool result [m3]: xxx"
        ),
        "{}",
        summariser.messages[0].text()
    );
    let compactions = session.recorder.compactions.lock().unwrap().clone();
    let (summary, first_kept, _) = &compactions[0];
    assert_eq!(first_kept, "m6");
    let (text, note) = summary.split_once("\n\n[").expect("a note after the summary");
    assert!(text.starts_with("## Goal\nship it [m3]"), "{text}");
    assert!(text.ends_with("<user-message>\ngo\n</user-message>"), "{text}");
    // m5 is the last entry before the cut.
    assert!(
        note.contains("up to entry m5") && note.contains("session_recall"),
        "{note}"
    );
    assert!(
        requests[5].messages[0]
            .text()
            .starts_with(&format!("Summary of the conversation so far:\n\n{summary}")),
        "{}",
        requests[5].messages[0].text()
    );
}

#[tokio::test]
async fn the_last_request_is_kept_as_sent_and_sized_by_what_the_provider_counted() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 400)],
        ..Setup::default()
    });
    assert!(session.agent.last_request().is_none());
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "shell", json!({}))]));
    session.mock.push(
        "a",
        MockStep::text("done").with_usage(Usage {
            input: 300,
            cache_read: 500,
            cache_write: 200,
            output: 40,
            ..Usage::default()
        }),
    );
    session.run("go").await;

    let record = session.agent.last_request().expect("a request was sent");
    let sent = session.mock.requests_for("a");
    assert_eq!(record.seq, 2);
    assert_eq!(*record.request, sent[1]);
    // Each request is handed over to be kept once, when it has been answered.
    let answered = Some("mock/a".to_string());
    assert_eq!(
        *session.recorder.kept.lock().unwrap(),
        [(1, answered.clone()), (2, answered)]
    );
    assert_eq!(record.model.as_deref(), Some("mock/a"));
    assert_eq!(record.window, 128_000);
    // Cached input counts as input; output does not.
    assert_eq!(record.reported, Some(1000));
    let report = record.report();
    assert_eq!(report.tokens, 1000);
    assert_eq!(report.categories.iter().map(|c| c.tokens).sum::<u64>(), 1000);
    let result = report
        .categories
        .iter()
        .position(|c| c.kind == CategoryKind::ToolResults)
        .expect("the tool result is counted");
    assert_eq!(report.categories[result].estimate, 100);
    assert_eq!(
        record.text(result).as_deref(),
        Some(format!("--- message 3: result of shell (c1) ---\n{}", "x".repeat(400)).as_str())
    );

    // The next request replaces it; until it is answered nothing is reported for it.
    session
        .mock
        .push("a", MockStep::text("again").delayed(Duration::from_millis(300)));
    assert!(session.agent.prompt(UserInput::text("more")));
    session
        .wait_for(|event| matches!(event, AgentEvent::MessageStart))
        .await;
    let pending = session.agent.last_request().unwrap();
    assert_eq!((pending.seq, pending.reported), (3, None));
    assert_eq!(pending.model, None);
    session.until_terminal().await;
}

fn history() -> Vec<ContextEntry> {
    let reply = |text: &str| {
        let mut message = Message::user(text);
        message.role = Role::Assistant;
        message
    };
    [
        Message::user("first task"),
        reply("did it"),
        Message::user("second task"),
        reply("did that too"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, message)| ContextEntry {
        id: format!("h{i}"),
        message,
        summary: false,
    })
    .collect()
}

#[tokio::test]
async fn context_overflow_forces_one_compaction_then_fails_if_it_overflows_again() {
    let mut session = start(Setup {
        initial: history(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(AiError::ContextOverflow));
    session.mock.push("a", MockStep::text("## Goal\nboth tasks done"));
    session.mock.push("a", MockStep::text("third done"));
    let events = session.run("third task").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    let retried = &session.mock.requests_for("a")[2];
    assert!(retried.messages[0].text().contains("both tasks done"));
    assert_eq!(last_user_text(retried), "third task");

    let mut session = start(Setup {
        initial: history(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(AiError::ContextOverflow));
    session.mock.push("a", MockStep::text("## Goal\nsummary"));
    session.mock.push("a", MockStep::fail(AiError::ContextOverflow));
    let events = session.run("third task").await;
    match events.last() {
        Some(AgentEvent::Failed { error }) => assert!(error.contains("context window"), "{error}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_overflow_whose_summary_fails_drops_turns_and_retries_once() {
    let mut session = start(Setup {
        initial: history(),
        compaction: CompactionSettings {
            keep_recent_tokens: 1,
            ..CompactionSettings::default()
        },
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(AiError::ContextOverflow));
    session
        .mock
        .push("a", MockStep::fail(AiError::InvalidRequest("no summary".into())));
    session.mock.push("a", MockStep::text("third done"));
    let events = session.run("third task").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    let retried = &session.mock.requests_for("a")[2];
    let first = retried.messages[0].text();
    assert!(
        first.contains("were dropped because no summary could be made"),
        "{first}"
    );
    assert!(!first.contains("  "), "{first}");
    assert_eq!(last_user_text(retried), "third task");
}

fn paused(text: &str) -> MockStep {
    let mut step = cut_off(text);
    if let Some(StreamEvent::Done { message }) = step.events.first_mut()
        && let Some(meta) = &mut message.meta
    {
        meta.stop = StopReason::Pause;
        meta.usage.output = 10;
    }
    step
}

#[tokio::test]
async fn a_paused_reply_is_sent_back_until_the_model_is_done_or_it_pauses_too_often() {
    let mut session = start(Setup::default());
    session.mock.push("a", paused("part one"));
    session.mock.push("a", MockStep::text("part two"));
    let events = session.run("go").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    let requests = session.mock.requests_for("a");
    let last = requests[1].messages.last().unwrap();
    assert_eq!((last.role, last.text().as_str()), (Role::Assistant, "part one"));
    assert_eq!(last.meta.as_ref().unwrap().usage.output, 10);
    // What `-p` prints and an agent reports is both parts, not only the last.
    let mut carried = String::new();
    let answers: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::MessageEnd { message, .. } => Some(message.answer_text(&mut carried)),
            _ => None,
        })
        .collect();
    assert_eq!(answers, ["part one", "part onepart two"]);

    for _ in 0..=azazel_ai::MAX_PAUSES {
        session.mock.push("a", paused("still"));
    }
    let events = session.run("again").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Pause
        })
    ));
}

fn cut_off(text: &str) -> MockStep {
    let meta = azazel_ai::AssistantMeta {
        provider: "mock".into(),
        model: "a".into(),
        api: azazel_ai::WireApi::OpenAiChat,
        usage: Usage::default(),
        stop: StopReason::Length,
        response_id: None,
        duration_ms: 0,
        sources: Vec::new(),
        phases: Vec::new(),
    };
    MockStep {
        events: vec![StreamEvent::Done {
            message: Message::assistant(vec![Block::text(text)], meta),
        }],
        ..MockStep::default()
    }
}

#[tokio::test]
async fn a_cut_off_summary_is_taken_after_an_overflow_but_not_by_auto_compaction() {
    let mut session = start(Setup {
        initial: history(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(AiError::ContextOverflow));
    session.mock.push(
        "a",
        cut_off(
            "## Goal
half a summary",
        ),
    );
    session.mock.push("a", MockStep::text("third done"));
    let events = session.run("third task").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    assert!(
        session.mock.requests_for("a")[2].messages[0]
            .text()
            .contains("half a summary")
    );
}

#[tokio::test]
async fn auto_compaction_rejects_a_summary_cut_off_at_the_output_limit() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: 500,
            keep_recent_tokens: 500,
            keep_tool_results: 100,
            micro_threshold: 1.0,
            micro_min_savings: 0.0,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    });
    big_rounds(&session, 4);
    session.mock.push(
        "a",
        cut_off(
            "## Goal
half a summary",
        ),
    );
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compaction { .. })));
    assert!(session.recorder.compactions.lock().unwrap().is_empty());
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
}

#[tokio::test]
async fn turn_limit_asks_for_a_final_report_without_tools() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 4)],
        limits: Limits {
            max_turns: Some(1),
            ..Limits::default()
        },
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "shell", json!({}))]));
    session.mock.push("a", MockStep::text("final report"));
    let events = session.run("go").await;

    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].tools.len(), 1);
    assert!(requests[1].tools.is_empty());
    assert_eq!(last_user_text(&requests[1]), TURN_LIMIT_TEXT);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
}

#[tokio::test]
async fn a_repeated_read_is_answered_with_a_note_until_the_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "line one\n".repeat(50)).unwrap();
    let mut session = start(Setup {
        tools: vec![
            Arc::new(ReadFile(dir.path().to_path_buf())),
            Arc::new(WriteFile(dir.path().to_path_buf())),
        ],
        settings: Some(tool_settings()),
        ..Setup::default()
    });
    let read = |id: &'static str| MockStep::tools("", &[(id, "read", json!({"path": "a.txt"}))]);
    session.mock.push("a", read("c1"));
    session.mock.push("a", read("c2"));
    session.mock.push(
        "a",
        MockStep::tools(
            "",
            &[(
                "c3",
                "write",
                json!({"path": "a.txt", "content": "changed\n".repeat(50)}),
            )],
        ),
    );
    session.mock.push("a", read("c4"));
    session.mock.push("a", read("c5"));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;

    let results: Vec<String> = tool_outputs(&events)
        .into_iter()
        .map(|(_, _, text)| text)
        .collect();
    assert_eq!(results.len(), 5);
    assert!(results[0].contains("line one"));
    assert!(
        results[1].starts_with("(unchanged since your identical `read` call"),
        "{}",
        results[1]
    );
    assert!(
        results[1].len() < results[0].len() / 4,
        "the note is far smaller than the file"
    );
    assert_eq!(results[2], "written");
    assert!(
        results[3].contains("changed"),
        "a write in between gives the new content in full"
    );
    assert!(results[4].starts_with("(unchanged"), "{}", results[4]);
}

#[tokio::test]
async fn reads_are_not_cached_when_the_setting_is_off() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "line one\n".repeat(50)).unwrap();
    let mut session = start(Setup {
        tools: vec![Arc::new(ReadFile(dir.path().to_path_buf()))],
        settings: Some(ToolSettings {
            cache_reads: false,
            ..tool_settings()
        }),
        ..Setup::default()
    });
    for id in ["c1", "c2"] {
        session.mock.push(
            "a",
            MockStep::tools("", &[(id, "read", json!({"path": "a.txt"}))]),
        );
    }
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    let results = tool_outputs(&events);
    assert_eq!(results[0].2, results[1].2);
}

#[tokio::test]
async fn an_idempotent_call_is_retried_after_a_transient_error_and_says_so() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut session = start(Setup {
        tools: vec![Arc::new(Flaky {
            name: "fetch",
            idempotent: true,
            failures: 1,
            failure: "https://example.test returned HTTP 503",
            calls: calls.clone(),
        })],
        settings: Some(tool_settings()),
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "fetch", json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    let results = tool_outputs(&events);
    assert!(!results[0].1);
    assert!(
        results[0].2.contains("fine") && results[0].2.contains("after 1 retry"),
        "{}",
        results[0].2
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_call_that_is_not_idempotent_or_fails_for_good_is_never_retried() {
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let bad = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut session = start(Setup {
        tools: vec![
            Arc::new(Flaky {
                name: "post",
                idempotent: false,
                failures: 5,
                failure: "HTTP 503",
                calls: writes.clone(),
            }),
            Arc::new(Flaky {
                name: "fetch",
                idempotent: true,
                failures: 5,
                failure: "https://example.test returned HTTP 404",
                calls: bad.clone(),
            }),
        ],
        settings: Some(tool_settings()),
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "post", json!({})), ("c2", "fetch", json!({}))]),
    );
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(bad.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_hung_tool_hits_its_time_limit_and_escape_still_cancels_at_once() {
    let mut session = start(Setup {
        tools: vec![Arc::new(Hung)],
        settings: Some(tool_settings()),
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "hung", json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    let results = tool_outputs(&events);
    assert!(results[0].1);
    assert!(results[0].2.contains("timed out"), "{}", results[0].2);

    let mut session = start(Setup {
        tools: vec![Arc::new(Hung)],
        settings: Some(ToolSettings {
            call_timeout: Some(Duration::from_secs(600)),
            ..tool_settings()
        }),
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "hung", json!({}))]));
    assert!(session.agent.prompt(UserInput::text("go")));
    session
        .wait_for(|event| matches!(event, AgentEvent::ToolStart { .. }))
        .await;
    let started = Instant::now();
    session.agent.abort();
    let events = session.until_terminal().await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        tool_outputs(&events)
            .iter()
            .any(|(_, _, text)| text == ABORTED_TEXT)
    );
}

#[tokio::test]
async fn an_agent_with_a_turn_limit_is_warned_in_its_last_two_turns() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 4)],
        limits: Limits {
            max_turns: Some(3),
            ..Limits::default()
        },
        ..Setup::default()
    });
    for id in ["c1", "c2", "c3"] {
        session
            .mock
            .push("a", MockStep::tools("", &[(id, "shell", json!({}))]));
    }
    session.mock.push("a", MockStep::text("final report"));
    session.run("go").await;

    let notes: Vec<String> = session
        .mock
        .requests_for("a")
        .iter()
        .map(|request| request.tail_text().unwrap_or_default())
        .collect();
    assert_eq!(notes.len(), 4);
    assert!(notes[0].is_empty());
    assert!(notes[1].contains("2 turns left: finish the task and report what is done and what is not"));
    assert!(notes[2].contains("1 turn left"));
    assert!(
        notes[3].is_empty(),
        "the final report is asked for without a warning"
    );
}

#[derive(Default)]
struct Hooks {
    stop_calls: Mutex<Vec<bool>>,
    /// Per answered request: how many messages it carried, the chain it went to, the reply.
    answered: Mutex<Vec<(usize, String, String)>>,
}

#[async_trait]
impl AgentHooks for Hooks {
    async fn before_request(&self, _: &AgentInfo, request: &mut Request) {
        request.tools.retain(|t| t.name != "write");
        request.tail.push(azazel_ai::SystemPart {
            text: "NOTE".into(),
            name: "note".into(),
            cache_boundary: false,
        });
    }
    fn response(&self, _: &AgentInfo, request: &Arc<Request>, chain: &[ModelSpec], message: &Message) {
        let chain = chain
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        self.answered
            .lock()
            .unwrap()
            .push((request.messages.len(), chain, message.text()));
    }
    async fn stop(&self, _: &AgentInfo, stop_hook_active: bool) -> Option<String> {
        self.stop_calls.lock().unwrap().push(stop_hook_active);
        (!stop_hook_active).then(|| "run the tests first".to_string())
    }
}

#[tokio::test]
async fn stop_hook_keeps_the_agent_going_and_withdrawn_tools_cannot_be_called() {
    let dir = tempfile::tempdir().unwrap();
    let hooks = Arc::new(Hooks::default());
    let mut session = start(Setup {
        tools: vec![
            Arc::new(WriteFile(dir.path().into())),
            Arc::new(ReadFile(dir.path().into())),
        ],
        hooks: hooks.clone(),
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "write", json!({"path": "x.txt", "content": "x"}))]),
    );
    session.mock.push("a", MockStep::text("done"));
    session.mock.push("a", MockStep::text("tests pass, really done"));
    let events = session.run("go").await;

    assert_eq!(
        tool_outputs(&events)[0],
        ("c1".to_string(), true, "unknown tool `write`".to_string())
    );
    assert!(!dir.path().join("x.txt").exists());
    let requests = session.mock.requests_for("a");
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["read"]
    );
    assert_eq!(
        last_user_text(&requests[2]),
        "<stop-hook>\nrun the tests first\n</stop-hook>"
    );
    assert_eq!(*hooks.stop_calls.lock().unwrap(), [false, true]);
    // A note a hook adds for one request is sent with it and never becomes part of the
    // conversation; each answer is reported with the request it answers.
    for request in &requests {
        assert_eq!(request.tail.len(), 1);
        assert!(request.messages.iter().all(|m| !m.text().contains("NOTE")));
    }
    let answered = |messages: usize, reply: &str| (messages, "mock/a".to_string(), reply.to_string());
    assert_eq!(
        *hooks.answered.lock().unwrap(),
        [
            answered(1, ""),
            answered(3, "done"),
            answered(5, "tests pass, really done")
        ]
    );
    assert_eq!(kinds(&events).iter().filter(|k| *k == "idle").count(), 1);
}

/// Counts the runs reported as begun and as over.
#[derive(Default)]
struct RunMarks {
    started: std::sync::atomic::AtomicU32,
    ended: std::sync::atomic::AtomicU32,
}

impl RunMarks {
    fn count(&self) -> (u32, u32) {
        let order = std::sync::atomic::Ordering::SeqCst;
        (self.started.load(order), self.ended.load(order))
    }
}

#[async_trait]
impl AgentHooks for RunMarks {
    fn run_start(&self, _: &AgentInfo) {
        self.started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn run_end(&self, _: &AgentInfo) {
        self.ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_run_is_reported_begun_and_over_when_it_finishes_and_when_it_fails() {
    let hooks = Arc::new(RunMarks::default());
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    assert_eq!(hooks.count(), (1, 1));
    // A second prompt to the same agent, as when a sub-agent is woken again. The script is
    // exhausted: the request fails at once, and no `stop` is called for the run.
    let events = session.run("again").await;
    assert!(
        kinds(&events).iter().any(|kind| kind == "failed"),
        "{:?}",
        kinds(&events)
    );
    assert_eq!(hooks.count(), (2, 2));
}

/// Lets one turn start, then refuses the next ones, like a spending limit that is reached.
#[derive(Default)]
struct Budget {
    turns: std::sync::atomic::AtomicU32,
}

#[async_trait]
impl AgentHooks for Budget {
    async fn turn_start(&self, _: &AgentInfo) -> Result<(), String> {
        match self.turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => Ok(()),
            _ => Err("the cost limit is reached".to_string()),
        }
    }
}

#[tokio::test]
async fn a_turn_start_hook_can_end_the_run_before_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = start(Setup {
        tools: vec![Arc::new(ReadFile(dir.path().into()))],
        hooks: Arc::new(Budget::default()),
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "read", json!({"path": "x.txt"}))]),
    );
    session.mock.push("a", MockStep::text("never asked"));
    let events = session.run("go").await;

    assert_eq!(session.mock.requests_for("a").len(), 1);
    assert!(
        matches!(events.last(), Some(AgentEvent::Failed { error }) if error == "the cost limit is reached"),
        "{events:?}"
    );
}

/// Answers a request that failed for lack of allowance with what it was given, in turn, and
/// keeps what it was asked about.
struct Allowance {
    answers: Mutex<Vec<Recovery>>,
    asked: Mutex<Vec<(Vec<ModelSpec>, AiError)>>,
}

impl Allowance {
    fn answering(answers: Vec<Recovery>) -> Arc<Allowance> {
        Arc::new(Allowance {
            answers: Mutex::new(answers),
            asked: Mutex::default(),
        })
    }
}

#[async_trait]
impl AgentHooks for Allowance {
    async fn out_of_allowance(
        &self,
        _: &AgentInfo,
        chain: &[ModelSpec],
        error: &AiError,
        _: &tokio_util::sync::CancellationToken,
    ) -> Recovery {
        self.asked.lock().unwrap().push((chain.to_vec(), error.clone()));
        let mut answers = self.answers.lock().unwrap();
        match answers.is_empty() {
            true => Recovery::Fail,
            false => answers.remove(0),
        }
    }
}

fn used_up() -> AiError {
    AiError::Quota {
        resets_at: None,
        message: "the weekly limit is used up".into(),
    }
}

#[tokio::test]
async fn a_request_refused_for_lack_of_allowance_goes_again_when_the_allowance_is_back() {
    let hooks = Allowance::answering(vec![Recovery::Retry]);
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(used_up()));
    session.mock.push("a", MockStep::text("here again"));
    let events = session.run("go").await;

    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::Idle {
                stop: StopReason::Stop
            })
        ),
        "{events:?}"
    );
    // The same request went out twice, in one turn, and the refusal left no trace in the
    // conversation.
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].messages, requests[1].messages);
    assert_eq!(
        kinds(&events)
            .iter()
            .filter(|kind| kind.starts_with("turn_start"))
            .count(),
        1
    );
    let asked = hooks.asked.lock().unwrap().clone();
    assert_eq!(asked, [(vec!["mock/a".parse().unwrap()], used_up())]);

    // Without an answer the failure stands, as before.
    session.mock.push("a", MockStep::fail(used_up()));
    let events = session.run("again").await;
    assert!(
        matches!(events.last(), Some(AgentEvent::Failed { error }) if error.contains("the weekly limit is used up")),
        "{events:?}"
    );
    assert_eq!(hooks.asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_request_refused_for_lack_of_allowance_can_go_on_with_other_models() {
    let other: Vec<ModelSpec> = vec!["mock/b".parse().unwrap()];
    let hooks = Allowance::answering(vec![Recovery::Model(other.clone())]);
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(used_up()));
    session.mock.push("b", MockStep::text("the other one answers"));
    session.mock.push("b", MockStep::text("and stays"));
    let events = session.run("go").await;
    assert!(
        matches!(events.last(), Some(AgentEvent::Idle { .. })),
        "{events:?}"
    );
    assert_eq!(session.mock.requests_for("b").len(), 1);
    // The agent is on the other models from here on: the next prompt does not ask the one
    // that ran out.
    assert_eq!(session.agent.status().chain, other);
    session.run("more").await;
    assert_eq!(session.mock.requests_for("a").len(), 1);
    assert_eq!(session.mock.requests_for("b").len(), 2);
    // Other failures are not asked about.
    session
        .mock
        .push("b", MockStep::fail(AiError::Auth("no key".into())));
    session.run("and more").await;
    assert_eq!(hooks.asked.lock().unwrap().len(), 1);
}

/// Offered only to the models of one provider model id, as `edit` and `apply_patch` are to
/// their families.
struct ForModel {
    name: &'static str,
    model: &'static str,
}

#[async_trait]
impl Tool for ForModel {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "for one model"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Read
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    fn offered_to(&self, model: &azazel_ai::ModelRef) -> bool {
        model.model == self.model
    }
    async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        ToolOutput::text("done")
    }
}

#[tokio::test]
async fn the_retry_on_other_models_carries_the_tools_of_those_models() {
    let other: Vec<ModelSpec> = vec!["mock/b".parse().unwrap()];
    let hooks = Allowance::answering(vec![Recovery::Model(other)]);
    let mut session = start(Setup {
        hooks,
        tools: vec![
            Arc::new(ForModel {
                name: "edit",
                model: "a",
            }),
            Arc::new(ForModel {
                name: "apply_patch",
                model: "b",
            }),
        ],
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(used_up()));
    session.mock.push("b", MockStep::text("answered"));
    session.run("go").await;

    let names = |request: &Request| request.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let first = session.mock.requests_for("a");
    let second = session.mock.requests_for("b");
    assert_eq!((first.len(), second.len()), (1, 1));
    assert_eq!(names(&first[0]), ["edit"]);
    assert_eq!(names(&second[0]), ["apply_patch"]);
}

#[tokio::test]
async fn a_stream_that_fails_part_way_is_discarded_and_retried() {
    let mut session = start(Setup::default());
    session.mock.push(
        "a",
        MockStep {
            events: vec![
                StreamEvent::Start,
                StreamEvent::TextDelta {
                    index: 0,
                    delta: "par".into(),
                },
                StreamEvent::Error {
                    error: AiError::Overloaded,
                    partial: None,
                },
            ],
            ..MockStep::default()
        },
    );
    session.mock.push("a", MockStep::text("complete"));
    let events = session.run("go").await;

    assert_eq!(
        kinds(&events),
        [
            "agent_start",
            "turn_start 1",
            "message_start",
            "retry",
            "message_start",
            "message_end",
            "turn_end",
            "idle"
        ]
    );
    let finals: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageEnd { message, .. } => Some(message.text()),
            _ => None,
        })
        .collect();
    assert_eq!(finals, ["complete"]);
    // The discarded partial never reached the transcript.
    assert_eq!(session.recorder.messages.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_reply_that_stalls_is_dropped_and_the_retry_says_how_long_the_model_was_silent() {
    let mut session = start(Setup::default());
    let stalled = |secs: u64| StreamEvent::Error {
        error: AiError::Stalled { secs },
        partial: None,
    };
    // Silent from the start, then silent after half a reply, then the reply.
    session.mock.push(
        "a",
        MockStep {
            events: vec![stalled(20)],
            ..MockStep::default()
        },
    );
    session.mock.push(
        "a",
        MockStep {
            events: vec![
                StreamEvent::Start,
                StreamEvent::TextDelta {
                    index: 0,
                    delta: "half of".into(),
                },
                stalled(120),
            ],
            ..MockStep::default()
        },
    );
    session.mock.push("a", MockStep::text("the whole reply"));
    let events = session.run("go").await;

    assert_eq!(
        kinds(&events),
        [
            "agent_start",
            "turn_start 1",
            "retry",
            "message_start",
            "retry",
            "message_start",
            "message_end",
            "turn_end",
            "idle"
        ]
    );
    let retries: Vec<(u32, Option<u64>)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Retry {
                attempt,
                stalled_secs,
                ..
            } => Some((*attempt, *stalled_secs)),
            _ => None,
        })
        .collect();
    assert_eq!(retries, [(1, Some(20)), (2, Some(120))]);
    // The model was asked the same thing three times and never saw its half reply; only the
    // prompt and the whole reply were recorded.
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].messages, requests[2].messages);
    let recorded = session.recorder.messages.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[1].text(), "the whole reply");
}

#[tokio::test]
async fn a_retry_says_how_many_attempts_there_are_how_long_it_waits_and_why() {
    let mut session = start(Setup::default());
    session.mock.push("a", MockStep::fail(AiError::Overloaded));
    session.mock.push("a", MockStep::text("through"));
    let events = session.run("go").await;

    // attempt, max_attempts, delay_ms, error
    type Retry = (u32, Option<u32>, Option<u64>, Option<String>);
    let retries: Vec<Retry> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Retry {
                attempt,
                max_attempts,
                delay_ms,
                error,
                ..
            } => Some((*attempt, *max_attempts, *delay_ms, error.clone())),
            _ => None,
        })
        .collect();
    // An overload is transient: the policy of `start` asks the model 5 times in all and waits 1 ms
    // before the first retry.
    assert_eq!(
        retries,
        [(1, Some(5), Some(1), Some("provider overloaded".to_string()))]
    );
    assert_eq!(session.mock.requests_for("a").len(), 2);
}

/// Holds every `wait` call until released, so a test can act while the agent works.
struct Hold {
    entered: mpsc::UnboundedSender<()>,
    release: Arc<Notify>,
}

#[async_trait]
impl Gate for Hold {
    async fn before(&self, _: &AgentInfo, tool: &dyn Tool, _: &str, _: &Value) -> GateDecision {
        if tool.name() == "wait" {
            let _ = self.entered.send(());
            self.release.notified().await;
        }
        GateDecision::Allow { input: None }
    }
    async fn after(&self, _: &AgentInfo, _: &dyn Tool, _: &str, _: &mut ToolOutput) {}
}

fn named(id: &str, text: &str) -> UserInput {
    UserInput {
        request_id: Some(id.to_string()),
        ..UserInput::text(text)
    }
}

fn held(texts: &[&str]) -> (Session, mpsc::UnboundedReceiver<()>, Arc<Notify>) {
    let (entered, entered_rx) = mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    let session = start(Setup {
        tools: vec![slow("wait", Access::Exec, 1, 1)],
        gate: Arc::new(Hold {
            entered,
            release: release.clone(),
        }),
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "wait", json!({}))]));
    for text in texts {
        session.mock.push("a", MockStep::text(*text));
    }
    (session, entered_rx, release)
}

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(20), future)
        .await
        .expect("timed out")
}

#[tokio::test]
async fn queued_follow_ups_can_be_edited_moved_and_removed_by_id() {
    let (mut session, mut entered, release) = held(&["first done", "x done", "y done"]);
    assert!(session.agent.prompt(UserInput::text("first")));
    within(entered.recv()).await.unwrap();
    for (id, text) in [("a", "one"), ("b", "two"), ("c", "three")] {
        assert!(session.agent.follow_up(named(id, text)));
    }
    // Accepted while busy: in the queue at once, as follow-ups.
    let queue = session.agent.queued();
    assert_eq!(queue.len(), 3);
    assert!(queue.iter().all(|q| q.follow_up));
    session.agent.queue_remove("c").unwrap();
    session.agent.queue_edit("b", "two, edited".into()).unwrap();
    session.agent.queue_move("b", 0).unwrap();
    let stale = session.agent.queue_edit("c", "x".into()).unwrap_err();
    assert!(stale.contains("no queued message `c`"), "{stale}");
    assert!(session.agent.queue_move("zzz", 0).is_err());
    let texts: Vec<_> = session.agent.queued().into_iter().map(|q| q.text).collect();
    assert_eq!(texts, ["two, edited", "one"]);
    release.notify_one();
    for _ in 0..3 {
        within(session.until_terminal()).await;
    }
    let seen: Vec<String> = session
        .mock
        .requests_for("a")
        .iter()
        .map(last_user_text)
        .collect();
    assert_eq!(&seen[2..], ["two, edited", "one"]);
}

#[tokio::test]
async fn send_now_steers_a_busy_agent_and_a_late_steer_does_not_jump_the_queue() {
    let (mut session, mut entered, release) = held(&["first done", "urgent done", "one done"]);
    assert!(session.agent.prompt(UserInput::text("first")));
    within(entered.recv()).await.unwrap();
    assert!(session.agent.follow_up(named("a", "one")));
    assert!(session.agent.follow_up(named("b", "urgent")));
    session.agent.queue_send_now("b").unwrap();
    assert_eq!(session.agent.queued().len(), 1);
    assert!(session.agent.queue_send_now("b").is_err());
    release.notify_one();
    // The steer joins the run in progress; the follow-up then runs on its own.
    for _ in 0..2 {
        within(session.until_terminal()).await;
    }
    let seen: Vec<String> = session
        .mock
        .requests_for("a")
        .iter()
        .map(last_user_text)
        .collect();
    assert_eq!(&seen[seen.len() - 2..], ["urgent", "one"]);
}

#[tokio::test]
async fn follow_ups_for_the_next_step_are_read_together_by_the_run_in_progress() {
    let (mut session, mut entered, release) = held(&["first done", "later done"]);
    assert!(session.agent.prompt(UserInput::text("first")));
    within(entered.recv()).await.unwrap();
    let next = |text: &str| UserInput {
        next_step: true,
        ..UserInput::text(text)
    };
    assert!(session.agent.follow_up(next("report one")));
    assert!(session.agent.follow_up(named("a", "later")));
    assert!(session.agent.follow_up(next("report two")));
    release.notify_one();
    for _ in 0..2 {
        within(session.until_terminal()).await;
    }
    let seen: Vec<String> = session
        .mock
        .requests_for("a")
        .iter()
        .map(last_user_text)
        .collect();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(
        seen[1].contains("report one") && seen[1].contains("report two") && !seen[1].contains("later"),
        "{seen:?}"
    );
    assert_eq!(seen[2], "later");
}

#[tokio::test]
async fn send_now_of_an_idle_agents_entry_is_a_stale_id() {
    let session = start(Setup::default());
    assert!(session.agent.queue_send_now("a").is_err());
    assert!(session.agent.queued().is_empty());
}

#[tokio::test]
async fn follow_ups_run_after_idle_and_model_changes_apply_to_the_next_request() {
    let mut session = start(Setup {
        tools: vec![slow("wait", Access::Exec, 150, 1)],
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "wait", json!({}))]));
    session.mock.push("b", MockStep::text("first done"));
    session.mock.push("b", MockStep::text("second done"));

    assert!(session.agent.prompt(UserInput::text("first")));
    session
        .wait_for(|e| matches!(e, AgentEvent::ToolStart { .. }))
        .await;
    assert!(session.agent.follow_up(UserInput::text("second")));
    assert!(
        session
            .agent
            .send(AgentCmd::SetModel(vec!["mock/b".parse().unwrap()]))
    );

    let first = session.until_terminal().await;
    let second = session.until_terminal().await;
    assert!(matches!(first.last(), Some(AgentEvent::Idle { .. })));
    assert_eq!(kinds(&second).first().map(String::as_str), Some("agent_start"));
    // The model switch arrived mid-tool, so the very next request already used it.
    assert_eq!(session.mock.requests_for("a").len(), 1);
    let on_b = session.mock.requests_for("b");
    assert_eq!(on_b.len(), 2);
    assert_eq!(last_user_text(&on_b[1]), "second");
    assert_eq!(
        session.agent.status().model.map(|m| m.to_string()).as_deref(),
        Some("mock/b")
    );

    session.agent.shutdown().await;
    assert!(!session.agent.prompt(UserInput::text("anyone there?")));
}

/// A stop hook that never lets the agent stop.
#[derive(Default)]
struct AlwaysBlocks {
    gave_up: Mutex<Vec<(u32, String)>>,
}

#[async_trait]
impl AgentHooks for AlwaysBlocks {
    async fn stop(&self, _: &AgentInfo, _: bool) -> Option<String> {
        Some("tests still fail".to_string())
    }
    fn stop_gave_up(&self, _: &AgentInfo, blocks: u32, reason: &str) {
        self.gave_up.lock().unwrap().push((blocks, reason.to_string()));
    }
}

#[tokio::test]
async fn a_stop_hook_that_always_blocks_is_given_up_on_after_the_cap() {
    let hooks = Arc::new(AlwaysBlocks::default());
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    for _ in 0..4 {
        session.mock.push("a", MockStep::text("done"));
    }
    let events = session.run("go").await;

    assert!(
        matches!(events.last(), Some(AgentEvent::Idle { .. })),
        "{events:?}"
    );
    // The first request plus one more turn for each of the three blocks.
    assert_eq!(session.mock.requests_for("a").len(), 4);
    assert_eq!(
        *hooks.gave_up.lock().unwrap(),
        [(3, "tests still fail".to_string())]
    );
}

/// A built-in blocker with a cap of its own: five nudges, none counted against the stop-hook cap.
#[derive(Default)]
struct Nudges {
    calls: Mutex<u32>,
    gave_up: Mutex<u32>,
}

#[async_trait]
impl AgentHooks for Nudges {
    async fn stop(&self, _: &AgentInfo, _: bool) -> Option<String> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        (*calls <= 5).then(|| "keep working on the goal".to_string())
    }
    fn stop_counts(&self, _: &AgentInfo, _: &str) -> bool {
        false
    }
    fn stop_gave_up(&self, _: &AgentInfo, _: u32, _: &str) {
        *self.gave_up.lock().unwrap() += 1;
    }
}

#[tokio::test]
async fn blockers_with_their_own_cap_do_not_use_up_the_stop_hook_cap() {
    let hooks = Arc::new(Nudges::default());
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    for _ in 0..6 {
        session.mock.push("a", MockStep::text("done"));
    }
    session.run("go").await;

    assert_eq!(session.mock.requests_for("a").len(), 6);
    assert_eq!(*hooks.gave_up.lock().unwrap(), 0);
}

/// Withdraws a reply that says `forbidden`, and counts how often it did.
#[derive(Default)]
struct WordRule {
    stops: std::sync::atomic::AtomicU32,
    /// Stop every matching reply, not only the first.
    every_time: bool,
}

#[async_trait]
impl AgentHooks for WordRule {
    fn stream_text(&self, _: &AgentInfo, so_far: &str) -> Option<String> {
        let first = self.stops.load(std::sync::atomic::Ordering::SeqCst) == 0;
        if !so_far.contains("forbidden") || !(first || self.every_time) {
            return None;
        }
        self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some("<rule name=\"no-forbidden\" reason=\"matched\">\nnever say that word\n</rule>".to_string())
    }
}

#[tokio::test]
async fn a_stream_rule_withdraws_the_reply_and_the_request_is_sent_again_with_the_rule() {
    let hooks = Arc::new(WordRule::default());
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("this is forbidden text"));
    session.mock.push("a", MockStep::text("this is fine"));
    let events = session.run("go").await;

    assert_eq!(
        kinds(&events),
        [
            "agent_start",
            "turn_start 1",
            "message_start",
            "rule",
            "turn_end",
            "turn_start 2",
            "message_start",
            "message_end",
            "turn_end",
            "idle"
        ]
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::Rule { name } if name == "no-forbidden")),
        "{events:?}"
    );
    // The second request carries the prompt and the rule, and nothing of the withdrawn reply.
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 2);
    let texts: Vec<String> = requests[1].messages.iter().map(Message::text).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(texts[0], "go");
    assert!(texts[1].contains("never say that word"), "{texts:?}");
    // Nor is it stored: the prompt, the rule note and the final answer.
    let stored: Vec<(Role, String)> = session
        .recorder
        .messages
        .lock()
        .unwrap()
        .iter()
        .map(|m| (m.role, m.text()))
        .collect();
    assert_eq!(stored.len(), 3, "{stored:?}");
    assert!(stored.iter().all(|(_, text)| !text.contains("forbidden text")));
    assert_eq!(stored[2], (Role::Assistant, "this is fine".to_string()));
    assert_eq!(hooks.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rules_withdraw_at_most_two_replies_per_prompt() {
    let hooks = Arc::new(WordRule {
        every_time: true,
        ..WordRule::default()
    });
    let mut session = start(Setup {
        hooks: hooks.clone(),
        ..Setup::default()
    });
    for _ in 0..3 {
        session.mock.push("a", MockStep::text("forbidden again"));
    }
    let events = session.run("go").await;

    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Rule { .. }))
            .count(),
        2
    );
    // The third reply stands, so the run ends instead of looping.
    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::Idle {
                stop: StopReason::Stop
            })
        ),
        "{events:?}"
    );
    assert_eq!(session.mock.requests_for("a").len(), 3);
    assert_eq!(hooks.stops.load(std::sync::atomic::Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------- the journal of a run, and going on with one

/// A reply that asks for these calls, as a session cut short in the middle of them holds it.
fn asking(calls: &[(&str, &str, Value)]) -> Message {
    Message {
        role: Role::Assistant,
        content: calls
            .iter()
            .map(|(id, name, input)| Block::ToolCall {
                id: id.to_string(),
                name: name.to_string(),
                input: input.clone(),
                signature: None,
            })
            .collect(),
        meta: None,
    }
}

fn entries(messages: Vec<Message>) -> Vec<ContextEntry> {
    messages
        .into_iter()
        .enumerate()
        .map(|(i, message)| ContextEntry {
            id: format!("h{i}"),
            message,
            summary: false,
        })
        .collect()
}

#[tokio::test]
async fn a_run_is_recorded_from_its_start_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = start(Setup {
        tools: vec![Arc::new(WriteFile(dir.path().to_path_buf()))],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "write", json!({"path": "a.txt", "content": "x"}))]),
    );
    session.mock.push("a", MockStep::text("done"));
    session.mock.push("a", MockStep::text("once more"));
    let named = UserInput {
        request_id: Some("req-7".into()),
        ..UserInput::text("go")
    };
    assert!(session.agent.prompt(named));
    session.until_terminal().await;
    session.run("and again").await;
    assert_eq!(
        *session.recorder.journal.lock().unwrap(),
        [
            "start run-1 req-7",
            "request mock/a",
            r#"tool c1 write {"path":"a.txt","content":"x"}"#,
            "request mock/a",
            "end run-1 stop",
            "start run-2 -",
            "request mock/a",
            "end run-2 stop",
        ]
    );
}

#[tokio::test]
async fn a_run_that_was_cut_short_goes_on_with_the_calls_that_had_no_result() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    let mut session = start(Setup {
        tools: vec![
            Arc::new(ReadFile(dir.path().to_path_buf())),
            Arc::new(WriteFile(dir.path().to_path_buf())),
        ],
        initial: entries(vec![
            Message::user("go"),
            asking(&[
                ("c1", "read", json!({"path": "a.txt"})),
                ("c2", "write", json!({"path": "b.txt", "content": "beta"})),
                ("c3", "write", json!({"path": "c.txt", "content": "gamma"})),
            ]),
        ]),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("all done"));
    // The read and the first write had started when the process ended; the second had not.
    assert!(session.agent.send(AgentCmd::Resume(Resume {
        run_id: "run-9".into(),
        started: vec!["c1".into(), "c2".into()],
    })));
    let events = session.until_terminal().await;
    assert_eq!(
        tool_outputs(&events),
        [
            // A call that only reads is run again.
            ("c1".to_string(), false, "alpha".to_string()),
            // One that may have changed something is not: the model is told to look.
            ("c2".to_string(), true, INTERRUPTED_TEXT.to_string()),
            // One that never started runs as it would have.
            ("c3".to_string(), false, "written".to_string()),
        ]
    );
    assert!(!dir.path().join("b.txt").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("c.txt")).unwrap(),
        "gamma"
    );
    let requests = session.mock.requests_for("a");
    assert_eq!(result_texts(&requests[0]), ["alpha", INTERRUPTED_TEXT, "written"]);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    // It is the same run that ends: no new one was started.
    let journal = session.recorder.journal.lock().unwrap().clone();
    assert!(
        !journal.iter().any(|line| line.starts_with("start")),
        "{journal:?}"
    );
    assert_eq!(journal.last().map(String::as_str), Some("end run-9 stop"));
}

#[tokio::test]
async fn a_run_cut_short_after_a_paused_reply_goes_on_from_it() {
    let Some(StreamEvent::Done { message: reply }) = paused("half").events.into_iter().next() else {
        panic!("a paused step is one finished reply");
    };
    let mut session = start(Setup {
        initial: entries(vec![Message::user("go"), reply]),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("whole"));
    assert!(session.agent.send(AgentCmd::Resume(Resume {
        run_id: "run-4".into(),
        started: Vec::new(),
    })));
    session.until_terminal().await;
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 1);
    let last = requests[0].messages.last().unwrap();
    assert_eq!((last.role, last.text().as_str()), (Role::Assistant, "half"));
}

#[tokio::test]
async fn a_run_cut_short_before_the_model_answered_sends_the_request_again() {
    let mut session = start(Setup {
        initial: entries(vec![Message::user("what is two and two?")]),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("four"));
    assert!(session.agent.send(AgentCmd::Resume(Resume {
        run_id: "run-3".into(),
        started: Vec::new(),
    })));
    let events = session.until_terminal().await;
    assert_eq!(
        kinds(&events),
        [
            "agent_start",
            "turn_start 1",
            "message_start",
            "message_end",
            "turn_end",
            "idle"
        ]
    );
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 1);
    // Nothing was added: the request is the one that went unanswered.
    assert_eq!(requests[0].messages.len(), 1);
    assert_eq!(last_user_text(&requests[0]), "what is two and two?");
    assert_eq!(
        *session.recorder.journal.lock().unwrap(),
        ["request mock/a", "end run-3 stop"]
    );
}

#[tokio::test]
async fn a_prompt_after_calls_without_a_result_answers_them_first() {
    let mut session = start(Setup {
        initial: entries(vec![
            Message::user("go"),
            asking(&[("c1", "write", json!({"path": "a.txt", "content": "x"}))]),
        ]),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::text("ok"));
    session.run("never mind, do this instead").await;
    let requests = session.mock.requests_for("a");
    // A provider refuses a call that has no result; the model is told it may not have run.
    assert_eq!(result_texts(&requests[0]), [UNFINISHED_TEXT]);
    assert_eq!(last_user_text(&requests[0]), "never mind, do this instead");
}

#[tokio::test]
async fn a_message_end_carries_the_context_as_it_was_when_the_reply_landed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "x".repeat(4000)).unwrap();
    let mut session = start(Setup {
        tools: vec![Arc::new(ReadFile(dir.path().into()))],
        ..Setup::default()
    });
    session.mock.push(
        "a",
        MockStep::tools("", &[("c1", "read", json!({"path": "a.txt"}))]),
    );
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;

    let figures: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageEnd {
                context_tokens: Some(tokens),
                context_window: Some(window),
                ..
            } => Some((*tokens, *window)),
            _ => None,
        })
        .collect();
    assert_eq!(figures.len(), 2, "{events:?}");
    // The tool ran and its result grew the context before the second reply, yet the first
    // reply's figure stayed the one from when it landed.
    assert!(
        figures[0].0 > 0 && figures[1].0 > figures[0].0 + 500,
        "{figures:?}"
    );
    assert_eq!(figures[0].1, 128_000);
    assert_eq!(figures[1].0, session.agent.status().context_tokens);
}

#[tokio::test]
async fn a_reply_that_counts_only_its_output_does_not_shrink_the_context() {
    let mut session = start(Setup::default());
    let counted = Usage {
        input: 50_000,
        output: 10,
        ..Usage::default()
    };
    let output_only = Usage {
        output: 10,
        ..Usage::default()
    };
    session.mock.push("a", MockStep::text("one").with_usage(counted));
    session
        .mock
        .push("a", MockStep::text("two").with_usage(output_only));
    session.run("go").await;
    session.run("go on").await;
    assert!(session.agent.status().context_tokens > 50_000);
}

/// Entries of 1600 bytes (~400 tokens) that alternate between user and assistant.
fn bulk(n: usize) -> Vec<ContextEntry> {
    (0..n)
        .map(|i| {
            let mut message = Message::user("y".repeat(1600));
            if i % 2 == 1 {
                message.role = Role::Assistant;
            }
            ContextEntry {
                id: format!("b{i}"),
                message,
                summary: false,
            }
        })
        .collect()
}

fn small_window(window: u64) -> Setup {
    Setup {
        context_window: window,
        roles: BTreeMap::from([("smol".to_string(), vec!["mock/s".parse().unwrap()])]),
        compaction: CompactionSettings {
            enabled: true,
            reserve_tokens: window / 2,
            keep_recent_tokens: 100,
            keep_tool_results: 1,
            micro_threshold: 1.0,
            micro_min_savings: 0.9,
            login_max_tokens: 0,
            auto_percent: 0,
            keep_user_messages: 2,
        },
        ..Setup::default()
    }
}

#[tokio::test]
async fn after_repeated_failures_a_summary_is_still_tried_once_when_the_window_is_reached() {
    // 4 x 400 tokens in a 2000-token window that is summarised from 1000.
    let mut session = start(Setup {
        initial: bulk(4),
        ..small_window(2000)
    });
    for _ in 0..8 {
        session
            .mock
            .push("s", MockStep::fail(AiError::InvalidRequest("no".to_string())));
    }
    for _ in 0..8 {
        session.mock.push("a", MockStep::text("ok"));
    }
    for _ in 0..3 {
        session.run("again").await;
    }
    assert_eq!(
        session.mock.requests_for("s").len(),
        3,
        "the failures that stop automatic tries"
    );
    session.run("again").await;
    assert_eq!(
        session.mock.requests_for("s").len(),
        3,
        "below the window nothing more is tried"
    );

    // The prompt takes the context to the window: one more try, not one per turn.
    session.run(&"z".repeat(3000)).await;
    assert_eq!(session.mock.requests_for("s").len(), 4);
    session.run("again").await;
    session.run("again").await;
    assert_eq!(session.mock.requests_for("s").len(), 4);
}

#[tokio::test]
async fn the_summariser_prompt_with_a_large_previous_summary_fits_its_window() {
    let mut initial = vec![ContextEntry {
        id: "p0".to_string(),
        message: azazel_agent::compaction::summary_message(&"S".repeat(60_000)),
        summary: true,
    }];
    initial.extend(bulk(4));
    let mut session = start(Setup {
        initial,
        ..small_window(2000)
    });
    session.mock.push(
        "s",
        MockStep::text(
            "## Goal
new summary",
        ),
    );
    session.mock.push("a", MockStep::text("ok"));
    session.run("go").await;
    let requests = session.mock.requests_for("s");
    assert_eq!(requests.len(), 1);
    // The summariser reads about 3 characters per token of its 2000-token window.
    let sent: usize = requests[0].messages.iter().map(|m| m.text().len()).sum();
    assert!(sent <= 12_288, "{sent} characters sent");
}

#[tokio::test]
async fn a_previous_summary_makes_the_summariser_update_it_instead_of_starting_over() {
    let mut initial = vec![ContextEntry {
        id: "p0".to_string(),
        message: azazel_agent::compaction::summary_message(
            "## Objective
old checkpoint",
        ),
        summary: true,
    }];
    initial.extend(bulk(4));
    let mut session = start(Setup {
        initial,
        ..small_window(2000)
    });
    session.mock.push(
        "s",
        MockStep::text(
            "## Objective
new",
        ),
    );
    session.mock.push("a", MockStep::text("ok"));
    session.run("go").await;
    let requests = session.mock.requests_for("s");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].system[0].text.contains("<previous-summary>"));
    assert!(requests[0].messages[0].text().contains("old checkpoint"));

    let mut fresh = start(small_window(2000));
    fresh.mock.push(
        "s",
        MockStep::text(
            "## Objective
new",
        ),
    );
    fresh.mock.push("a", MockStep::text("ok"));
    fresh.run("go").await;
    if let Some(request) = fresh.mock.requests_for("s").first() {
        assert!(!request.system[0].text.contains("<previous-summary>"));
    }
}

/// Answers with a fixed text, as a result or as an error.
struct Fixed(String, bool);

#[async_trait]
impl Tool for Fixed {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "fixed"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn access(&self, _: &Value) -> Access {
        Access::Read
    }
    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }
    async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        if self.1 {
            ToolOutput::error(self.0.clone())
        } else {
            ToolOutput::text(self.0.clone())
        }
    }
}

async fn cut_result(text: String, is_error: bool) -> String {
    let mut session = start(Setup {
        tools: vec![Arc::new(Fixed(text, is_error))],
        limits: Limits {
            max_turns: None,
            max_result_bytes: 2000,
            stop_hook_retries: 3,
        },
        ..Setup::default()
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", "shell", json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    result_texts(&session.mock.requests_for("a")[1]).remove(0)
}

#[tokio::test]
async fn a_cut_names_its_line_range_once() {
    let text: String = (1..=5000).map(|i| format!("line {i}\n")).collect();
    let shown = cut_result(text.clone(), false).await;
    let first_note = shown.find("[lines ").expect(&shown);
    assert_eq!(shown.matches("cut (").count(), 1, "{shown}");
    let note = &shown[first_note..shown[first_note..].find(']').unwrap() + first_note + 1];
    // The note's range is exactly what is missing between the kept head and tail.
    let range = note.strip_prefix("[lines ").unwrap().split(' ').next().unwrap();
    let (a, b) = range.split_once('-').unwrap();
    let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
    assert!(shown.contains(&format!("line {}\n", a - 1)) && !shown.contains(&format!("\nline {a}\n")));
    assert!(shown.contains(&format!("\nline {}\n", b + 1)) && !shown.contains(&format!("\nline {b}\n")));
    assert!(note.contains(&format!("offset={a} and limit=")), "{note}");
    assert!(
        note.contains("of 5000 cut") && note.contains("artifact://s1-c1"),
        "{note}"
    );
    assert!(shown.trim_end().ends_with("line 5000"));
}

#[tokio::test]
async fn a_cut_of_one_long_line_names_its_bytes() {
    let shown = cut_result("y".repeat(50_000), false).await;
    assert!(
        shown.contains("[bytes 801-48800 of 50000 cut; full output saved to artifact://s1-c1"),
        "{}",
        &shown[790..900]
    );
    assert_eq!(shown.matches("cut").count(), 1);
}

#[tokio::test]
async fn a_huge_error_is_cut_like_any_result() {
    let shown = cut_result("e".repeat(50_000), true).await;
    assert!(
        shown.len() < 3000 && shown.contains("cut; full output saved"),
        "{}",
        shown.len()
    );
}

/// Runs one call of the tool `name` returning `text`, and gives the setup's session back with the
/// result the model saw.
async fn run_fixed(setup: Setup, name: &'static str, text: String) -> (Session, String) {
    struct Named(&'static str, String);
    #[async_trait]
    impl Tool for Named {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "fixed"
        }
        fn schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn access(&self, _: &Value) -> Access {
            Access::Read
        }
        fn subjects(&self, _: &Value) -> Vec<String> {
            Vec::new()
        }
        async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
            ToolOutput::text(self.1.clone())
        }
    }
    let mut session = start(Setup {
        tools: vec![Arc::new(Named(name, text))],
        ..setup
    });
    session
        .mock
        .push("a", MockStep::tools("", &[("c1", name, json!({}))]));
    session.mock.push("a", MockStep::text("done"));
    session.run("go").await;
    let shown = result_texts(&session.mock.requests_for("a")[1]).remove(0);
    (session, shown)
}

fn small_limits() -> Limits {
    Limits {
        max_turns: None,
        max_result_bytes: 2000,
        stop_hook_retries: 3,
    }
}

#[tokio::test]
async fn a_secret_on_a_long_line_is_hidden_in_the_cut_and_in_the_saved_copy() {
    // The secret sits across the point where the head is cut (40% of 2000 = 800).
    let text = format!("{}hunter2hunter2{}", "a".repeat(795), "b".repeat(5000));
    let (session, shown) = run_fixed(
        Setup {
            limits: small_limits(),
            redact: true,
            ..Setup::default()
        },
        "shell",
        text,
    )
    .await;
    assert!(!shown.contains("hunter2") && shown.contains("cut"), "{shown}");
    let spills = session.recorder.spills.lock().unwrap().clone();
    assert_eq!(spills.len(), 1);
    // The copy is the redacted text: shorter than the original by the secret's difference.
    assert_eq!(spills[0].1, 795 + "[redacted:password]".len() + 5000);
}

#[tokio::test]
async fn a_shaper_is_told_what_the_user_asked_not_what_the_harness_put_in() {
    struct Asked(Mutex<Vec<String>>);
    #[async_trait]
    impl azazel_agent::ResultShaper for Asked {
        async fn shape(&self, request: azazel_agent::ShapeRequest<'_>, _: &mut ToolOutput) {
            let asked = request.last_user.unwrap_or_default().to_string();
            self.0.lock().unwrap().push(asked);
        }
    }
    // The note as the run adds it, and one a resumed session finds in the file.
    for found in [None, Some(Message::user(CONTINUE_TEXT))] {
        let asked = Arc::new(Asked(Mutex::new(Vec::new())));
        let mut before = vec![Message::user("go"), asking(&[])];
        before.extend(found);
        let mut session = start(Setup {
            tools: vec![slow("wait", Access::Read, 0, 1)],
            shaper: Some(asked.clone()),
            initial: entries(before),
            ..Setup::default()
        });
        session
            .mock
            .push("a", MockStep::tools("", &[("c1", "wait", json!({}))]));
        session.mock.push("a", MockStep::text("ok"));
        assert!(session.agent.send(AgentCmd::Continue {
            request_id: None,
            aborted: true,
        }));
        session.until_terminal().await;
        assert_eq!(*asked.0.lock().unwrap(), ["go"]);
    }
}

/// A digester stand-in: wants every result of `mcp_big` and records what it was given.
struct Wants(Mutex<Vec<String>>);

#[async_trait]
impl azazel_agent::ResultShaper for Wants {
    async fn shape(&self, request: azazel_agent::ShapeRequest<'_>, output: &mut ToolOutput) {
        self.0.lock().unwrap().push(output.text_content());
        let _ = request;
        output.content = vec![Block::text("digest")];
    }
    fn takes(&self, name: &str, _: &Value, _: usize) -> bool {
        name == "mcp_big"
    }
}

#[tokio::test]
async fn the_digester_gets_the_whole_redacted_text_of_a_large_result() {
    let wants = Arc::new(Wants(Mutex::new(Vec::new())));
    let text = format!("{}hunter2hunter2{}", "a".repeat(50_000), "b".repeat(50_000));
    let (session, shown) = run_fixed(
        Setup {
            limits: small_limits(),
            redact: true,
            shaper: Some(wants.clone()),
            ..Setup::default()
        },
        "mcp_big",
        text,
    )
    .await;
    assert_eq!(shown, "digest");
    let seen = wants.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0].len() > 100_000 && !seen[0].contains("hunter2"),
        "{}",
        seen[0].len()
    );
    assert!(session.recorder.spills.lock().unwrap().is_empty());
}

#[tokio::test]
async fn what_a_shaper_adds_after_the_cut_is_bounded_without_a_second_copy() {
    struct Adds;
    #[async_trait]
    impl azazel_agent::ResultShaper for Adds {
        async fn shape(&self, _: azazel_agent::ShapeRequest<'_>, output: &mut ToolOutput) {
            output.content.push(Block::text("z".repeat(30_000)));
        }
    }
    let (session, shown) = run_fixed(
        Setup {
            limits: small_limits(),
            shaper: Some(Arc::new(Adds)),
            ..Setup::default()
        },
        "shell",
        "y".repeat(10_000),
    )
    .await;
    assert!(shown.len() < 3500, "{}", shown.len());
    assert_eq!(session.recorder.spills.lock().unwrap().len(), 1);
}

#[test]
fn a_hinted_page_of_the_cut_part_comes_back_uncut() {
    let text: String = (1..=5000)
        .map(|i| {
            format!(
                "line {i} {}
",
                "w".repeat(i % 40)
            )
        })
        .collect();
    let max = 2000;
    let cut = azazel_agent::cut_text(&text, max, Some("artifact://a"), 0);
    let hint = &cut[cut.find("offset=").unwrap()..];
    let num = |key: &str| -> usize {
        let at = hint.find(key).unwrap() + key.len();
        hint[at..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let (offset, limit) = (num("offset="), num("limit="));
    let page: String = text
        .lines()
        .skip(offset - 1)
        .take(limit)
        .map(|l| {
            format!(
                "{l}
"
            )
        })
        .collect();
    assert!(limit > 1 && page.len() <= max, "{limit} {}", page.len());
    // Read through an artifact, the page keeps the artifact's numbering.
    let again = azazel_agent::cut_text(&text, max, Some("artifact://a"), 99);
    assert!(again.contains(&format!("offset={}", 99 + offset)), "{again}");
}

fn fallback_settings(keep_tool_results: usize) -> CompactionSettings {
    CompactionSettings {
        enabled: true,
        reserve_tokens: 500,
        keep_recent_tokens: 500,
        keep_tool_results,
        micro_threshold: 1.0,
        micro_min_savings: 0.0,
        login_max_tokens: 0,
        auto_percent: 0,
        keep_user_messages: 2,
    }
}

fn notices(events: &[AgentEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, AgentEvent::Notice { .. }))
        .count()
}

/// Every call in the request has its result and the other way round.
fn pairs_intact(request: &Request) -> bool {
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for block in request.messages.iter().flat_map(|m| &m.content) {
        match block {
            Block::ToolCall { id, .. } => calls.push(id.clone()),
            Block::ToolResult { call_id, .. } => results.push(call_id.clone()),
            _ => {}
        }
    }
    calls.sort();
    results.sort();
    calls == results
}

#[tokio::test]
async fn a_failed_summary_clears_old_results_instead_and_says_so_once() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: fallback_settings(1),
        ..Setup::default()
    });
    big_rounds(&session, 4);
    session
        .mock
        .push("a", MockStep::fail(AiError::InvalidRequest("no summary".into())));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compaction { .. })));
    assert_eq!(notices(&events), 1);
    let requests = session.mock.requests_for("a");
    // Four rounds, the one failed summary, the answer: no second summary.
    assert_eq!(requests.len(), 6);
    let last = &requests[5];
    let texts = result_texts(last);
    assert_eq!(
        texts.iter().filter(|t| t.starts_with("[result elided")).count(),
        3
    );
    assert_eq!(texts.last(), Some(&"x".repeat(1600)));
    assert!(pairs_intact(last));
}

#[tokio::test]
async fn a_failed_summary_drops_the_oldest_turns_when_clearing_is_not_enough() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        // Nothing may be elided, so only dropping turns can bring the context under the window.
        compaction: fallback_settings(100),
        ..Setup::default()
    });
    big_rounds(&session, 2);
    session.mock.push("a", MockStep::text("first done"));
    session.run("one").await;
    let fail = || MockStep::fail(AiError::InvalidRequest("no summary".into()));
    let call = |id: &str| MockStep::tools("", &[(id, "shell", json!({}))]);
    // The first failure comes while the context is still under the window: nothing to drop yet.
    for step in [call("d1"), call("d2"), fail(), call("d3"), fail()] {
        session.mock.push("a", step);
    }
    session.mock.push("a", MockStep::text("second done"));
    let events = session.run("two").await;
    assert_eq!(notices(&events), 1);
    let requests = session.mock.requests_for("a");
    let last = requests.last().unwrap();
    assert!(pairs_intact(last));
    // The dropped turns are a recorded summary entry, so the first prompt is not left without its answer.
    assert!(last.messages[0].text().contains("Earlier turns were dropped"));
    let compactions = session.recorder.compactions.lock().unwrap();
    assert_eq!(compactions.len(), 1);
    assert!(compactions[0].0.contains("Earlier turns were dropped"));
    drop(compactions);
    // The newest turn's own messages follow the summary entry.
    assert!(last.messages.len() > 1);
    assert!(!last.messages.iter().any(|m| m.text() == "first done"));
    // The cut is where a summary would cut (keep_recent_tokens), so the newest results stay.
    assert_eq!(result_texts(last).len(), 2);
}

#[tokio::test]
async fn an_aborted_summary_does_not_trim_the_context() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: fallback_settings(1),
        ..Setup::default()
    });
    big_rounds(&session, 4);
    session.mock.push("a", MockStep::fail(AiError::Aborted));
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("go").await;
    assert_eq!(notices(&events), 0);
    assert!(session.recorder.edits.lock().unwrap().is_empty());
    assert!(session.recorder.compactions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn one_long_turn_with_a_failed_summary_is_cut_inside_the_turn() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: fallback_settings(100),
        ..Setup::default()
    });
    // One prompt and no later user message: every round belongs to the same turn.
    let fail = || MockStep::fail(AiError::InvalidRequest("no summary".into()));
    let call = |id: &str| MockStep::tools("", &[(id, "shell", json!({}))]);
    for step in [
        call("d1"),
        call("d2"),
        call("d3"),
        call("d4"),
        fail(),
        call("d5"),
        fail(),
    ] {
        session.mock.push("a", step);
    }
    session.mock.push("a", MockStep::text("done"));
    let events = session.run("the only prompt").await;
    assert_eq!(notices(&events), 1);
    let requests = session.mock.requests_for("a");
    let last = requests.last().unwrap();
    assert!(pairs_intact(last));
    assert!(last.messages[0].text().contains("Earlier turns were dropped"));
    assert!(last.messages[0].text().contains("the only prompt"));
    assert_eq!(session.recorder.compactions.lock().unwrap().len(), 1);
    // Cut inside the turn: the newest results stay, the oldest is gone.
    assert!(last.messages.len() > 1);
    assert!(result_texts(last).len() < 5);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
}

#[tokio::test]
async fn the_fallback_notice_is_repeated_only_when_it_escalates() {
    let mut session = start(Setup {
        tools: vec![slow("shell", Access::Read, 0, 1600)],
        context_window: 2000,
        compaction: fallback_settings(1),
        ..Setup::default()
    });
    let fail = || MockStep::fail(AiError::InvalidRequest("no summary".into()));
    let notice_texts = |events: &[AgentEvent]| -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    // Level 1: the summary fails and old results are cleared.
    big_rounds(&session, 4);
    session.mock.push("a", fail());
    session.mock.push("a", MockStep::text("one done"));
    let first = notice_texts(&session.run("go").await);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(!first[0].contains("dropped"), "{first:?}");
    // Level 2: a prompt that fills the window, so clearing is not enough and turns are dropped.
    session.mock.push("a", fail());
    session.mock.push("a", MockStep::text("two done"));
    let second = notice_texts(&session.run(&"w".repeat(8000)).await);
    assert_eq!(second.len(), 1, "{second:?}");
    assert!(second[0].contains("dropped"), "{second:?}");
    // The same level again: dropped again, said nowhere.
    session.mock.push("a", fail());
    session.mock.push("a", MockStep::text("three done"));
    let third = notice_texts(&session.run(&"v".repeat(8000)).await);
    assert!(third.is_empty(), "{third:?}");
    assert_eq!(session.recorder.compactions.lock().unwrap().len(), 2);
}

/// Cuts every image of the conversation down to `small`.
struct Shrinker;

#[async_trait]
impl AgentHooks for Shrinker {
    async fn shrink_images(&self, _: &AgentInfo, messages: &mut Vec<Message>) -> usize {
        let mut changed = 0;
        for block in messages.iter_mut().flat_map(|message| &mut message.content) {
            if let Block::Image { data, .. } = block
                && data != "small"
            {
                *data = "small".into();
                changed += 1;
            }
        }
        changed
    }
}

fn history_with_an_image() -> Vec<ContextEntry> {
    let mut entries = history();
    entries[0].message.content.push(Block::Image {
        mime: "image/png".into(),
        data: "large".into(),
    });
    entries
}

fn images(request: &Request) -> Vec<String> {
    request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            Block::Image { data, .. } => Some(data.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_request_too_large_shrinks_images_and_keeps_the_conversation() {
    let mut session = start(Setup {
        initial: history_with_an_image(),
        hooks: Arc::new(Shrinker),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(AiError::PayloadTooLarge));
    session.mock.push("a", MockStep::text("third done"));
    let events = session.run("third task").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Idle {
            stop: StopReason::Stop
        })
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { text } if text.contains("scaled down"))),
        "{events:?}"
    );
    let requests = session.mock.requests_for("a");
    assert_eq!(requests.len(), 2);
    assert_eq!(images(&requests[0]), ["large"]);
    assert_eq!(images(&requests[1]), ["small"]);
    assert_eq!(requests[1].messages.len(), requests[0].messages.len());
    // Nothing was summarised, and nothing already in the session was rewritten.
    assert!(session.recorder.compactions.lock().unwrap().is_empty());
    assert!(session.recorder.edits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_request_still_too_large_is_compacted() {
    // With images that shrink, and with nothing to shrink them.
    let cases: [(Arc<dyn AgentHooks>, usize); 2] = [(Arc::new(Shrinker), 2), (Arc::new(NoHooks), 1)];
    for (hooks, refusals) in cases {
        let mut session = start(Setup {
            initial: history_with_an_image(),
            hooks,
            ..Setup::default()
        });
        for _ in 0..refusals {
            session.mock.push("a", MockStep::fail(AiError::PayloadTooLarge));
        }
        session.mock.push("a", MockStep::text("## Goal\nboth tasks done"));
        session.mock.push("a", MockStep::text("third done"));
        let events = session.run("third task").await;
        assert!(
            matches!(
                events.last(),
                Some(AgentEvent::Idle {
                    stop: StopReason::Stop
                })
            ),
            "{events:?}"
        );
        assert_eq!(session.recorder.compactions.lock().unwrap().len(), 1);
        let requests = session.mock.requests_for("a");
        assert_eq!(requests.len(), refusals + 2);
        assert!(
            requests[refusals + 1].messages[0]
                .text()
                .contains("both tasks done")
        );
    }

    // Refused even after the summary: the run ends and says why.
    let mut session = start(Setup {
        initial: history(),
        ..Setup::default()
    });
    session.mock.push("a", MockStep::fail(AiError::PayloadTooLarge));
    session.mock.push("a", MockStep::text("## Goal\nsummary"));
    session.mock.push("a", MockStep::fail(AiError::PayloadTooLarge));
    let events = session.run("third task").await;
    match events.last() {
        Some(AgentEvent::Failed { error }) => assert!(error.contains("too large"), "{error}"),
        other => panic!("{other:?}"),
    }
}
