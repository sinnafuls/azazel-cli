//! The server behind `azazel remote`: serves the web page and carries the RPC protocol of a session
//! over a WebSocket, to browsers that were paired with a link.
//!
//! It knows nothing of the application. Sessions reach it through [`Sessions`]; what it adds is
//! the part that must be right whoever uses it: who may connect ([`auth`]), what they may send
//! ([`policy`]), and the limits.

mod account;
mod assets;
mod auth;
mod http;
mod limits;
mod policy;
mod preview;
mod proxy;
mod push;
mod qr;
mod server;
mod term;
#[cfg(test)]
mod testing;
mod tls;
mod totp;
mod uploads;
mod ws;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub use account::{
    AccountError, Accounts, MAX_PASSWORD, MIN_PASSWORD, SessionRecord, SignIn, SignInError, SignInRecord,
};
pub use http::valid_key;
pub use limits::{Clock, SystemClock};
pub use policy::{Grants, check, command_decided, confine, policy};
pub use qr::{qr_matrix, qr_svg};
pub use server::Server;
pub use tls::server_config;

/// The one-time code of `step`, as an authenticator app shows it. For tests of programs that sign in
/// with one.
#[doc(hidden)]
pub fn totp_code(secret: &[u8], step: u64) -> String {
    totp::code(secret, step)
}

/// The seconds one code lasts.
#[doc(hidden)]
pub const TOTP_STEP_SECS: u64 = totp::STEP_SECS;

/// What a paired device may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Watch only.
    View,
    /// Watch, answer and steer.
    Control,
}

/// Where a session lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The session of a terminal UI that shares itself.
    Terminal,
    /// A background session.
    Background,
}

/// One session, as the list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub name: Option<String>,
    pub kind: Kind,
    pub state: String,
    pub cwd: String,
    pub cost_usd: Option<f64>,
    pub mode: Option<String>,
    /// RFC 3339.
    pub started: String,
    /// Why the last run failed, until the next one starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How many sub-agents are at work.
    #[serde(default)]
    pub agents: u32,
    /// The connected machine whose files and commands it uses; `None` is the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// A connection to one session: the lines it sends (`hello` first) and a way to send it lines.
pub struct Conn {
    pub frames: mpsc::Receiver<String>,
    pub commands: mpsc::Sender<String>,
}

/// One shell in a session's folder, as a browser's terminal drives it.
pub trait TermHandle: Send + Sync {
    /// What to draw to reach the screen as it is now, the screen's `(rows, columns)`, and the
    /// output from then on. A receiver that falls behind loses chunks and must attach again.
    fn attach(&self) -> (Vec<u8>, (u16, u16), tokio::sync::broadcast::Receiver<Vec<u8>>);
    /// Types bytes as they are. False when the shell has ended.
    fn input(&self, bytes: &[u8]) -> bool;
    fn resize(&self, rows: u16, columns: u16);
    fn running(&self) -> bool;
    /// Ends the shell.
    fn close(&self);
    /// Whether the shell runs on another computer (a connected PC), which has its own cap.
    fn on_machine(&self) -> bool {
        false
    }
}

/// A session a browser asks to start.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NewSession {
    /// The directory it works in; `~` stands for the home directory. Not needed with `resume`,
    /// which works where the earlier session did.
    #[serde(default)]
    pub cwd: String,
    /// The first message; without one the session waits for the browser.
    #[serde(default)]
    pub prompt: Option<String>,
    /// The permission mode; the configured one when not given.
    #[serde(default)]
    pub mode: Option<String>,
    /// A name for the request: the same request sent again starts nothing and answers with the
    /// session the first one started.
    #[serde(default)]
    pub request_id: Option<String>,
    /// The id of an earlier session (one of `POST /api/history`) to go on with instead of
    /// starting a new one. When a background session has it open already, that one is answered.
    #[serde(default)]
    pub resume: Option<String>,
    /// Says yes to the question of an untrusted folder, on a server nobody sits at (`azazel
    /// serve`): without it such a folder is answered with [`StartError::NeedsTrust`].
    #[serde(default)]
    pub trust: bool,
    /// The id of a connected machine (`GET /api/machines`) to work on; the server when not given.
    #[serde(default)]
    pub machine: Option<String>,
}

