//! The bridge between agents and whoever is watching: the TUI, an RPC client, or nobody.

use std::sync::Arc;

use async_trait::async_trait;
use azazel_agent::{Access, AgentInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ext::Level;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UiError {
    #[error("no interactive user")]
    NoUser,
    #[error("cancelled")]
    Cancelled,
}

/// A tool call waiting for the user's decision.
#[derive(Debug, Clone, Serialize)]
pub struct ApprovalRequest {
    pub agent: AgentInfo,
    pub tool: String,
    pub access: Access,
    pub subjects: Vec<String>,
    pub input: Value,
    /// The rule `Always` would add, when one can express this call.
    pub rule: Option<String>,
    /// Extra text for the prompt (for example that the call may cost money).
    pub note: Option<String>,
    /// The call would destroy work (`git reset --hard`, `rm -r` outside the project). An
    /// interface should not offer approval as the default answer.
    #[serde(default)]
    pub destructive: bool,
    /// The call reads or writes a secret file (`.env`, a private key). It can be allowed once
    /// or for the session; an interface should not offer to remember it.
    #[serde(default)]
    pub secret: bool,
    /// The background job (`lua-1`) whose script is paused at this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    AllowOnce,
    /// Allow, and allow what `ApprovalRequest::rule` covers until the session ends; for a
    /// secret file, the file. Nothing is written to a file.
    AllowSession,
    /// Allow and remember `ApprovalRequest::rule`.
    Always,
    Deny {
        feedback: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanDecision {
    /// Leave plan mode and carry the plan out.
    Approve,
    /// Keep planning, with this feedback.
    Revise(String),
}

/// One value a [`SecretForm`] asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretField {
    /// The variable the value is stored as.
    pub name: String,
    pub description: Option<String>,
    /// Whether the value is hidden from the model in later results; not for one that is no
    /// secret, such as a host name.
    pub redact: bool,
}

/// A character that shows as nothing or changes how the text around it shows: controls, line
/// breaks, bidirectional overrides and other invisible format characters.
pub fn is_hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{feff}'
                | '\u{ffa0}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// The most one value of a [`SecretForm`] may hold.
pub const SECRET_MAX_BYTES: usize = 16 * 1024;

/// Why `value` cannot be stored, in words that follow "the value"; never quotes it.
pub fn secret_value_problem(value: &str) -> Option<&'static str> {
    if value.is_empty() {
        Some("is empty")
    } else if value.contains(['\n', '\r', '\0']) {
        Some("is not a single line")
    } else if value.len() > SECRET_MAX_BYTES {
        Some("is longer than 16 KiB")
    } else {
        None
    }
}

/// A form for credentials that go into a file and nowhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretForm {
    pub purpose: String,
    /// The resolved file the values are written to, as the user is shown it.
    pub path: std::path::PathBuf,
    pub fields: Vec<SecretField>,
    pub warnings: Vec<String>,
}

/// How a [`Question`] is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    /// One of the options.
    Select,
    /// Any number of the options.
    Multiselect,
    /// A typed answer.
    Text,
    /// Yes or no.
    Confirm,
}

/// Source text a [`Question`] is about, shown between its context and the question itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Excerpt {
    /// Code, or any text to be read as it is written.
    Code(String),
    /// A unified diff.
    Diff(String),
}

impl Excerpt {
    pub fn text(&self) -> &str {
        match self {
            Excerpt::Code(text) | Excerpt::Diff(text) => text,
        }
    }
}

/// A question an agent puts to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// A word or two naming the question where several are asked together.
    pub header: Option<String>,
    /// What the user needs to know to answer, shown above the question.
    pub context: Option<String>,
    /// The code or the diff the question is about.
    pub excerpt: Option<Excerpt>,
    pub kind: AskKind,
    /// The choices of a `Select` or `Multiselect`; empty for the other kinds.
    pub options: Vec<String>,
    /// The option the agent would take: one of `options`, or `yes` or `no` for a `Confirm`. An
    /// interface marks it and starts on it.
    pub recommended: Option<String>,
    /// The user may type an answer of their own instead of choosing one (`Select`, `Confirm`) or
    /// beside those chosen (`Multiselect`).
    pub allow_freeform: bool,
}

impl Question {
    /// The row a question with `allow_freeform` offers after its options.
    pub const OTHER: &str = "Other…";

    pub fn text(text: impl Into<String>) -> Self {
        Question {
            text: text.into(),
            header: None,
            context: None,
            excerpt: None,
            kind: AskKind::Text,
            options: Vec::new(),
            recommended: None,
            allow_freeform: false,
        }
    }
}

#[async_trait]
pub trait UiBridge: Send + Sync {
    /// A question from an agent. The answer of a `Select` is the chosen option; of a
    /// `Multiselect`, the chosen options; of a `Text`, what was typed; of a `Confirm`, `yes` or
    /// `no`. Where the question allows it, what the user typed can stand in place of any of these.
    async fn ask(&self, question: &Question) -> Result<Vec<String>, UiError>;

