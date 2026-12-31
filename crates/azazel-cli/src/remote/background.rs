//! The background sessions of this machine, as the sessions a remote server can reach.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::MAIN_SEPARATOR;
use std::sync::Arc;

use async_trait::async_trait;
use azazel_core::Paths;
use azazel_remote::{
    Conn, Folders, Kind, NewSession, ProviderRow, SavedSession, SessionInfo, Sessions, StartError, TermHandle,
};
use clap::Parser;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::start::{Ask, Rules, host_args};
use crate::cli::Cli;
use crate::detach::{revive, socket};
use crate::running;

/// Frames that may wait for a browser; the socket closes the browser that lets 4096 pile up.
const QUEUE: usize = 8192;

pub struct BackgroundSessions {
    paths: Paths,
    redact: bool,
    /// The options `azazel remote` was started with, which a session it starts is started with.
    carried: Vec<OsString>,
    /// The environment and `--set` overrides the server was started with, for the settings
    /// these sessions read; never trusted, so a project's gated settings do not count.
    load: azazel_core::config::LoadOptions,
    /// Where a browser may start a session.
    rules: Rules,
    /// The terminal that allows a session in a folder nobody trusted; none without one.
    asks: Option<mpsc::Sender<Ask>>,
    /// The background sessions browsers started through this server, for the note on quitting.
    started: std::sync::Mutex<Vec<String>>,
    /// How many background sessions may run at once.
    max_sessions: std::sync::atomic::AtomicUsize,
    /// The ids of the saved sessions browsers started or went on with through this server: they
    /// may be gone on with again wherever they work.
    owned: std::sync::Mutex<Vec<String>>,
    /// The connected machines, when this is a hosted server.
    #[cfg(feature = "serve")]
    machines: std::sync::OnceLock<Arc<crate::serve::machines::Machines>>,
    /// Whether the daily check for a newer release may run.
    update_check: bool,
    /// Unix seconds of the last time this server started the update check, so that a burst of
    /// page loads starts one.
    update_asked: std::sync::atomic::AtomicU64,
    /// Held while a session is gone on with, so that two requests for one session start one host.
    resuming: tokio::sync::Mutex<()>,
    /// Sessions that were open in a terminal and are gone on with in a copy: the original's id,
    /// with the host that has the copy and the copy's id.
    copies: std::sync::Mutex<BTreeMap<String, (String, String)>>,
    /// Held from counting the running sessions until the new one is started, so that parallel starts
    /// cannot pass `max_sessions` together.
    starting: tokio::sync::Mutex<()>,
    /// Held while the key bindings are read, changed and written.
    keys_file: tokio::sync::Mutex<()>,
    /// Browser sign-ins that wait for their code.
    logins: crate::login::PendingLogins,
    /// Device sign-ins the server polls for.
    devices: crate::login::DeviceLogins,
    /// Locks of projects and the repository list of GitHub.
    projects: super::projects::State,
    /// The shells of browsers' terminals; apart from the agents' own, so that they share no cap.
    terminals: Arc<azazel_tools::Terminals>,
    /// The config and credentials speech-to-text uses, read once when the server starts (the
    /// project is not trusted: its `stt_command` does not count).
    #[cfg(feature = "voice")]
    speech: Option<(azazel_core::Config, azazel_ai::Credentials)>,
}

/// A shell of the terminal in a browser's page.
struct Shell(Arc<azazel_tools::Terminal>);

impl TermHandle for Shell {
    fn attach(&self) -> (Vec<u8>, (u16, u16), tokio::sync::broadcast::Receiver<Vec<u8>>) {
        self.0.attach()
    }
    fn input(&self, bytes: &[u8]) -> bool {
        self.0.input(bytes)
    }
    fn resize(&self, rows: u16, columns: u16) {
        self.0.resize(rows, columns);
    }
    fn running(&self) -> bool {
        self.0.running()
    }
    fn close(&self) {
        self.0.stop();
    }
}

fn login_error(e: crate::login::LoginError) -> StartError {
    match e {
        crate::login::LoginError::Invalid(text) => StartError::Invalid(text),
        crate::login::LoginError::Failed(text) => StartError::Failed(text),
    }
}

/// A key or login that could not be written or forgotten: the detail (a path, an OS error) goes to
/// the log, not to the browser. "There is nothing stored" is the caller's to know, so it is 400.
fn failed_write(e: String) -> StartError {
    if e.starts_with("there is no stored") {
        return StartError::Invalid(e);
    }
    tracing::warn!("providers: {e}");
    StartError::Failed("the credentials file could not be updated; see the server's log".to_string())
}

/// The provider `id`, or why there is none.
fn pick(
    providers: Vec<azazel_ai::providers::presets::ProviderConfig>,
    id: &str,
) -> Result<azazel_ai::providers::presets::ProviderConfig, StartError> {
    providers
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| StartError::Invalid(format!("`{id}` is not a provider that takes a key or a login")))
}