/// One connected machine, as `GET /api/machines` lists it. Never its token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineInfo {
    pub id: String,
    pub name: String,
    pub os: String,
    pub online: bool,
    /// RFC 3339; when the machine was last connected or heard from.
    pub last_seen: Option<String>,
    /// What the machine allows: `read`, `edit` or `full`.
    pub allow: String,
    pub folders: Vec<String>,
}

/// A one-time code that pairs a machine, and when it stops working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineCode {
    pub code: String,
    /// RFC 3339.
    pub expires: String,
}

/// A machine that was paired: the token is shown to the connector once and kept only as a hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachinePaired {
    pub id: String,
    pub token: String,
    pub name: String,
}

/// The two ends of a connector's WebSocket, as text messages: what the machine sent, and what is
/// sent to it. Dropping `to_machine`'s sender ends the connection.
pub struct MachineLink {
    pub from_machine: mpsc::Sender<String>,
    pub to_machine: mpsc::Receiver<String>,
}

/// An earlier session of this machine that a browser may go on with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub name: Option<String>,
    pub cwd: String,
    /// RFC 3339.
    pub created: String,
    /// RFC 3339: the last time anything was said in it.
    pub updated: String,
    /// What was asked first, for telling sessions apart.
    pub first_prompt: Option<String>,
    pub messages: u64,
    /// The id of the background session that has it open now, when one does.
    pub running: Option<String>,
}

/// Why a session was not started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The request asks for something that is not there (a folder that does not exist).
    Invalid(String),
    /// It is not allowed, or the person at this machine said no.
    Refused(String),
    /// The folder's project is not trusted: its configuration can run commands. Starting there
    /// needs the request to confirm it with `trust: true`.
    NeedsTrust(String),
    /// It was allowed but could not be started.
    Failed(String),
    /// The machine that has to answer is not connected, or did not answer in time.
    Unavailable(String),
    /// The server already runs as many sessions as it is set to.
    TooMany(String),
}

/// What a session can be started in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    /// A project a session has worked in.
    Project,
    /// A folder of `remote.folders`.
    Root,
    /// A folder inside one of those, or anywhere when every folder is allowed.
    Dir,
}

/// One folder a browser may start a session in, or look into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// The full path, as `cwd` takes it.
    pub path: String,
    /// The path as people read it, with `~` for the home directory.
    pub name: String,
    pub kind: FolderKind,
    /// Whether its project is trusted. An untrusted one is started only once the person at
    /// this machine allows it, unless bypass is allowed.
    pub trusted: bool,
    /// Whether a session may be started in it; a folder that only leads to others may not.
    pub startable: bool,
}

/// The answer of `GET /api/folders`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Folders {
    /// The folder looked into, when one was; its parent when that may be looked into too.
    pub at: Option<String>,
    pub parent: Option<String>,
    pub folders: Vec<Folder>,
    /// Whether any folder of this machine may be typed in (bypass is allowed).
    pub anywhere: bool,
}