    /// Several questions put to the user together. The answers come in the order of the
    /// questions, each as [`UiBridge::ask`] gives it; a question the user left open has none.
    /// An interface without a form asks them one after another, and a question dismissed there
    /// dismisses them all.
    async fn ask_form(&self, questions: &[Question]) -> Result<Vec<Vec<String>>, UiError> {
        let mut answers = Vec::with_capacity(questions.len());
        for question in questions {
            answers.push(self.ask(question).await?);
        }
        Ok(answers)
    }

    async fn confirm(&self, prompt: &str) -> Result<bool, UiError>;

    /// Index of the chosen option.
    async fn select(&self, prompt: &str, options: &[String]) -> Result<usize, UiError>;

    async fn input(&self, prompt: &str) -> Result<String, UiError>;

    /// Like [`UiBridge::input`] for a secret such as an API key: a UI that can hides what is
    /// typed.
    async fn secret(&self, prompt: &str) -> Result<String, UiError> {
        self.input(prompt).await
    }

    /// Asks for the values of `form`, one per field in their order. They are secrets: an
    /// implementation hides what is typed and neither logs nor keeps it. An interface that
    /// has no such form has nobody to ask.
    async fn secret_form(&self, _form: &SecretForm) -> Result<Vec<String>, UiError> {
        Err(UiError::NoUser)
    }

    fn notify(&self, level: Level, text: &str);

    /// `None` when nobody can answer.
    async fn approval(&self, request: ApprovalRequest) -> Option<ApprovalDecision>;

    /// Shows a plan written in plan mode and returns the user's decision on it.
    async fn review_plan(&self, _path: &std::path::Path, _plan: &str) -> Result<PlanDecision, UiError> {
        Err(UiError::NoUser)
    }

    /// Whether somebody may answer a question at all. False for the bridge of a run nobody
    /// watches, so that nothing is prepared for a question that cannot be put.
    fn present(&self) -> bool {
        true
    }
}

/// How many clients are attached to the session: a background session registers it and keeps it
/// current. Without it, a session has no client to count, and whoever reads it decides from its
/// own settings.
#[derive(Default)]
pub struct Attended(std::sync::atomic::AtomicUsize);