impl BackgroundSessions {
    /// The secret-file rules the tools use, from the server's own configuration.
    fn secret_check(&self) -> Result<impl Fn(&std::path::Path) -> bool + Send + Sync + 'static, StartError> {
        let loaded = azazel_core::config::Config::load(&self.paths, &self.load).map_err(|e| {
            tracing::warn!("files: the configuration could not be read: {e}");
            StartError::Failed("the configuration could not be read; see the server's log".to_string())
        })?;
        let state = azazel_core::permissions::PermissionState::new(&self.paths, &loaded)
            .map_err(StartError::Failed)?;
        Ok(move |path: &std::path::Path| state.is_secret(path))
    }

    /// A session whose files and commands are on a connected machine. The agent itself runs
    /// here, in a folder of its own for its settings; only tool calls go to the machine.
    #[cfg(feature = "serve")]
    async fn start_on_machine(&self, machine: &str, new: NewSession) -> Result<String, StartError> {
        if new.resume.is_some() {
            return Err(StartError::Refused(
                "a session on a machine cannot be resumed yet".to_string(),
            ));
        }
        let registry = self.machine_registry()?;
        registry.check_start(machine, new.cwd.trim())?;
        // The PC judges the folder itself, as it does for the folder picker: through links, not
        // protected, not its home. The text check above cannot see `..` or a link out.
        let listed = registry
            .fs(machine, "dirs", "", new.cwd.trim(), registry.wait())
            .await
            .map_err(|e| match e {
                StartError::Invalid(why) => StartError::Refused(why),
                other => other,
            })?;
        // The folder as the PC resolved it, not as the page spelled it.
        let cwd = listed["at"].as_str().unwrap_or(new.cwd.trim()).to_string();
        let home = &self.paths.home;
        let dir = home.join("machines").join(machine);
        std::fs::create_dir_all(dir.join(".azazel")).map_err(|e| StartError::Failed(e.to_string()))?;
        let _starting = self.starting.lock().await;
        let id = crate::detach::new_id(home);
        if let Some(request) = &new.request_id {
            match running::claim_request(home, request, &id) {
                Ok(Ok(())) => {}
                Ok(Err(started)) => return Ok(started),
                Err(e) => return Err(StartError::Failed(format!("cannot note the request: {e}"))),
            }
        }
        if let Err(e) = self.room().await {
            if let Some(request) = &new.request_id {
                running::release_request(home, request);
            }
            return Err(e);
        }
        let mut args = host_args(&self.carried, &dir, &new, false, &id, None);
        // After the global flags, before `host`.
        let at = args.iter().position(|a| a == "host").unwrap_or(args.len());
        let extra = ["--machine", machine, "--machine-cwd", cwd.as_str()].map(OsString::from);
        args.splice(at..at, extra);
        // What proves to the hub that this process is the session it names (see `Machines::bound`).
        let secret = registry.secret_for(&id);
        match crate::detach::start_with_env(
            home,
            args,
            &id,
            vec![(crate::connect::SECRET_ENV.to_string(), secret)],
        )
        .await
        {
            Ok(()) => {
                self.note_started(&id);
                Ok(id)
            }
            Err(e) => {
                if let Some(request) = &new.request_id {
                    running::release_request(home, request);
                }
                Err(StartError::Failed(e))
            }
        }
    }

    /// The providers and the credentials file, read afresh so that a changed configuration counts.
    async fn provider_setup(
        &self,
    ) -> Result<
        (
            Vec<azazel_ai::providers::presets::ProviderConfig>,
            azazel_ai::Credentials,
        ),
        StartError,
    > {
        let (paths, load) = (self.paths.clone(), self.load.clone());
        tokio::task::spawn_blocking(move || {
            let config = azazel_core::config::Config::load(&paths, &load)
                .map_err(|e| {
                    tracing::warn!("providers: the configuration could not be read: {e}");
                    StartError::Failed(
                        "the configuration could not be read; see the server's log".to_string(),
                    )
                })?
                .config;
            let providers = crate::login::key_providers(&config).map_err(|e| {
                tracing::warn!("providers: {e}");
                StartError::Failed("the providers could not be listed; see the server's log".to_string())
            })?;
            Ok((providers, crate::app::credentials(&paths, false)))
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?
    }

    pub fn new(
        paths: Paths,
        redact: bool,
        carried: Vec<OsString>,
        rules: Rules,
        asks: Option<mpsc::Sender<Ask>>,
        mut load: azazel_core::config::LoadOptions,
    ) -> Arc<BackgroundSessions> {
        load.trusted = false;
        let logs = paths.home.join("remote-terminals");
        #[cfg(feature = "voice")]
        let speech = azazel_core::config::Config::load(&paths, &load)
            .ok()
            .map(|loaded| (loaded.config, crate::app::credentials(&paths, false)));
        let update_check = azazel_core::config::Config::load(&paths, &load)
            .map(|loaded| crate::update::checks_enabled(loaded.config.update.check))
            .unwrap_or(false);
        Arc::new(BackgroundSessions {
            update_check,
            update_asked: std::sync::atomic::AtomicU64::new(0),
            paths,
            redact,
            carried,
            load,
            rules,
            asks,
            started: std::sync::Mutex::default(),
            max_sessions: std::sync::atomic::AtomicUsize::new(usize::MAX),
            owned: std::sync::Mutex::default(),
            #[cfg(feature = "serve")]
            machines: std::sync::OnceLock::new(),
            resuming: tokio::sync::Mutex::new(()),
            copies: std::sync::Mutex::default(),
            starting: tokio::sync::Mutex::new(()),
            keys_file: tokio::sync::Mutex::new(()),
            logins: crate::login::PendingLogins::default(),
            devices: crate::login::DeviceLogins::default(),
            projects: super::projects::State::default(),
            terminals: Arc::new(azazel_tools::Terminals::new(logs).for_browser()),
            #[cfg(feature = "voice")]
            speech,
        })
    }

    /// Limits how many background sessions may run at once (`[serve] max_sessions`).
    pub fn set_max_sessions(&self, max: usize) {
        self.max_sessions.store(max, std::sync::atomic::Ordering::Relaxed);
    }

    /// Refuses with `TooMany` when `[serve] max_sessions` background sessions are running.
    async fn room(&self) -> Result<(), StartError> {
        let max = self.max_sessions.load(std::sync::atomic::Ordering::Relaxed);
        let home = self.paths.home.clone();
        let running = tokio::task::spawn_blocking(move || {
            running::list(&home).iter().filter(|e| !e.interrupted()).count()
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?;
        if running >= max {
            return Err(StartError::TooMany(format!(
                "{running} sessions are running; stop one or raise [serve] max_sessions"
            )));
        }
        Ok(())
    }

    /// Makes the connected machines part of what this server offers.
    #[cfg(feature = "serve")]
    pub fn set_machines(&self, machines: Arc<crate::serve::machines::Machines>) {
        let _ = self.machines.set(machines);
    }

    #[cfg(feature = "serve")]
    fn machine_registry(&self) -> Result<&Arc<crate::serve::machines::Machines>, StartError> {
        self.machines
            .get()
            .ok_or_else(|| StartError::Refused("connected machines are not available here".to_string()))
    }

    /// The background session that has the saved session `session_id` open, if one does: or
    /// the copy of it, for as long as the original stays open in a terminal.
    async fn host_of(&self, session_id: &str) -> Result<Option<String>, StartError> {
        let (home, session) = (self.paths.home.clone(), session_id.to_string());
        let copy = self
            .copies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned();
        tokio::task::spawn_blocking(move || {
            running::host_of(&home, &session).or_else(|| {
                let (host, copy) = copy?;
                // It may have ended, or moved on to another session since.
                let there = running::host_of(&home, &copy)? == host;
                (there && running::claimed(&home, &session)).then_some(host)
            })
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))
    }

    /// Notes a background session a browser has through this server, for the note on quitting.
    fn note_started(&self, id: &str) {
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !started.iter().any(|known| known == id) {
            started.push(id.to_string());
        }
    }

    fn owned(&self) -> Vec<String> {
        self.owned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn own(&self, session_id: String) {
        let mut owned = self
            .owned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !owned.contains(&session_id) {
            owned.push(session_id);
        }
    }

    /// The sessions browsers started through this server that are still running, oldest first.
    pub fn still_running(&self) -> Vec<running::Entry> {
        let started = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        running::list_with(&self.paths.home, true)
            .into_iter()
            .filter(|entry| started.contains(&entry.id) && entry.alive(&self.paths.home))
            .collect()
    }
}

/// Where a session working in `cwd` gets its uploads: `<project root>/.azazel/uploads` when the
/// project root already has a `.azazel` (it is never made: a folder with one is a project of its
/// own), else `uploads` in the home's data for that project. The prefix is how an `@` mention
/// resolves a file there from `cwd`: relative inside `cwd`, absolute elsewhere.
pub(crate) fn uploads_folder(home: &Paths, cwd: &str) -> Option<(std::path::PathBuf, String)> {
    let paths = Paths::discover(std::path::Path::new(cwd), Some(&home.home.to_string_lossy()));
    // Not through a link or a junction: a clone could carry one that leads out of the project.
    let ours = paths.project_root.join(".azazel");
    let plain = std::fs::symlink_metadata(&ours).is_ok_and(|meta| meta.is_dir());
    let dir = if plain {
        ours.join("uploads")
    } else {
        std::fs::create_dir_all(&paths.project_data).ok()?;
        paths.project_data.join("uploads")
    };
    let shown = match dir.strip_prefix(&paths.cwd) {
        Ok(inside) => format!("{}/", inside.to_string_lossy().replace(MAIN_SEPARATOR, "/")),
        Err(_) => format!("{}/", dir.to_string_lossy().replace(MAIN_SEPARATOR, "/")),
    };
    Some((dir, shown))
}

/// Transcribes a browser's recording with the speech-to-text of the config of `paths`.
#[cfg(feature = "voice")]
pub(crate) async fn transcribe(
    voice: &azazel_core::Config,
    credentials: &azazel_ai::Credentials,
    wav: bytes::Bytes,
) -> Result<String, StartError> {
    use crate::voice::{UploadError, transcribe_upload};
    transcribe_upload(voice, credentials, &wav)
        .await
        .map_err(|e| match e {
            UploadError::Invalid(why) => StartError::Invalid(why),
            UploadError::Failed(why) => StartError::Failed(why),
        })
}

impl BackgroundSessions {
    /// The session `id` as it is listed now; a lost one is not reached by opening it.
    async fn entry(&self, id: &str) -> Result<running::Entry, String> {
        let home = self.paths.home.clone();
        let wanted = id.to_string();
        let found = tokio::task::spawn_blocking(move || {
            running::list_with(&home, true)
                .into_iter()
                .find(|e| e.id == wanted)
        })
        .await
        .map_err(|e| e.to_string())?;
        let entry = found.ok_or_else(|| format!("no background session {id}"))?;
        if entry.state == running::LOST {
            return Err(format!("the background session {id} was lost: resume it"));
        }
        Ok(entry)
    }

    /// Connects to the running session of `entry`.
    async fn connect(&self, entry: running::Entry) -> Result<Conn, String> {
        let (mut reader, mut writer) = socket::connect(&entry.socket)
            .await
            .map_err(|e| format!("cannot reach the background session {}: {e}", entry.id))?;
        let (frames_tx, frames) = mpsc::channel::<String>(QUEUE);
        let (commands, mut commands_rx) = mpsc::channel::<String>(64);
        let redact = self.redact;
        tokio::spawn(async move {
            let mut line = String::new();
            loop {
                line.clear();
                let read = tokio::select! {
                    _ = frames_tx.closed() => return,
                    read = reader.read_line(&mut line) => read,
                };
                if !matches!(read, Ok(n) if n > 0) {
                    return;
                }
                let text = line.trim_end();
                if text.is_empty() {
                    continue;
                }
                let text = for_page(text, redact);
                if frames_tx.send(text).await.is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Some(line) = commands_rx.recv().await {
                let mut line = for_session(&line, redact);
                line.push('\n');
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                    return;
                }
            }
        });
        Ok(Conn { frames, commands })
    }
}

#[async_trait]
impl Sessions for BackgroundSessions {
    fn can_terminal(&self) -> bool {
        true
    }

    async fn spawn_terminal(
        &self,
        session: &str,
        cwd: &str,
        size: (u16, u16),
        who: &str,
    ) -> Result<Arc<dyn TermHandle>, String> {
        let dir = std::path::PathBuf::from(cwd);
        if !dir.is_dir() {
            return Err(format!("{cwd} is not a folder on this machine"));
        }
        let configured = azazel_core::config::Config::load(&self.paths, &self.load)
            .map(|loaded| loaded.config.tools.shell)
            .unwrap_or_default();
        let shell = azazel_core::process::Shell::resolve(&configured);
        // An interactive shell, replacing the one that runs the line.
        let command = shell.interactive_command();
        let terminal = self.terminals.start(
            &shell,
            &command,
            &dir,
            &[],
            // Whoever opens a shell here is not given the server's own sign-in.
            &crate::detach::SERVER_SECRETS,
            "browser",
            azazel_core::config::ProcessPriority::default(),
        )?;
        terminal.resize(size.0, size.1);
        // Where the person at this machine sees who has a shell on it.
        tracing::info!("{who} opened a terminal in {cwd} (session {session})");
        Ok(Arc::new(Shell(terminal)))
    }

    async fn project_terminal(
        &self,
        project: &str,
        size: (u16, u16),
        who: &str,
    ) -> Result<Arc<dyn TermHandle>, String> {
        #[cfg(feature = "serve")]
        if let Some((machine, root)) = crate::serve::machines::parse_project(project) {
            let hub = self
                .machine_registry()
                .map_err(|_| "no connected machines here".to_string())?;
            let term = hub.open_pty(&machine, &root, size).await?;
            tracing::info!("{who} opened a terminal on machine {machine} in {root}");
            return Ok(term);
        }
        let dir = super::projects::folder_of(&self.rules, project)
            .await
            .map_err(|_| "there is no such project".to_string())?;
        self.spawn_terminal(project, &dir.to_string_lossy(), size, who)
            .await
    }

    async fn project_files(&self, project: &str, path: &str) -> Result<Value, StartError> {
        #[cfg(feature = "serve")]
        if let Some((machine, root)) = crate::serve::machines::parse_project(project) {
            return self
                .machine_registry()?
                .fs(&machine, "list", &root, path, std::time::Duration::ZERO)
                .await;
        }
        let secret = self.secret_check()?;
        super::projects::files(&self.rules, secret, project, path, false).await
    }

    async fn project_file(&self, project: &str, path: &str) -> Result<Value, StartError> {
        #[cfg(feature = "serve")]
        let mut file = if let Some((machine, root)) = crate::serve::machines::parse_project(project) {
            self.machine_registry()?
                .fs(&machine, "file", &root, path, std::time::Duration::ZERO)
                .await?
        } else {
            let secret = self.secret_check()?;
            super::projects::files(&self.rules, secret, project, path, true).await?
        };
        #[cfg(not(feature = "serve"))]
        let mut file = {
            let secret = self.secret_check()?;
            super::projects::files(&self.rules, secret, project, path, true).await?
        };
        // The page shows what the redaction of its other frames hides.
        if self.redact
            && let Some(text) = file["text"].as_str()
        {
            file["text"] = Value::String(azazel_tui::text::redact(text).into_owned());
        }
        Ok(file)
    }

    async fn uploads_folder(&self, cwd: &str) -> Option<(std::path::PathBuf, String)> {
        uploads_folder(&self.paths, cwd)
    }

    #[cfg(feature = "voice")]
    fn can_transcribe(&self) -> bool {
        self.speech
            .as_ref()
            .is_some_and(|(config, _)| crate::voice::stt::configured(&config.voice))
    }

    #[cfg(feature = "voice")]
    async fn transcribe(&self, wav: bytes::Bytes) -> Result<String, StartError> {
        match &self.speech {
            Some((config, credentials)) => transcribe(config, credentials, wav).await,
            None => Err(StartError::Refused(
                "voice input is not set up on this machine".into(),
            )),
        }
    }

    async fn list(&self) -> Vec<SessionInfo> {
        let home = self.paths.home.clone();
        // Entries whose process is gone show as `lost`, for a resume.
        let entries = tokio::task::spawn_blocking(move || running::list_with(&home, true))
            .await
            .unwrap_or_default();
        entries
            .into_iter()
            .map(|entry| SessionInfo {
                id: entry.id,
                name: entry.name,
                kind: Kind::Background,
                state: entry.state,
                cwd: entry.cwd.display().to_string(),
                cost_usd: entry.cost_usd,
                mode: entry.mode,
                started: entry.started,
                error: entry.last_error,
                agents: entry.agents,
                machine: entry
                    .args
                    .windows(2)
                    .find(|w| w[0] == "--machine")
                    .map(|w| w[1].clone()),
            })
            .collect()
    }

    async fn dormant(&self, id: &str) -> bool {
        self.entry(id).await.is_ok_and(|entry| entry.interrupted())
    }

    async fn watch(&self, id: &str) -> Result<Conn, String> {
        let entry = self.entry(id).await?;
        if entry.interrupted() {
            return Err(
                "it stopped in the middle of a run: a device with full control starts it again by opening it"
                    .to_string(),
            );
        }
        self.connect(entry).await
    }

    async fn open(&self, id: &str) -> Result<Conn, String> {
        let mut entry = self.entry(id).await?;
        if entry.interrupted() {
            // Its process died in the middle of a run: it starts again where it stopped.
            let _starting = self.starting.lock().await;
            // Another client may have started it while this one waited.
            entry = self.entry(id).await?;
            if entry.interrupted() {
                self.room().await.map_err(|e| match e {
                    StartError::TooMany(why) => why,
                    _ => "the sessions could not be counted".to_string(),
                })?;
                let cli = Cli::parse_from(["azazel"]);
                entry = revive(&cli, &self.paths, &entry).await?;
            }
        }
        self.connect(entry).await
    }

    fn newer_release(&self) -> Option<(String, bool)> {
        if !self.update_check {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        let last = self.update_asked.load(std::sync::atomic::Ordering::Relaxed);
        if now.saturating_sub(last) >= 24 * 60 * 60
            && self
                .update_asked
                .compare_exchange(
                    last,
                    now,
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                )
                .is_ok()
        {
            crate::update::check_in_background(&self.paths, false);
        }
        let latest = crate::update::newer(&self.paths)?;
        Some((latest, std::env::var_os("AZAZEL_IN_CONTAINER").is_some()))
    }

    async fn resume(&self, id: &str) -> Result<String, StartError> {
        let home = self.paths.home.clone();
        let wanted = id.to_string();
        let found = tokio::task::spawn_blocking(move || {
            running::list_with(&home, true)
                .into_iter()
                .find(|e| e.id == wanted && e.state == running::LOST)
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?;
        let entry = found.ok_or_else(|| StartError::Invalid(format!("no lost session {id}")))?;
        if entry.args.iter().any(|arg| arg == "--machine") {
            return Err(StartError::Refused(
                "a session on a PC cannot be resumed yet".to_string(),
            ));
        }
        // The same rules as a start decide whether the session may be gone on with, with the
        // trust and mode of the run that was lost: an untrusted one is asked about again. The
        // dead host's files go first; its session lock stays, as the new host takes it over.
        let new = NewSession {
            resume: Some(entry.session_id.clone()),
            trust: entry.args.iter().any(|arg| arg == "--trust"),
            mode: entry.mode.clone(),
            ..NewSession::default()
        };
        let _ = std::fs::remove_file(running::entry_file(&self.paths.home, &entry.id));
        let _ = std::fs::remove_file(running::host_lock(&self.paths.home, &entry.id));
        match self.start(new).await {
            Ok(started) => Ok(started),
            Err(e) => {
                let _ = entry.write(&self.paths.home);
                Err(e)
            }
        }
    }

    fn can_start(&self) -> bool {
        true
    }

    async fn folders(&self, under: Option<&str>) -> Result<Folders, StartError> {
        let (rules, under) = (self.rules.clone(), under.map(str::to_string));
        tokio::task::spawn_blocking(move || rules.folders(under.as_deref()))
            .await
            .map_err(|e| StartError::Failed(e.to_string()))?
    }

    async fn providers(&self) -> Result<Vec<ProviderRow>, StartError> {
        let (providers, credentials) = self.provider_setup().await?;
        tokio::task::spawn_blocking(move || {
            let stored = credentials.load();
            let logins = credentials.logins();
            providers
                .into_iter()
                .map(|p| {
                    let account = logins
                        .iter()
                        .find(|l| l.provider == p.id && l.label != "default")
                        .map(|l| l.label.clone());
                    let signed_in = stored.contains_key(&p.id)
                        || logins.iter().any(|l| l.provider == p.id)
                        || p.api_key_env
                            .iter()
                            .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
                        || p.api_key_command.is_some()
                        || p.api_key.is_some()
                        || credentials
                            .source(&p)
                            .is_some_and(|s| !s.starts_with("auth.json"));
                    ProviderRow {
                        id: p.id,
                        name: p.name,
                        signed_in,
                        account,
                    }
                })
                .collect()
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))
    }

    async fn set_provider_key(&self, provider: &str, key: &str) -> Result<(), StartError> {
        let (providers, credentials) = self.provider_setup().await?;
        let provider = pick(providers, provider)?;
        let key = key.to_string();
        if key.trim().is_empty() {
            return Err(StartError::Invalid("no key given".to_string()));
        }
        tokio::task::spawn_blocking(move || crate::login::store_key(&credentials, &provider, &key, None))
            .await
            .map_err(|e| StartError::Failed(e.to_string()))?
            .map(|_| ())
            .map_err(failed_write)
    }

    async fn remove_provider(&self, provider: &str) -> Result<(), StartError> {
        let (providers, credentials) = self.provider_setup().await?;
        let provider = pick(providers, provider)?;
        tokio::task::spawn_blocking(move || crate::login::forget_key(&credentials, &provider.id))
            .await
            .map_err(|e| StartError::Failed(e.to_string()))?
            .map(|_| ())
            .map_err(failed_write)
    }

    async fn provider_login(&self, provider: &str) -> Result<azazel_protocol::LoginBegun, StartError> {
        let (providers, _) = self.provider_setup().await?;
        crate::login::begin_login(
            &self.logins,
            &providers,
            provider,
            azazel_ai::credentials::now_ms(),
        )
        .await
        .map_err(login_error)
    }

    async fn provider_device_login(
        &self,
        provider: &str,
        device: bool,
        enterprise: Option<&str>,
    ) -> Result<Option<Value>, StartError> {
        let (providers, credentials) = self.provider_setup().await?;
        self.devices
            .begin(&Arc::new(credentials), &providers, provider, device, enterprise)
            .await
            .map_err(login_error)
    }

    async fn provider_device_status(&self, provider: &str, id: &str) -> Result<Value, StartError> {
        self.devices.status(provider, id).map_err(login_error)
    }

    async fn provider_login_finish(
        &self,
        provider: &str,
        id: &str,
        code_or_url: &str,
    ) -> Result<azazel_protocol::LoginRow, StartError> {
        let (providers, credentials) = self.provider_setup().await?;
        crate::login::finish_login(
            &self.logins,
            &Arc::new(credentials),
            &providers,
            id,
            code_or_url,
            Some(provider),
            azazel_ai::credentials::now_ms(),
        )
        .await
        .map_err(login_error)
    }

    async fn projects(&self) -> Result<Value, StartError> {
        #[allow(unused_mut)]
        let mut listed = super::projects::projects(&self.rules).await?;
        // The folders of each PC that is online, as projects whose files and terminal go through it.
        #[cfg(feature = "serve")]
        if let (Some(hub), Some(rows)) = (self.machines.get(), listed["projects"].as_array_mut()) {
            for machine in hub.list().into_iter().filter(|m| m.online) {
                for folder in &machine.folders {
                    rows.push(serde_json::json!({
                        "id": crate::serve::machines::project_id(&machine.id, folder),
                        "name": format!("{}: {folder}", machine.name),
                        "git": false,
                        "modified": null,
                        "machine": machine.id,
                    }));
                }
            }
        }
        Ok(listed)
    }

    async fn project_clone(&self, repo: &str) -> Result<Value, StartError> {
        super::projects::clone(&self.projects, &self.rules, repo).await
    }

    async fn project_mkdir(&self, name: &str) -> Result<Value, StartError> {
        super::projects::mkdir(&self.rules, name).await
    }

    async fn project_git(&self, project: &str, op: &str, args: Value) -> Result<Value, StartError> {
        super::projects::run_git(
            &self.projects,
            &self.rules,
            project,
            op,
            args,
            &super::projects::Models {
                paths: &self.paths,
                load: &self.load,
            },
        )
        .await
    }

    async fn github(&self) -> Result<Value, StartError> {
        let home = &self.paths.home;
        let login = crate::github::signed_in(home, &crate::github::config_dir(home)).await;
        Ok(serde_json::json!({ "signed_in": login.is_some(), "login": login }))
    }

    async fn github_sign_in(&self, token: &str) -> Result<Value, StartError> {
        let home = &self.paths.home;
        self.projects.forget_repos();
        let login = crate::github::sign_in(token, home, &crate::github::config_dir(home))
            .await
            .map_err(StartError::Invalid)?;
        Ok(serde_json::json!({ "signed_in": true, "login": login }))
    }

    async fn github_sign_out(&self) -> Result<(), StartError> {
        let home = &self.paths.home;
        self.projects.forget_repos();
        crate::github::sign_out(home, &crate::github::config_dir(home))
            .await
            .map_err(StartError::Failed)
    }

    async fn github_repos(&self, query: Option<&str>) -> Result<Value, StartError> {
        let rows = self
            .projects
            .repos(query, &self.paths.home)
            .await
            .map_err(StartError::Failed)?;
        Ok(serde_json::json!({ "repos": rows }))
    }

    async fn keys(&self) -> Result<BTreeMap<String, String>, StartError> {
        let file = self.paths.home.join("web-keys.json");
        tokio::task::spawn_blocking(move || match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
                .map(|all| {
                    // What a hand edit left that the page could not have recorded is dropped.
                    all.into_iter()
                        .filter(|(id, combo)| azazel_remote::valid_key(id, combo))
                        .collect()
                })
                .map_err(|e| StartError::Failed(format!("{} is not valid: {e}", file.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
            Err(e) => Err(StartError::Failed(e.to_string())),
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))?
    }

    async fn set_keys(
        &self,
        patch: BTreeMap<String, Option<String>>,
    ) -> Result<BTreeMap<String, String>, StartError> {
        // One write at a time: each reads the file, applies its entries and replaces it.
        let _one = self.keys_file.lock().await;
        let mut all = self.keys().await?;
        for (id, combo) in patch {
            match combo {
                Some(combo) => all.insert(id, combo),
                None => all.remove(&id),
            };
        }
        let file = self.paths.home.join("web-keys.json");
        let text = serde_json::to_vec_pretty(&all).map_err(|e| StartError::Failed(e.to_string()))?;
        tokio::task::spawn_blocking(move || azazel_tools::util::write_atomic(&file, &text))
            .await
            .map_err(|e| StartError::Failed(e.to_string()))?
            .map_err(|e| StartError::Failed(e.to_string()))?;
        Ok(all)
    }

    async fn history(&self, query: Option<&str>) -> Result<Vec<SavedSession>, StartError> {
        let (rules, query) = (self.rules.clone(), query.map(str::to_string));
        let home = self.paths.home.clone();
        let (owned, redact) = (self.owned(), self.redact);
        // What was typed in a session may hold a secret, as what it says now may.
        let hide = move |text: String| match redact {
            true => azazel_tui::text::redact(&text).into_owned(),
            false => text,
        };
        tokio::task::spawn_blocking(move || {
            rules
                .saved(query.as_deref(), &owned)
                .into_iter()
                .map(|session| SavedSession {
                    running: running::host_of(&home, &session.id),
                    name: session.name.map(hide),
                    cwd: session.cwd,
                    created: session.timestamp,
                    updated: session.updated,
                    first_prompt: session.first_prompt.map(hide),
                    messages: session.messages as u64,
                    id: session.id,
                })
                .collect()
        })
        .await
        .map_err(|e| StartError::Failed(e.to_string()))
    }

    async fn search_messages(&self, query: &str) -> Result<Vec<azazel_protocol::SessionHit>, StartError> {
        let (rules, query, owned) = (self.rules.clone(), query.to_string(), self.owned());
        tokio::task::spawn_blocking(move || rules.search_messages(&query, &owned, 50))
            .await
            .map_err(|e| StartError::Failed(e.to_string()))
    }

    #[cfg(feature = "serve")]
    async fn machines(&self) -> Result<Vec<azazel_remote::MachineInfo>, StartError> {
        Ok(self.machine_registry()?.list())
    }

    #[cfg(feature = "serve")]
    async fn machine_code(&self) -> Result<azazel_remote::MachineCode, StartError> {
        Ok(self.machine_registry()?.code())
    }

    #[cfg(feature = "serve")]
    async fn machine_pair(
        &self,
        code: &str,
        name: &str,
        os: &str,
    ) -> Result<azazel_remote::MachinePaired, StartError> {
        self.machine_registry()?.pair(code, name, os)
    }

    #[cfg(feature = "serve")]
    async fn machine_revoke(&self, id: &str) -> Result<(), StartError> {
        self.machine_registry()?.revoke(id)
    }

    #[cfg(feature = "serve")]
    async fn machine_attach(&self, token: &str) -> Result<azazel_remote::MachineLink, StartError> {
        self.machine_registry()?.attach(token)
    }

    #[cfg(feature = "serve")]
    async fn machine_folders(&self, machine: &str, under: Option<&str>) -> Result<Folders, StartError> {
        self.machine_registry()?.folders(machine, under).await
    }

    async fn start(&self, mut new: NewSession) -> Result<String, StartError> {
        let home = &self.paths.home;
        #[cfg(feature = "serve")]
        if let Some(machine) = new.machine.clone() {
            return self.start_on_machine(&machine, new).await;
        }
        #[cfg(not(feature = "serve"))]
        if new.machine.is_some() {
            return Err(StartError::Refused(
                "this build has no connected machines".to_string(),
            ));
        }
        let mut resume = None;
        let mut gate = None;
        let mut resumed = None;
        if let Some(wanted) = new.resume.clone() {
            // Only a session in a folder a browser may look into, or one it started itself, is
            // found at all: an id elsewhere is answered as an id that does not exist, whether or
            // not a background session has it open.
            let (rules, owned) = (self.rules.clone(), self.owned());
            let found = tokio::task::spawn_blocking(move || rules.find_saved(&wanted, &owned))
                .await
                .map_err(|e| StartError::Failed(e.to_string()))??;
            // Open in a background session already: that one, not a second.
            if let Some(host) = self.host_of(&found.id).await? {
                self.note_started(&host);
                return Ok(host);
            }
            new.cwd = found.cwd;
            resume = Some(found.path);
            resumed = Some(found.id);
        }
        let (dir, trust) = self.rules.admit(&new, self.asks.as_ref()).await?;
        if let Some(session) = &resumed {
            // One request at a time decides whether a host has the session, so that two for the
            // same one do not start two writers of its file. Looked at again: the other may have
            // started it while this one waited for the terminal.
            gate = Some(self.resuming.lock().await);
            if let Some(host) = self.host_of(session).await? {
                self.note_started(&host);
                return Ok(host);
            }
        }
        let _starting = self.starting.lock().await;
        let id = crate::detach::new_id(home);
        if let Some(request) = &new.request_id {
            match running::claim_request(home, request, &id) {
                Ok(Ok(())) => {}
                // Sent again: the session the first one started.
                Ok(Err(started)) => return Ok(started),
                Err(e) => return Err(StartError::Failed(format!("cannot note the request: {e}"))),
            }
        }
        if let Err(e) = self.room().await {
            if let Some(request) = &new.request_id {
                running::release_request(home, request);
            }
            return Err(e);
        }
        let args = host_args(&self.carried, &dir, &new, trust, &id, resume.as_deref());
        match crate::detach::start(home, args, &id).await {
            Ok(()) => {
                self.note_started(&id);
                // What the host has open: a copy when the session was open in a terminal.
                let session = running::read_entry(home, &id).map(|entry| entry.session_id);
                if let (Some(original), Some(copy)) = (&resumed, &session)
                    && original != copy
                {
                    self.copies
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(original.clone(), (id.clone(), copy.clone()));
                }
                if let Some(session) = session.or(resumed) {
                    self.own(session);
                }
                drop(gate);
                Ok(id)
            }
            Err(e) => {
                if let Some(request) = &new.request_id {
                    running::release_request(home, request);
                }
                Err(StartError::Failed(e))
            }
        }
    }
}

/// Frames that are complete and may carry what a tool read, a model wrote or a page was called.
const COMPLETE: &[&str] = &[
    "message_end",
    "tool_start",
    "tool_end",
    "approval_request",
    "response",
    // The address and the title of the page may carry a token. The pictures are not redacted.
    "browser_state",
];

/// `line` with the secrets in its strings hidden, when it is a complete frame. Deltas are left
/// alone: `message_end` replaces them.
pub(crate) fn redacted(line: &str) -> String {
    let Ok(mut frame) = serde_json::from_str::<Value>(line) else {
        return line.to_string();
    };
    if !frame["type"]
        .as_str()
        .is_some_and(|kind| COMPLETE.contains(&kind))
    {
        return line.to_string();
    }
    if !hide(&mut frame) {
        return line.to_string();
    }
    frame.to_string()
}

/// Most bytes of a tool's text the page is sent in a `tool_end`; `get_tool_output` has the rest.
pub(crate) const PAGE_TOOL_BYTES: usize = 64 * 1024;

/// A command line as the session gets it: `get_tool_output` carries the server's `redact`
/// setting, whatever the page wrote.
fn for_session(line: &str, redact: bool) -> String {
    if !line.contains("get_tool_output") {
        return line.to_string();
    }
    let Ok(mut command) = serde_json::from_str::<Value>(line) else {
        return line.to_string();
    };
    if command["type"] != "get_tool_output" {
        return line.to_string();
    }
    command["redact"] = Value::Bool(redact);
    command.to_string()
}

/// What a page is sent for `line`: secrets hidden when `redact` is on, then the text of a
/// `tool_end` cut to [`PAGE_TOOL_BYTES`] with `truncated_bytes` set to its full size. Hiding comes
/// first so that a secret cut in two is never left half shown.
pub(crate) fn for_page(line: &str, redact: bool) -> String {
    let line = if redact { redacted(line) } else { line.to_string() };
    if line.len() <= PAGE_TOOL_BYTES || !line.contains("\"tool_end\"") {
        return line;
    }
    let Ok(mut frame) = serde_json::from_str::<Value>(&line) else {
        return line;
    };
    if frame["type"] != "tool_end" {
        return line;
    }
    let Some(blocks) = frame["output"]["content"].as_array_mut() else {
        return line;
    };
    let total: usize = blocks
        .iter()
        .filter_map(|b| b["text"].as_str())
        .map(|t| t.len() + 1)
        .sum::<usize>();
    if total.saturating_sub(1) <= PAGE_TOOL_BYTES {
        return line;
    }
    let mut budget = PAGE_TOOL_BYTES;
    for block in blocks.iter_mut() {
        let Some(text) = block["text"].as_str() else {
            continue;
        };
        if text.len() > budget {
            let mut end = budget;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            block["text"] = Value::String(text[..end].to_string());
            budget = 0;
        } else {
            budget -= text.len();
        }
    }
    frame["output"]["truncated_bytes"] = serde_json::json!(total.saturating_sub(1));
    frame.to_string()
}

/// Whether anything was hidden.
fn hide(value: &mut Value) -> bool {
    match value {
        Value::String(text) => match azazel_tui::text::redact(text) {
            std::borrow::Cow::Owned(hidden) => {
                *text = hidden;
                true
            }
            std::borrow::Cow::Borrowed(_) => false,
        },
        Value::Array(items) => items.iter_mut().fold(false, |any, item| hide(item) | any),
        Value::Object(members) => members.values_mut().fold(false, |any, item| hide(item) | any),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uploads_do_not_follow_a_linked_azazel_folder_out_of_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let paths = Paths::discover(tmp.path(), Some(&home.to_string_lossy()));
        let root = azazel_core::paths::canonical(tmp.path());
        let (repo, outside) = (root.join("repo"), root.join("outside"));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let link = repo.join(".azazel");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        // A junction needs no privilege, unlike a symlink.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([&link, &outside])
                .status()
                .unwrap()
                .success()
        );
        let (dir, _) = uploads_folder(&paths, &repo.to_string_lossy()).unwrap();
        assert!(dir.starts_with(home.join("projects")), "{dir:?}");
    }

    #[test]
    fn uploads_never_make_a_folder_a_project_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let paths = Paths::discover(tmp.path(), Some(&home.to_string_lossy()));
        let repo = azazel_core::paths::canonical(tmp.path()).join("repo");
        let sub = repo.join("crates").join("x");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(repo.join(".azazel")).unwrap();
        let (dir, shown) = uploads_folder(&paths, &sub.to_string_lossy()).unwrap();
        assert_eq!(dir, repo.join(".azazel").join("uploads"));
        assert!(
            shown.starts_with(&repo.to_string_lossy().replace(MAIN_SEPARATOR, "/")),
            "{shown}"
        );
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!sub.join(".azazel").exists());
        assert_eq!(
            Paths::discover(&sub, Some(&home.to_string_lossy())).project_root,
            repo
        );
        // A project without a `.azazel` keeps uploads in the home's data for it.
        let bare = azazel_core::paths::canonical(tmp.path()).join("bare");
        std::fs::create_dir_all(bare.join("sub")).unwrap();
        std::fs::create_dir_all(bare.join(".git")).unwrap();
        let (dir, _) = uploads_folder(&paths, &bare.join("sub").to_string_lossy()).unwrap();
        assert!(dir.starts_with(home.join("projects")), "{dir:?}");
        assert!(!bare.join(".azazel").exists() && !bare.join("sub").join(".azazel").exists());
    }

    #[test]
    fn complete_frames_lose_their_secrets_and_deltas_and_other_frames_are_left_alone() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";
        let end = format!(r#"{{"type":"tool_end","agent":"lead","output":{{"text":"KEY={key}"}}}}"#);
        let hidden = redacted(&end);
        assert!(!hidden.contains(key) && hidden.contains("redacted"), "{hidden}");
        let delta = format!(r#"{{"type":"stream","text":"{key}"}}"#);
        assert_eq!(redacted(&delta), delta);
        let plain = r#"{"type":"idle"}"#;
        assert_eq!(redacted(plain), plain);
        assert_eq!(redacted("not json"), "not json");
    }

    #[test]
    fn a_long_tool_end_is_cut_for_the_page_and_says_how_long_it_was() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";
        // A key that straddles the cut is hidden before the text is cut.
        let long = format!(
            "{} {key} {}",
            "a".repeat(PAGE_TOOL_BYTES - 20),
            "é".repeat(PAGE_TOOL_BYTES)
        );
        let end = json!({"type":"tool_end","agent":"lead","call_id":"c1","output":{"content":[{"type":"text","text":long}],"is_error":false},"duration_ms":1}).to_string();
        let line = for_page(&end, true);
        assert!(line.contains("[redacted:") && !line.contains("sk-ant-"), "{line}");
        let cut: Value = serde_json::from_str(&line).unwrap();
        let text = cut["output"]["content"][0]["text"].as_str().unwrap();
        assert!(text.len() <= PAGE_TOOL_BYTES);
        assert!(cut["output"]["truncated_bytes"].as_u64().unwrap() > PAGE_TOOL_BYTES as u64);
        // Exactly the limit is not cut.
        let exact = json!({"type":"tool_end","agent":"lead","call_id":"c1","output":{"content":[{"type":"text","text":"b".repeat(PAGE_TOOL_BYTES)}],"is_error":false},"duration_ms":1}).to_string();
        assert!(!for_page(&exact, false).contains("truncated_bytes"));
        let short = json!({"type":"tool_end","agent":"lead","call_id":"c1","output":{"content":[{"type":"text","text":"ok"}],"is_error":false},"duration_ms":1}).to_string();
        assert_eq!(for_page(&short, false), short);
    }

    #[test]
    fn the_address_and_title_of_the_agents_page_lose_a_token() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";
        let state = format!(
            r#"{{"type":"browser_state","running":true,"url":"https://x.test/cb?k={key}","title":"Key {key}","held":false,"held_by_you":false,"watchers":1}}"#
        );
        let hidden = redacted(&state);
        assert!(!hidden.contains(key) && hidden.contains("redacted"), "{hidden}");
        let frame: Value = serde_json::from_str(&hidden).unwrap();
        assert_eq!(frame["running"], true);
    }

    fn sessions(home: &std::path::Path) -> Arc<BackgroundSessions> {
        let paths = Paths::discover(home, Some(&home.display().to_string()));
        let rules = Rules::of(
            home.to_path_buf(),
            None,
            &azazel_core::config::RemoteConfig::default(),
        );
        BackgroundSessions::new(paths, false, Vec::new(), rules, None, Default::default())
    }

    #[cfg(feature = "voice")]
    #[tokio::test]
    async fn speech_config_uses_the_servers_env_and_overrides() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::discover(home.path(), Some(&home.path().display().to_string()));
        let rules = Rules::of(
            home.path().to_path_buf(),
            None,
            &azazel_core::config::RemoteConfig::default(),
        );
        let load = azazel_core::config::LoadOptions {
            trusted: true,
            overrides: "[voice]
stt = \"openai/whisper-1\""
                .parse()
                .unwrap(),
            env: vec![("AZAZEL_VOICE__LANGUAGE".into(), "de".into())],
        };
        let s = BackgroundSessions::new(paths, false, Vec::new(), rules, None, load);
        assert!(!s.load.trusted);
        let (config, _) = s.speech.as_ref().unwrap();
        assert_eq!(config.voice.stt, "openai/whisper-1");
        assert_eq!(config.voice.language, "de");
    }

    #[tokio::test]
    async fn key_bindings_round_trip_by_entry_and_survive_a_bad_file() {
        let home = tempfile::tempdir().unwrap();
        let s = sessions(home.path());
        assert!(s.keys().await.unwrap().is_empty());
        let set = |id: &str, v: Option<&str>| BTreeMap::from([(id.to_string(), v.map(String::from))]);
        s.set_keys(set("sidebar", Some("mod+j"))).await.unwrap();
        let all = s.set_keys(set("settings", Some(""))).await.unwrap();
        assert_eq!(all.len(), 2);
        // Another instance reads what was written; a reset removes the entry only.
        let again = sessions(home.path());
        assert_eq!(again.keys().await.unwrap()["sidebar"], "mod+j");
        assert_eq!(again.set_keys(set("sidebar", None)).await.unwrap().len(), 1);
        // An entry the page could not have recorded is not served.
        std::fs::write(
            home.path().join("web-keys.json"),
            r#"{"a":"a","ok":"mod+k","mod":"mod+mod"}"#,
        )
        .unwrap();
        assert_eq!(s.keys().await.unwrap().keys().collect::<Vec<_>>(), ["ok"]);
        std::fs::write(home.path().join("web-keys.json"), "nope").unwrap();
        assert!(s.keys().await.is_err());
    }
}