/// The sessions a server can reach.
#[async_trait]
pub trait Sessions: Send + Sync + 'static {
    async fn list(&self) -> Vec<SessionInfo>;
    /// Connects to a session. The error says why it cannot be reached (it may have ended).
    async fn open(&self, id: &str) -> Result<Conn, String>;
    /// Like [`Sessions::open`], but never starts a process for it: what a view device gets.
    async fn watch(&self, id: &str) -> Result<Conn, String> {
        self.open(id).await
    }
    /// Whether [`Sessions::open`] would start the session's process again (its last run was cut
    /// short), which counts as starting a session.
    async fn dormant(&self, _id: &str) -> bool {
        false
    }
    /// Whether [`Sessions::start`] can work at all; the page offers a new chat only then.
    fn can_start(&self) -> bool {
        false
    }
    /// The version of a newer release than this one, when the server knows of one (checked at
    /// most daily, on the server), and whether it runs in a container image.
    fn newer_release(&self) -> Option<(String, bool)> {
        None
    }
    /// Starts the background session `id` again when it is `lost` (its process is gone and its
    /// entry is not); answers with the id to open.
    async fn resume(&self, _id: &str) -> Result<String, StartError> {
        Err(StartError::Refused(
            "sessions cannot be resumed from here".to_string(),
        ))
    }
    /// The folders a session may be started in, or with `under` the folders inside that one.
    async fn folders(&self, _under: Option<&str>) -> Result<Folders, StartError> {
        Err(StartError::Refused(
            "new sessions cannot be started from here".to_string(),
        ))
    }
    /// Earlier sessions that may be gone on with, the most recently used first; `query` keeps
    /// those that mention it.
    async fn history(&self, _query: Option<&str>) -> Result<Vec<SavedSession>, StartError> {
        Err(StartError::Refused(
            "earlier sessions cannot be listed from here".to_string(),
        ))
    }
    /// The key bindings the page keeps for every device (action id to key combo), or none set.
    async fn keys(&self) -> Result<std::collections::BTreeMap<String, String>, StartError> {
        Ok(Default::default())
    }
    /// Changes the stored key bindings: a string sets one ('' is no key), `None` puts back the
    /// default. Answers with every binding now stored.
    async fn set_keys(
        &self,
        _patch: std::collections::BTreeMap<String, Option<String>>,
    ) -> Result<std::collections::BTreeMap<String, String>, StartError> {
        Err(StartError::Refused(
            "key bindings cannot be stored from here".to_string(),
        ))
    }
    /// The messages of earlier sessions that may be gone on with that contain `query`.
    async fn search_messages(&self, _query: &str) -> Result<Vec<azazel_protocol::SessionHit>, StartError> {
        Err(StartError::Refused(
            "earlier sessions cannot be searched from here".to_string(),
        ))
    }
    /// The folder the files a browser uploads to a session working in `cwd` are saved in (its
    /// parent exists; the server makes only the folder), and the prefix of a path below it as an
    /// `@` mention resolves it from `cwd`. Never inside a `.azazel` that does not exist: that
    /// would make `cwd` a project of its own. `None`: the session takes no uploads.
    async fn uploads_folder(&self, _cwd: &str) -> Option<(std::path::PathBuf, String)> {
        None
    }
    /// Whether [`Sessions::transcribe`] can work at all; the page offers the microphone only then.
    fn can_transcribe(&self) -> bool {
        false
    }
    /// Turns a WAV recording from a browser into text with the speech-to-text this machine has set
    /// up. The error says why it could not (too long, not WAV, the service failed).
    async fn transcribe(&self, _wav: bytes::Bytes) -> Result<String, StartError> {
        Err(StartError::Refused(
            "voice input is not set up on this machine".to_string(),
        ))
    }
    /// Whether [`Sessions::terminal`] can work at all; the page offers a terminal only then.
    fn can_terminal(&self) -> bool {
        false
    }
    /// Starts a shell in `cwd`, the folder of `session`, for the device `who` (named in the
    /// record of it). The error says why there is none (no shell, no such folder).
    async fn spawn_terminal(
        &self,
        _session: &str,
        _cwd: &str,
        _size: (u16, u16),
        _who: &str,
    ) -> Result<Arc<dyn TermHandle>, String> {
        Err("terminals are not available from here".to_string())
    }
    /// A shell in the folder of the project `project`, confined to it (see [`Sessions::projects`]).
    async fn project_terminal(
        &self,
        _project: &str,
        _size: (u16, u16),
        _who: &str,
    ) -> Result<Arc<dyn TermHandle>, String> {
        Err("terminals are not available from here".to_string())
    }
    /// One directory of a project, at most 1,000 entries; `path` is relative to the project.
    async fn project_files(&self, _project: &str, _path: &str) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused("files cannot be read from here".to_string()))
    }
    /// A text file of a project, at most 1 MiB; refused when it is binary.
    async fn project_file(&self, _project: &str, _path: &str) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused("files cannot be read from here".to_string()))
    }
    /// The model providers that take a key or a sign-in, and whether each has a credential. Never
    /// a key or a token.
    async fn providers(&self) -> Result<Vec<ProviderRow>, StartError> {
        Err(StartError::Refused(
            "providers cannot be set up from here".to_string(),
        ))
    }
    /// Stores an API key for `provider`.
    async fn set_provider_key(&self, _provider: &str, _key: &str) -> Result<(), StartError> {
        Err(StartError::Refused(
            "providers cannot be set up from here".to_string(),
        ))
    }
    /// Forgets the stored key or sign-in of `provider`.
    async fn remove_provider(&self, _provider: &str) -> Result<(), StartError> {
        Err(StartError::Refused(
            "providers cannot be set up from here".to_string(),
        ))
    }
    /// Starts the browser sign-in of `provider` (as `login_begin`).
    async fn provider_login(&self, _provider: &str) -> Result<azazel_protocol::LoginBegun, StartError> {
        Err(StartError::Refused(
            "providers cannot be set up from here".to_string(),
        ))
    }
    /// Ends the sign-in `id` of `provider` with the code or address the browser ended up with (as `login_finish`).
    async fn provider_login_finish(
        &self,
        _provider: &str,
        _id: &str,
        _code_or_url: &str,
    ) -> Result<azazel_protocol::LoginRow, StartError> {
        Err(StartError::Refused(
            "providers cannot be set up from here".to_string(),
        ))
    }
    /// Starts a device sign-in of `provider` (a code the person enters on another page; `device`
    /// and `enterprise` pick the variant of a provider that has one) and answers with
    /// `{kind: "device", id, user_code, verification_uri, expires_in, interval}`. `None` when the
    /// provider signs in with a browser code instead. The server polls the provider itself.
    async fn provider_device_login(
        &self,
        _provider: &str,
        _device: bool,
        _enterprise: Option<&str>,
    ) -> Result<Option<serde_json::Value>, StartError> {
        Ok(None)
    }
    /// Where the device sign-in `id` of `provider` stands: `{status: "pending" | "done" | "expired" | "error", error?}`.
    async fn provider_device_status(
        &self,
        _provider: &str,
        _id: &str,
    ) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "providers cannot be set up from here".to_string(),
        ))
    }
    /// The folders of the server's workspaces that can be worked in, as `{"projects": [...]}`.
    async fn projects(&self) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "projects cannot be managed from here".to_string(),
        ))
    }
    /// Clones the GitHub repository `owner/repo` into the workspaces; the new project.
    async fn project_clone(&self, _repo: &str) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "projects cannot be managed from here".to_string(),
        ))
    }
    /// Makes an empty folder `name` in the workspaces; the new project.
    async fn project_mkdir(&self, _name: &str) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "projects cannot be managed from here".to_string(),
        ))
    }
    /// One git operation (`status`, `stage`, `push`, …) in the project `project`, with the
    /// arguments the page sent as a JSON object. Never a token or a credential in the answer.
    async fn project_git(
        &self,
        _project: &str,
        _op: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused("git cannot be used from here".to_string()))
    }
    /// Whether GitHub is signed in, and as whom (`{"signed_in": bool, "login": …}`).
    async fn github(&self) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "GitHub cannot be set up from here".to_string(),
        ))
    }
    /// Signs in to GitHub with a personal access token; the same answer as [`Sessions::github`].
    async fn github_sign_in(&self, _token: &str) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "GitHub cannot be set up from here".to_string(),
        ))
    }
    /// Signs out of GitHub.
    async fn github_sign_out(&self) -> Result<(), StartError> {
        Err(StartError::Refused(
            "GitHub cannot be set up from here".to_string(),
        ))
    }
    /// The repositories the signed-in account can reach, narrowed by `query`.
    async fn github_repos(&self, _query: Option<&str>) -> Result<serde_json::Value, StartError> {
        Err(StartError::Refused(
            "GitHub cannot be set up from here".to_string(),
        ))
    }
    /// The machines paired with this server.
    async fn machines(&self) -> Result<Vec<MachineInfo>, StartError> {
        Err(StartError::Refused(
            "connected machines are not available here".to_string(),
        ))
    }
    /// Mints a code a machine pairs with.
    async fn machine_code(&self) -> Result<MachineCode, StartError> {
        Err(StartError::Refused(
            "connected machines are not available here".to_string(),
        ))
    }
    /// Pairs a machine with a code. A code that does not work is `Err(Invalid)`, which the
    /// server counts against the caller's address.
    async fn machine_pair(&self, _code: &str, _name: &str, _os: &str) -> Result<MachinePaired, StartError> {
        Err(StartError::Refused(
            "connected machines are not available here".to_string(),
        ))
    }
    /// Forgets a machine and tells its connector to stop.
    async fn machine_revoke(&self, _id: &str) -> Result<(), StartError> {
        Err(StartError::Refused(
            "connected machines are not available here".to_string(),
        ))
    }
    /// Takes the WebSocket of the machine that owns `token`. `Err(Invalid)` is an unknown token.
    async fn machine_attach(&self, _token: &str) -> Result<MachineLink, StartError> {
        Err(StartError::Refused(
            "connected machines are not available here".to_string(),
        ))
    }
    /// The folders of a connected machine, or those inside `under`.
    async fn machine_folders(&self, _machine: &str, _under: Option<&str>) -> Result<Folders, StartError> {
        Err(StartError::Refused(
            "connected machines are not available here".to_string(),
        ))
    }
    /// Starts a session and answers with its id.
    async fn start(&self, _new: NewSession) -> Result<String, StartError> {
        Err(StartError::Refused(
            "new sessions cannot be started from here".to_string(),
        ))
    }
}