impl Attended {
    pub fn count(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set(&self, clients: usize) {
        self.0.store(clients, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The service under which the active bridge is registered.
pub struct Ui(pub Arc<dyn UiBridge>);

/// Hands text to an agent of the session from outside its turn, by the agent's id: a steer
/// message while it works, a new prompt when it is idle. False when the agent is gone.
/// Registered as a service by whoever runs the agents.
pub struct Post(pub Arc<PostFn>);

/// What [`Post`] calls: the agent's id and the text; false when the agent is gone.
pub type PostFn = dyn Fn(&str, String) -> bool + Send + Sync;

/// The bridge when no user is attached: questions fail, notifications go to the log.
pub struct Headless;

#[async_trait]
impl UiBridge for Headless {
    async fn ask(&self, _: &Question) -> Result<Vec<String>, UiError> {
        Err(UiError::NoUser)
    }

    async fn confirm(&self, _: &str) -> Result<bool, UiError> {
        Err(UiError::NoUser)
    }

    async fn select(&self, _: &str, _: &[String]) -> Result<usize, UiError> {
        Err(UiError::NoUser)
    }

    async fn input(&self, _: &str) -> Result<String, UiError> {
        Err(UiError::NoUser)
    }

    fn notify(&self, level: Level, text: &str) {
        match level {
            Level::Info => tracing::info!("{text}"),
            Level::Warn => tracing::warn!("{text}"),
            Level::Error => tracing::error!("{text}"),
        }
    }

    async fn approval(&self, _: ApprovalRequest) -> Option<ApprovalDecision> {
        None
    }

    fn present(&self) -> bool {
        false
    }
}

/// What a key bound by an extension does.
#[async_trait]
pub trait ShortcutHandler: Send + Sync {
    async fn run(&self, ctx: &crate::ext::ExtCtx);

    /// Who bound the key, as a list of key bindings names it, when that says more than the
    /// extension the binding was registered by (a script of a host of scripts).
    fn source(&self) -> Option<String> {
        None
    }
}

type Keyed<T> = Vec<(String, String, T)>;

/// What extensions add to the interactive UI: status-line segments, lines above the input, and
/// key bindings. Registered as a service; a UI that has no place for them ignores it.
pub struct UiExtras {
    /// `(owner, key, text)`.
    status: std::sync::RwLock<Keyed<String>>,
    /// `(owner, key, lines)`.
    widgets: std::sync::RwLock<Keyed<Vec<String>>>,
    /// `(owner, key combination, handler)`.
    shortcuts: std::sync::RwLock<Keyed<Arc<dyn ShortcutHandler>>>,
    /// Counts the changes of what is shown, for a UI that draws when one happens.
    shown: tokio::sync::watch::Sender<u64>,
}

impl Default for UiExtras {
    fn default() -> Self {
        UiExtras {
            status: std::sync::RwLock::default(),
            widgets: std::sync::RwLock::default(),
            shortcuts: std::sync::RwLock::default(),
            shown: tokio::sync::watch::Sender::new(0),
        }
    }
}

fn put<T>(list: &std::sync::RwLock<Keyed<T>>, owner: &str, key: &str, value: Option<T>) {
    let mut list = list.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = list.iter().position(|(o, k, _)| o == owner && k == key);
    match (at, value) {
        (Some(at), Some(value)) => list[at].2 = value,
        (Some(at), None) => {
            list.remove(at);
        }
        (None, Some(value)) => list.push((owner.to_string(), key.to_string(), value)),
        (None, None) => {}
    }
}

impl UiExtras {
    /// Sets the status-line segment `key` of `owner`; `None` removes it.
    pub fn set_status(&self, owner: &str, key: &str, text: Option<String>) {
        put(&self.status, owner, key, text);
        self.changed();
    }

    /// Notices of every change of the segments and the widgets: a UI draws again when one comes.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.shown.subscribe()
    }

    fn changed(&self) {
        self.shown.send_modify(|revision| *revision += 1);
    }

    /// The segments to show, in the order they were first set.
    pub fn status(&self) -> Vec<String> {
        let status = self
            .status
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        status.iter().map(|(_, _, text)| text.clone()).collect()
    }

    /// Sets the widget `key` of `owner`, shown as lines above the input; `None` removes it.
    pub fn set_widget(&self, owner: &str, key: &str, lines: Option<Vec<String>>) {
        put(&self.widgets, owner, key, lines);
        self.changed();
    }

    /// The lines of every widget, in the order the widgets were first set.
    pub fn widget_lines(&self) -> Vec<String> {
        let widgets = self
            .widgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        widgets
            .iter()
            .flat_map(|(_, _, lines)| lines.iter().cloned())
            .collect()
    }

    /// Binds `key` (for example `ctrl+k` or `alt+shift+p`) to `handler`; a later binding of the
    /// same key by the same owner replaces it.
    pub fn bind(&self, owner: &str, key: &str, handler: Arc<dyn ShortcutHandler>) {
        put(
            &self.shortcuts,
            owner,
            &key.trim().to_ascii_lowercase(),
            Some(handler),
        );
    }

    /// The handler bound to `key`, written the same way as in [`UiExtras::bind`].
    pub fn shortcut(&self, key: &str) -> Option<Arc<dyn ShortcutHandler>> {
        let shortcuts = self
            .shortcuts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shortcuts
            .iter()
            .find(|(_, bound, _)| bound == key)
            .map(|(_, _, handler)| handler.clone())
    }

    /// The keys that are bound and who bound each, in the order they were first bound.
    pub fn shortcuts(&self) -> Vec<(String, String)> {
        let shortcuts = self
            .shortcuts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shortcuts
            .iter()
            .map(|(owner, key, handler)| (key.clone(), handler.source().unwrap_or_else(|| owner.clone())))
            .collect()
    }

    /// Drops everything `owner` added.
    pub fn remove_owner(&self, owner: &str) {
        self.status
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(o, _, _)| o != owner);
        self.widgets
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(o, _, _)| o != owner);
        self.shortcuts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(o, _, _)| o != owner);
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;

    #[async_trait]
    impl ShortcutHandler for Nothing {
        async fn run(&self, _: &crate::ext::ExtCtx) {}
    }

    #[test]
    fn extras_are_kept_per_owner_and_key_and_leave_with_their_owner() {
        let extras = UiExtras::default();
        extras.set_status("a", "branch", Some("main".into()));
        extras.set_status("b", "branch", Some("dev".into()));
        extras.set_status("a", "branch", Some("fix".into()));
        assert_eq!(extras.status(), ["fix", "dev"]);
        extras.set_status("b", "branch", None);
        extras.set_status("b", "never set", None);
        assert_eq!(extras.status(), ["fix"]);

        extras.set_widget("a", "todo", Some(vec!["one".into(), "two".into()]));
        extras.set_widget("b", "clock", Some(vec!["12:00".into()]));
        assert_eq!(extras.widget_lines(), ["one", "two", "12:00"]);

        extras.bind("a", " Ctrl+K ", Arc::new(Nothing));
        assert!(extras.shortcut("ctrl+k").is_some());
        assert!(extras.shortcut("ctrl+j").is_none());
        assert_eq!(extras.shortcuts(), [("ctrl+k".to_string(), "a".to_string())]);

        extras.remove_owner("a");
        assert_eq!(extras.status(), Vec::<String>::new());
        assert_eq!(extras.widget_lines(), ["12:00"]);
        assert!(extras.shortcut("ctrl+k").is_none());
    }
}