/// One row of `GET /api/providers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    pub signed_in: bool,
    /// The account of a sign-in that is not the default one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// Who may sign in.
pub enum Login {
    /// Single-use pairing links, as `azazel remote` hands out.
    Pairing,
    /// The one account of `azazel serve`: user name and password. There are no pairing links.
    Accounts(Arc<Accounts>),
}

pub struct Options {
    pub login: Login,
    /// Addresses and ranges (`172.18.0.0/16`) of proxies in front of the server. `X-Forwarded-For`
    /// and `X-Forwarded-Proto` are believed only from these.
    pub trusted_proxies: Vec<String>,
    /// Serves HTTPS when set; see [`server_config`].
    pub tls: Option<Arc<rustls::ServerConfig>>,
    pub bind: IpAddr,
    /// Tried first; when it is taken the next nine are. 0 lets the system choose.
    pub port: u16,
    /// The address of a tunnel or proxy in front of the server: the origin of links, and an
    /// origin and host the server accepts.
    pub public_url: Option<String>,
    /// Where the key that signs web pushes is kept; without it the server offers no push.
    pub push_dir: Option<std::path::PathBuf>,
    pub link_ttl: Duration,
    pub device_ttl: Duration,
    pub redact: bool,
    pub allow_bypass: bool,
    /// `[remote] full_access`: a control device may do all the terminal can. A view device stays
    /// view-only.
    pub full_access: bool,
    /// `[remote] view_browser`: a view device may watch the agents' browser.
    pub view_browser: bool,
    /// `[remote] view_files`: a view device may read the session's files (`list_tree`, `read_file`, `session_diff`, `git_status`, `git_log`, `git_show`).
    pub view_files: bool,
    /// Whether a configuration key may be set by a project only once it is trusted (and so is
    /// not for a browser to change either).
    pub gated: fn(&str) -> bool,
}

/// A pairing link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub url: String,
    pub access: Access,
    /// RFC 3339.
    pub expires: String,
}
