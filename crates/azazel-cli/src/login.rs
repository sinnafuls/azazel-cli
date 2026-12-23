//! `azazel login` and `azazel logout`, and their slash commands: API keys and the logins of
//! providers with an authorisation server, kept in `auth.json`.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use azazel_ai::credentials::{account_key, check_label};
use azazel_ai::oauth::Begun;
use azazel_ai::oauth::map::NEVER;
use azazel_ai::oauth::refresh::Renewal;
use azazel_ai::providers::http::http_client;
use azazel_ai::providers::presets;
use azazel_ai::{Credential, Credentials, DEFAULT_ACCOUNT, LoginUi, OAuthSettings, ProviderConfig};
use azazel_core::{
    Command, CommandHandler, CommandOutcome, Config, ExtCtx, ExtError, Extension, Level, LoadOptions, Paths,
    Registrar, Ui,
};
use azazel_protocol::{LoginBegun, LoginRow, RefreshRefusal, Refreshed};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use tokio_util::sync::CancellationToken;

use crate::print::{EXIT_FAILED, EXIT_OK, EXIT_USAGE};

/// The providers that take a key or have a login, sorted by id.
pub fn key_providers(config: &Config) -> Result<Vec<ProviderConfig>, String> {
    Ok(presets::resolve(&config.providers)?
        .into_iter()
        .filter(|provider| provider.requires_key)
        .collect())
}

fn find<'a>(providers: &'a [ProviderConfig], id: &str) -> Result<&'a ProviderConfig, String> {
    providers
        .iter()
        .find(|provider| provider.id == id)
        .ok_or_else(|| {
            let known: Vec<&str> = providers.iter().map(|provider| provider.id.as_str()).collect();
            format!(
                "`{id}` is not a provider that takes a key or a login; there are: {}",
                known.join(", ")
            )
        })
}

/// Opens `url` in the user's browser when a person is at the terminal.
pub(crate) fn open_in_browser(url: &str) {
    if !std::io::stderr().is_terminal() {
        return;
    }
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    let quiet = std::process::Stdio::null;
    let _ = command
        .arg(url)
        .stdin(quiet())
        .stdout(quiet())
        .stderr(quiet())
        .spawn();
}

/// The account a command line or a slash command names: `None` is the default account.
pub(crate) fn account_label(label: Option<&str>) -> Result<&str, String> {
    match label {
        None | Some(DEFAULT_ACCOUNT) => Ok(DEFAULT_ACCOUNT),
        Some(label) => check_label(label).map(|()| label),
    }
}

/// The answers a sign-in's inputs get from the command line, by input name.
pub(crate) type Given = BTreeMap<String, String>;

/// The sign-in to run for `provider`: its own, or the one `--device` or `--enterprise <domain>`
/// asks for, with the answers the command line gives. `None` when the provider has no sign-in.
pub(crate) fn chosen_sign_in(
    provider: &ProviderConfig,
    device: bool,
    enterprise: Option<&str>,
) -> Result<Option<(OAuthSettings, Given)>, String> {
    let id = &provider.id;
    match (device, enterprise) {
        (true, Some(_)) => Err("--device and --enterprise cannot be used together".to_string()),
        (true, None) => presets::device_login(id)
            .map(|settings| Some((settings, Given::new())))
            .ok_or_else(|| format!("{id} has no device sign-in; --device works with openai-codex")),
        (false, Some(domain)) => presets::enterprise_login(id)
            .map(|settings| {
                Some((
                    settings,
                    Given::from([("domain".to_string(), domain.to_string())]),
                ))
            })
            .ok_or_else(|| format!("{id} has no enterprise sign-in; --enterprise works with github-copilot")),
        (false, None) => Ok(provider.oauth.clone().map(|settings| (settings, Given::new()))),
    }
}

/// Signs in with the provider's authorisation server and keeps the login as account `label`
/// (the default account when `None`). A login for an account that is already stored, under
/// whatever label, renews that account instead. `given` answers the sign-in's inputs.
pub(crate) async fn sign_in(
    credentials: &Credentials,
    provider: &ProviderConfig,
    settings: &OAuthSettings,
    given: &Given,
    ui: &dyn LoginUi,
    cancel: &CancellationToken,
    label: Option<&str>,
) -> Result<String, String> {
    account_label(label)?;
    let login = azazel_ai::oauth::login_with(&http_client(), settings, given, ui, cancel)
        .await
        .map_err(|e| format!("login to {} failed: {e}", provider.id))?;
    keep(credentials, provider, login, label).map(|(_, line)| line)
}

/// Keeps `login` as account `label` of `provider` (the default account when `None`), or renews
/// the account that is already stored for the same person under another label. Returns the label
/// it is kept under and the line to show.
fn keep(
    credentials: &Credentials,
    provider: &ProviderConfig,
    login: Credential,
    label: Option<&str>,
) -> Result<(String, String), String> {
    let wanted = account_label(label)?;
    let file = credentials.auth_file().display().to_string();
    let known = credentials.same_account(&provider.id, &login);
    let label = known.as_deref().unwrap_or(wanted).to_string();
    credentials
        .store(&account_key(&provider.id, &label), login)
        .map_err(|e| format!("could not write {file}: {e}"))?;
    let line = match (label.as_str(), known.is_some() && label != wanted) {
        (_, true) => format!(
            "this is the {} account already stored as `{label}`; its login is renewed in {file}",
            provider.id
        ),
        (DEFAULT_ACCOUNT, _) => format!("signed in to {}; the login is kept in {file}", provider.id),
        _ => format!(
            "signed in to {} as account `{label}`; the login is kept in {file}",
            provider.id
        ),
    };
    Ok((label, line))
}

/// The stored sign-ins as `get_logins` and `azazel login --status` report them.
pub(crate) fn login_rows(credentials: &Credentials) -> Vec<LoginRow> {
    let seconds = |millis: u64| millis / 1000;
    credentials
        .logins()
        .into_iter()
        .map(|login| LoginRow {
            provider: login.provider,
            label: login.label,
            signed_in_at: login.signed_in_at.map(seconds),
            expires_at: login.expires.map(seconds),
            last_refresh: login.last_refresh.map(|(at, ok)| Refreshed {
                at: seconds(at),
                ok,
                error: login.refusal.map(|refusal| RefreshRefusal {
                    status: refusal.status,
                    code: refusal.code,
                    description: azazel_tui::text::redact(&refusal.description).into_owned(),
                }),
            }),
        })
        .collect()
}

/// A refusal in one place for every reader: the same words `Refusal` shows.
fn refusal_text(refusal: &RefreshRefusal) -> String {
    azazel_ai::oauth::Refusal {
        status: refusal.status,
        code: refusal.code.clone(),
        description: refusal.description.clone(),
    }
    .to_string()
}

/// One line about a sign-in for a person, `now` in Unix seconds.
fn status_line(row: &LoginRow, now: u64) -> String {
    let when = |at: u64| match jiff::Timestamp::from_second(i64::try_from(at).unwrap_or(i64::MAX)) {
        Ok(at) => at.to_string(),
        Err(_) => at.to_string(),
    };
    let ago = |at: u64| format!("{} ago", crate::models::human(now.saturating_sub(at)));
    let signed_in = match row.signed_in_at {
        Some(at) => format!("signed in {}", when(at)),
        None => "sign-in time not recorded".to_string(),
    };
    let token = match row.expires_at {
        Some(at) if at > now => format!("access token runs out in {}", crate::models::human(at - now)),
        Some(_) => "access token has run out; renewed on next use".to_string(),
        None => "access token has no end".to_string(),
    };
    let renewal = match &row.last_refresh {
        Some(Refreshed { at, ok: true, .. }) => format!("last renewal worked {}", ago(*at)),
        Some(Refreshed {
            at,
            ok: false,
            error: Some(refusal),
        }) => format!("last renewal failed {}: {}", ago(*at), refusal_text(refusal)),
        Some(Refreshed {
            at,
            ok: false,
            error: None,
        }) => format!("last renewal failed {}", ago(*at)),
        None => "not renewed yet".to_string(),
    };
    format!(
        "{:<20} {:<10} {signed_in}; {token}; {renewal}",
        row.provider, row.label
    )
}

/// `azazel login --status [--output json]`: the stored sign-ins, without their tokens.
pub fn status(paths: &Paths, json: bool) -> u8 {
    let rows = login_rows(&Credentials::new(paths.auth_file()));
    if json {
        match serde_json::to_string(&rows) {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("azazel: {e}");
                return EXIT_FAILED;
            }
        }
        return EXIT_OK;
    }
    if rows.is_empty() {
        println!("no sign-in is stored: run `azazel login <provider>`");
    }
    let now = azazel_ai::credentials::now_ms() / 1000;
    for row in &rows {
        println!("{}", status_line(row, now));
    }
    EXIT_OK
}

/// Which stored sign-ins `azazel auth refresh` looks at, and how close to its end a token must be.
pub struct RefreshTarget<'a> {
    pub provider: Option<&'a str>,
    pub account: Option<&'a str>,
    pub within: std::time::Duration,
}

/// What `azazel auth refresh` reports for one sign-in.
#[derive(serde::Serialize)]
struct Renewed {
    provider: String,
    label: String,
    /// `renewed`, `not_due`, `cannot_renew` or `failed`.
    state: &'static str,
    /// When the access token runs out now, in Unix seconds; left out when it does not expire or
    /// the renewal failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    /// Why a renewal failed, in the provider's words when it gave them.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// `azazel auth refresh [provider] [--account label] [--within minutes]`: renews each stored sign-in
/// whose access token has that long left or less, through the one renewal every request uses (same
/// lock, same re-read), and exits 1 when any renewal fails. No model is asked.
pub async fn refresh(
    providers: &[ProviderConfig],
    credentials: &Credentials,
    target: &RefreshTarget<'_>,
    json: bool,
) -> u8 {
    let account = match target.account.map(|label| account_label(Some(label))).transpose() {
        Ok(account) => account,
        Err(e) => {
            eprintln!("azazel: {e}");
            return EXIT_USAGE;
        }
    };
    let logins: Vec<_> = credentials
        .logins()
        .into_iter()
        .filter(|login| target.provider.is_none_or(|id| login.provider == id))
        .filter(|login| account.is_none_or(|label| login.label == label))
        .collect();
    // Nothing named and nothing stored: a timer on a machine with no sign-in has not failed.
    if logins.is_empty() && target.provider.is_none() {
        match json {
            true => println!("[]"),
            false => println!("no sign-in is stored: run `azazel login <provider>`"),
        }
        return EXIT_OK;
    }
    if logins.is_empty() {
        eprintln!("azazel: no stored sign-in matches: run `azazel login <provider>`");
        return EXIT_FAILED;
    }
    let now = azazel_ai::credentials::now_ms();
    let mut rows = Vec::new();
    for login in logins {
        let key = account_key(&login.provider, &login.label);
        let outcome = match providers.iter().find(|provider| provider.id == login.provider) {
            Some(provider) => {
                azazel_ai::oauth::refresh::refresh_login(credentials, provider, &key, target.within)
                    .await
                    .map_err(|e| e.to_string())
            }
            None => Err(format!(
                "`{}` is not a provider of the configuration in use",
                login.provider
            )),
        };
        let (state, expires, error) = match outcome {
            Ok(Renewal::Renewed { expires }) => ("renewed", Some(expires), None),
            Ok(Renewal::NotDue { expires }) => ("not_due", Some(expires), None),
            Ok(Renewal::CannotRenew { expires }) => ("cannot_renew", Some(expires), None),
            Err(why) => ("failed", None, Some(why)),
        };
        rows.push(Renewed {
            provider: login.provider,
            label: login.label,
            state,
            expires_at: expires.filter(|at| *at < NEVER).map(|at| at / 1000),
            error,
        });
    }
    let failed = rows.iter().any(|row| row.state == "failed");
    if json {
        match serde_json::to_string(&rows) {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("azazel: {e}");
                return EXIT_FAILED;
            }
        }
    } else {
        for row in &rows {
            // Every row but a failed one has an end unless the token does not expire.
            let left = row.expires_at.map_or_else(
                || "; access token does not expire".to_string(),
                |at| {
                    format!(
                        "; access token runs out in {}",
                        crate::models::human((at * 1000).saturating_sub(now) / 1000)
                    )
                },
            );
            match &row.error {
                Some(why) => eprintln!("{} {}: renewal failed: {why}", row.provider, row.label),
                None => println!(
                    "{:<20} {:<10} {}{left}",
                    row.provider,
                    row.label,
                    row.state.replace('_', " ")
                ),
            }
        }
    }
    if failed { EXIT_FAILED } else { EXIT_OK }
}

/// How long `login_begin` leaves a sign-in open: as long as `azazel login` waits for the browser.
const OPEN_MS: u64 = azazel_ai::oauth::LOGIN_TIMEOUT.as_millis() as u64;

/// The sign-ins `login_begin` started that wait for `login_finish`, one per provider: beginning
/// again for the same provider closes the earlier one.
#[derive(Default)]
pub(crate) struct PendingLogins(Mutex<Vec<Pending>>);

struct Pending {
    id: String,
    provider: String,
    /// Unix milliseconds.
    since: u64,
    begun: Arc<Begun>,
}

impl PendingLogins {
    fn open(&self, provider: &str, begun: Begun, now: u64) -> String {
        let mut open = crate::rpc::locked(&self.0);
        open.retain(|pending| now.saturating_sub(pending.since) < OPEN_MS && pending.provider != provider);
        let id = azazel_ai::oauth::pkce::random_token();
        open.push(Pending {
            id: id.clone(),
            provider: provider.to_string(),
            since: now,
            begun: Arc::new(begun),
        });
        id
    }

    /// Takes the sign-in `id` out, so that a second `login_finish` for it (a double click) cannot
    /// send the same code again: a server may revoke what a reused code gave.
    fn take(&self, id: &str, now: u64) -> Option<Pending> {
        let mut open = crate::rpc::locked(&self.0);
        open.retain(|pending| now.saturating_sub(pending.since) < OPEN_MS);
        let at = open.iter().position(|pending| pending.id == id)?;
        Some(open.remove(at))
    }

    /// Puts back a sign-in whose finish failed, so that a mistyped address can be sent again.
    fn put_back(&self, pending: Pending) {
        let mut open = crate::rpc::locked(&self.0);
        if !open.iter().any(|other| other.provider == pending.provider) {
            open.push(pending);
        }
    }
}

/// Why a browser sign-in step failed: `Invalid` is the caller's to correct, `Failed` the server's
/// or the provider's. The text is fixed: what an authorisation server answered is never in it, as
/// that answer may hold tokens and goes to a browser.
#[derive(Debug)]
pub(crate) enum LoginError {
    Invalid(String),
    Failed(String),
}

impl LoginError {
    pub(crate) fn into_text(self) -> String {
        match self {
            LoginError::Invalid(text) | LoginError::Failed(text) => text,
        }
    }
}

/// Fixed text for an authorisation server's failure; the detail goes to the log without secrets.
fn oauth_text(provider: &str, what: &str, e: &azazel_ai::oauth::OAuthError) -> LoginError {
    use azazel_ai::oauth::OAuthError;
    match e {
        OAuthError::Refused { code, .. } => {
            let code: String = code
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                .take(40)
                .collect();
            LoginError::Invalid(format!(
                "{what} {provider}: the authorisation server refused ({code})"
            ))
        }
        OAuthError::Network(_) => {
            tracing::warn!("sign-in to {provider}: authorisation server not reachable");
            LoginError::Failed(format!(
                "{what} {provider}: could not reach the authorisation server"
            ))
        }
        OAuthError::Protocol(text) => {
            // The text starts with the status (`HTTP 502: ...`); the rest is the server's.
            let status: String = text.chars().take_while(|c| *c != ':').take(12).collect();
            tracing::warn!("sign-in to {provider}: unexpected answer ({status})");
            LoginError::Failed(format!(
                "{what} {provider}: the authorisation server answered {status}"
            ))
        }
        OAuthError::State => LoginError::Invalid(format!(
            "{what} {provider}: the address does not belong to this sign-in"
        )),
        _ => LoginError::Invalid(format!("{what} {provider}: it could not be completed")),
    }
}

/// `login_begin`: starts the browser sign-in of `provider` and answers with the page and the id
/// `login_finish` is given. `now` is in Unix milliseconds.
pub(crate) async fn begin_login(
    pending: &PendingLogins,
    providers: &[ProviderConfig],
    provider: &str,
    now: u64,
) -> Result<LoginBegun, LoginError> {
    let provider = find(providers, provider).map_err(LoginError::Invalid)?;
    let Some((settings, given)) = chosen_sign_in(provider, false, None).map_err(LoginError::Invalid)? else {
        return Err(LoginError::Invalid(format!(
            "{} takes an API key, not a sign-in",
            provider.id
        )));
    };
    let begun = azazel_ai::oauth::begin(&http_client(), &settings, &given)
        .await
        .map_err(|e| oauth_text(&provider.id, "login to", &e))?;
    let url = begun.url.clone();
    let id = pending.open(&provider.id, begun, now);
    Ok(LoginBegun { id, url })
}

/// `login_finish`: ends the sign-in `id` with what the browser ended up with, keeps the login as
/// `azazel login` does and answers with its row. A sign-in that fails stays open until it runs
/// out of time, so that a mistyped address can be sent again. `now` is in Unix milliseconds.
pub(crate) async fn finish_login(
    pending: &PendingLogins,
    credentials: &Arc<Credentials>,
    providers: &[ProviderConfig],
    id: &str,
    code_or_url: &str,
    only: Option<&str>,
    now: u64,
) -> Result<LoginRow, LoginError> {
    let taken = pending.take(id, now).ok_or_else(|| {
        let shown: String = id.chars().take(64).collect();
        LoginError::Invalid(format!(
            "no sign-in is waiting as `{shown}`: one stays open for 10 minutes and is finished once, so begin it again"
        ))
    })?;
    if only.is_some_and(|only| only != taken.provider) {
        let why = format!("that sign-in is not for {}", only.unwrap_or_default());
        pending.put_back(taken);
        return Err(LoginError::Invalid(why));
    }
    let provider = match find(providers, &taken.provider) {
        Ok(provider) => provider.clone(),
        Err(e) => {
            pending.put_back(taken);
            return Err(LoginError::Invalid(e));
        }
    };
    let login = match azazel_ai::oauth::finish(&http_client(), &taken.begun, code_or_url).await {
        Ok(login) => login,
        Err(e) => {
            let why = oauth_text(&provider.id, "login to", &e);
            pending.put_back(taken);
            return Err(why);
        }
    };
    // `auth.json` is written under a file lock that is waited for with a blocking call.
    let credentials = Arc::clone(credentials);
    let row = tokio::task::spawn_blocking(move || {
        let (label, _) = keep(&credentials, &provider, login, None)?;
        login_rows(&credentials)
            .into_iter()
            .find(|row| row.provider == provider.id && row.label == label)
            .ok_or_else(|| format!("the login to {} was not kept", provider.id))
    })
    .await
    .map_err(|e| {
        tracing::warn!("keeping a login failed: {e}");
        LoginError::Failed("the login could not be kept".to_string())
    })?
    .map_err(|e| {
        tracing::warn!("keeping a login failed: {e}");
        LoginError::Failed("the login could not be kept".to_string())
    })?;
    Ok(row)
}

/// The device sign-ins the server polls for, one per provider: beginning again for the same
/// provider cancels the earlier one. A finished one stays until it is replaced, so that the page
/// can read how it ended.
#[cfg(feature = "remote")]
#[derive(Default)]
pub(crate) struct DeviceLogins(Mutex<BTreeMap<String, DeviceLogin>>);

#[cfg(feature = "remote")]
struct DeviceLogin {
    id: String,
    state: Arc<Mutex<DeviceState>>,
    cancel: CancellationToken,
}

#[cfg(feature = "remote")]
#[derive(Clone)]
enum DeviceState {
    Pending,
    Done,
    Expired,
    Failed(String),
}

#[cfg(feature = "remote")]
impl DeviceLogins {
    /// Starts the device sign-in of `provider` and a task that polls the provider and keeps the
    /// login as `azazel login` does. `None` when the provider's sign-in is a browser one.
    pub(crate) async fn begin(
        &self,
        credentials: &Arc<Credentials>,
        providers: &[ProviderConfig],
        provider: &str,
        device: bool,
        enterprise: Option<&str>,
    ) -> Result<Option<serde_json::Value>, LoginError> {
        use azazel_ai::oauth::{OAuthError, OAuthFlow};
        let provider = find(providers, provider).map_err(LoginError::Invalid)?.clone();
        let Some((settings, given)) =
            chosen_sign_in(&provider, device, enterprise).map_err(LoginError::Invalid)?
        else {
            return Err(LoginError::Invalid(format!(
                "{} takes an API key, not a sign-in",
                provider.id
            )));
        };
        if !matches!(settings.flow, OAuthFlow::Device | OAuthFlow::DeviceAuthCode) {
            return Ok(None);
        }
        let http = http_client();
        let begun = azazel_ai::oauth::begin_device(&http, &settings, &given)
            .await
            .map_err(|e| oauth_text(&provider.id, "login to", &e))?;
        let id = azazel_ai::oauth::pkce::random_token();
        let state = Arc::new(Mutex::new(DeviceState::Pending));
        let cancel = CancellationToken::new();
        let shown = serde_json::json!({
            "kind": "device",
            "id": id,
            "user_code": begun.user_code,
            "verification_uri": begun.verification_uri,
            "expires_in": begun.expires_in,
            "interval": begun.interval,
        });
        let previous = crate::rpc::locked(&self.0).insert(
            provider.id.clone(),
            DeviceLogin {
                id,
                state: state.clone(),
                cancel: cancel.clone(),
            },
        );
        if let Some(previous) = previous {
            previous.cancel.cancel();
        }
        let credentials = Arc::clone(credentials);
        tokio::spawn(async move {
            let ended = match azazel_ai::oauth::finish_device(&http, &begun, &cancel).await {
                Ok(_) if cancel.is_cancelled() => return,
                Ok(login) => {
                    let name = provider.id.clone();
                    let kept =
                        tokio::task::spawn_blocking(move || keep(&credentials, &provider, login, None))
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|kept| kept);
                    match kept {
                        Ok(_) => DeviceState::Done,
                        Err(e) => {
                            tracing::warn!("keeping the login to {name} failed: {e}");
                            DeviceState::Failed("the login could not be kept".to_string())
                        }
                    }
                }
                Err(OAuthError::Cancelled) => return,
                Err(OAuthError::TimedOut) => DeviceState::Expired,
                Err(e) => DeviceState::Failed(oauth_text(&provider.id, "login to", &e).into_text()),
            };
            *crate::rpc::locked(&state) = ended;
        });
        Ok(Some(shown))
    }

    /// How the sign-in `id` of `provider` stands; the text of a failure is fixed, never the
    /// server's answer.
    pub(crate) fn status(&self, provider: &str, id: &str) -> Result<serde_json::Value, LoginError> {
        let open = crate::rpc::locked(&self.0);
        let device = open
            .get(provider)
            .filter(|device| device.id == id)
            .ok_or_else(|| {
                LoginError::Invalid("no device sign-in is waiting under that id: begin it again".to_string())
            })?;
        let state = crate::rpc::locked(&device.state).clone();
        Ok(match state {
            DeviceState::Pending => serde_json::json!({ "status": "pending" }),
            DeviceState::Done => serde_json::json!({ "status": "done" }),
            DeviceState::Expired => serde_json::json!({ "status": "expired" }),
            DeviceState::Failed(text) => serde_json::json!({ "status": "error", "error": text }),
        })
    }
}
/// The person at the terminal.
struct Terminal;

#[async_trait]
impl LoginUi for Terminal {
    fn show(&self, text: &str) {
        eprintln!("{text}");
    }

    fn open(&self, url: &str) {
        open_in_browser(url);
    }

    async fn ask(&self, prompt: &str) -> Option<String> {
        eprintln!("{prompt}");
        let read = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line).map(|_| line)
        });
        let line = read.await.ok()?.ok()?;
        Some(line.trim().to_string()).filter(|line| !line.is_empty())
    }
}

/// The person at the terminal UI.
pub(crate) struct Overlay(pub(crate) Arc<Ui>);

#[async_trait]
impl LoginUi for Overlay {
    fn show(&self, text: &str) {
        self.0.0.notify(Level::Info, text);
    }

    fn open(&self, url: &str) {
        open_in_browser(url);
    }

    async fn ask(&self, prompt: &str) -> Option<String> {
        self.0.0.input(prompt).await.ok()
    }
}

/// Signs in from the terminal UI. While the browser is open a small overlay waits, and choosing
/// it (or pressing esc) cancels the sign-in; the overlay goes away by itself when the sign-in
/// ends first. `Ok(None)` is a cancelled sign-in.
pub(crate) async fn sign_in_from_ui(
    credentials: &Credentials,
    provider: &ProviderConfig,
    settings: &OAuthSettings,
    given: &Given,
    ui: Arc<Ui>,
    label: Option<&str>,
) -> Result<Option<String>, String> {
    let cancel = CancellationToken::new();
    let login = Overlay(ui.clone());
    let signing_in = sign_in(credentials, provider, settings, given, &login, &cancel, label);
    tokio::pin!(signing_in);
    let cancel_option = ["Cancel the sign-in".to_string()];
    let waiting =
        ui.0.select("Waiting for the sign-in to finish in the browser", &cancel_option);
    // The sign-in goes first, so a question it asks at once (paste the address, when no local
    // port could be opened) is shown before the waiting overlay.
    tokio::select! {
        biased;
        done = &mut signing_in => return done.map(Some),
        _ = waiting => cancel.cancel(),
    }
    match signing_in.await {
        Ok(line) => Ok(Some(line)),
        Err(_) if cancel.is_cancelled() => Ok(None),
        Err(why) => Err(why),
    }
}

/// Stores `key` for `provider` as account `label` (the default account when `None`) and returns
/// the line to show. A key from the environment or a key command still wins over the stored
/// one, which the line says.
pub fn store_key(
    credentials: &Credentials,
    provider: &ProviderConfig,
    key: &str,
    label: Option<&str>,
) -> Result<String, String> {
    let label = account_label(label)?;
    let key = key.trim();
    if key.is_empty() {
        return Err("no key given".to_string());
    }
    let file = credentials.auth_file().display().to_string();
    credentials
        .store(
            &account_key(&provider.id, label),
            Credential::ApiKey { key: key.to_string() },
        )
        .map_err(|e| format!("could not write {file}: {e}"))?;
    let mut line = match label {
        DEFAULT_ACCOUNT => format!("stored the {} key in {file}", provider.id),
        label => format!("stored the {} key of account `{label}` in {file}", provider.id),
    };
    match credentials.source(provider) {
        Some(source) if !source.starts_with("auth.json") => {
            line.push_str(&format!("\nnote: the key from {source} takes precedence over it"));
        }
        _ => {}
    }
    Ok(line)
}

/// Forgets the stored key or login under `entry`: a provider id for its default account, or
/// `provider#label` for another one.
pub fn forget_key(credentials: &Credentials, entry: &str) -> Result<String, String> {
    let what = match credentials.load().get(entry) {
        Some(Credential::OAuth { .. }) => "login",
        _ => "key",
    };
    let (provider, account) = match entry.split_once('#') {
        Some((provider, label)) => (provider, format!(" of account `{label}`")),
        None => (entry, String::new()),
    };
    match credentials.remove(entry) {
        Ok(true) => Ok(format!("forgot the stored {provider} {what}{account}")),
        Ok(false) => Err(format!(
            "there is no stored key or login for `{provider}`{account}"
        )),
        Err(e) => Err(format!(
            "could not update {}: {e}",
            credentials.auth_file().display()
        )),
    }
}

/// Forgets account `label` of `provider` (the default account when `None`).
pub fn forget_account(
    credentials: &Credentials,
    provider: &str,
    label: Option<&str>,
) -> Result<String, String> {
    forget_key(credentials, &account_key(provider, account_label(label)?))
}

/// Reads a line from the terminal without showing it; from a pipe, reads the line as it is.
pub(crate) fn read_secret(prompt: &str) -> std::io::Result<String> {
    let mut out = std::io::stderr();
    write!(out, "{prompt}")?;
    out.flush()?;
    if !std::io::stdin().is_terminal() {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        return Ok(line.trim().to_string());
    }
    crossterm::terminal::enable_raw_mode()?;
    let mut secret = String::new();
    let read = loop {
        match crossterm::event::read() {
            Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Enter => break Ok(()),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    secret.clear();
                    break Ok(());
                }
                KeyCode::Esc => {
                    secret.clear();
                    break Ok(());
                }
                KeyCode::Backspace => {
                    secret.pop();
                }
                KeyCode::Char(c) => secret.push(c),
                _ => {}
            },
            // A pasted key arrives as one event when the terminal supports bracketed paste.
            Ok(Event::Paste(text)) => secret.push_str(&text),
            Ok(_) => {}
            Err(e) => break Err(e),
        }
    };
    crossterm::terminal::disable_raw_mode()?;
    writeln!(out)?;
    read.map(|()| secret.trim().to_string())
}

fn load(paths: &Paths) -> Result<(Vec<ProviderConfig>, Credentials), String> {
    let options = LoadOptions {
        // Project files may not redirect where a key is sent.
        trusted: false,
        overrides: toml::Table::new(),
        env: std::env::vars().collect(),
    };
    let config = Config::load(paths, &options).map_err(|e| e.to_string())?.config;
    Ok((key_providers(&config)?, Credentials::new(paths.auth_file())))
}

/// How `azazel login` signs in.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoginFlags<'a> {
    /// Store an API key even when the provider has a sign-in.
    pub key: bool,
    /// The sign-in for a machine without a browser.
    pub device: bool,
    /// The domain of a GitHub Enterprise to sign in to.
    pub enterprise: Option<&'a str>,
}

/// `azazel login [provider] [--key] [--device] [--enterprise domain] [--as label]`: asks for the
/// provider when none is given, then signs in with its authorisation server or asks for its key,
/// and keeps the result as account `label`.
pub async fn login(provider: Option<&str>, flags: LoginFlags<'_>, label: Option<&str>, paths: &Paths) -> u8 {
    if let Err(why) = account_label(label) {
        eprintln!("azazel: --as: {why}");
        return EXIT_USAGE;
    }
    if flags.key && (flags.device || flags.enterprise.is_some()) {
        eprintln!("azazel: --key stores a key; it cannot be used with --device or --enterprise");
        return EXIT_USAGE;
    }
    let chosen = load(paths).and_then(|(providers, credentials)| {
        let id = match provider {
            Some(id) => id.to_string(),
            None => {
                for (number, provider) in providers.iter().enumerate() {
                    eprintln!("{:>2}. {}", number + 1, provider.id);
                }
                eprint!("provider (name or number): ");
                let mut line = String::new();
                std::io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .map_err(|e| e.to_string())?;
                let answer = line.trim();
                match answer.parse::<usize>() {
                    Ok(number) => providers
                        .get(number.wrapping_sub(1))
                        .map(|provider| provider.id.clone())
                        .ok_or_else(|| format!("there is no provider number {number}"))?,
                    Err(_) => answer.to_string(),
                }
            }
        };
        Ok((find(&providers, &id)?.clone(), credentials))
    });
    let chosen = chosen.and_then(|(provider, credentials)| {
        let way = match flags.key {
            true => None,
            false => chosen_sign_in(&provider, flags.device, flags.enterprise)?,
        };
        Ok((provider, credentials, way))
    });
    let done = match chosen {
        Err(why) => Err(why),
        Ok((provider, credentials, way)) => match way {
            Some((settings, given)) => {
                let cancel = CancellationToken::new();
                let interrupted = cancel.clone();
                tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        interrupted.cancel();
                    }
                });
                sign_in(
                    &credentials,
                    &provider,
                    &settings,
                    &given,
                    &Terminal,
                    &cancel,
                    label,
                )
                .await
            }
            None => read_secret(&format!("API key for {}: ", provider.id))
                .map_err(|e| e.to_string())
                .and_then(|key| store_key(&credentials, &provider, &key, label)),
        },
    };
    report(done)
}

/// `azazel logout <provider> [--account label]`.
pub fn logout(provider: &str, account: Option<&str>, paths: &Paths) -> u8 {
    report(forget_account(
        &Credentials::new(paths.auth_file()),
        provider,
        account,
    ))
}

fn report(done: Result<String, String>) -> u8 {
    match done {
        Ok(line) => {
            println!("{line}");
            EXIT_OK
        }
        Err(why) if why == "no key given" => {
            eprintln!("azazel: {why}");
            EXIT_USAGE
        }
        Err(why) => {
            eprintln!("azazel: {why}");
            EXIT_FAILED
        }
    }
}

struct LoginCommand {
    providers: Vec<ProviderConfig>,
    credentials: Arc<Credentials>,
}

#[async_trait]
impl CommandHandler for LoginCommand {
    async fn run(&self, args: &str, ctx: &ExtCtx) -> CommandOutcome {
        let Some(ui) = ctx.services.get::<Ui>() else {
            return CommandOutcome::Error("there is nobody to ask for the key".to_string());
        };
        // `/login <provider> [label] [--device] [--enterprise <domain>]`: the label keeps the
        // login beside the provider's other accounts.
        let (mut device, mut enterprise, mut plain) = (false, None, Vec::new());
        let mut words = args.split_whitespace();
        while let Some(word) = words.next() {
            match word {
                "--device" => device = true,
                "--enterprise" => match words.next() {
                    Some(domain) => enterprise = Some(domain),
                    None => return CommandOutcome::Error("--enterprise needs a domain".to_string()),
                },
                _ => plain.push(word),
            }
        }
        let (first, label) = (plain.first().copied(), plain.get(1).copied());
        let id = match first {
            None => {
                let names: Vec<String> = self
                    .providers
                    .iter()
                    .map(|provider| provider.id.clone())
                    .collect();
                match ui.0.select("Log in to which provider?", &names).await {
                    Ok(index) => names[index].clone(),
                    Err(_) => return CommandOutcome::Show("sign-in cancelled".to_string()),
                }
            }
            Some(id) => id.to_string(),
        };
        let provider = match find(&self.providers, &id) {
            Ok(provider) => provider,
            Err(why) => return CommandOutcome::Error(why),
        };
        let way = match chosen_sign_in(provider, device, enterprise) {
            Ok(way) => way,
            Err(why) => return CommandOutcome::Error(why),
        };
        if let Some((settings, given)) = &way {
            return match sign_in_from_ui(&self.credentials, provider, settings, given, ui, label).await {
                Ok(Some(line)) => CommandOutcome::Show(line),
                Ok(None) => CommandOutcome::Show("sign-in cancelled".to_string()),
                Err(why) => CommandOutcome::Error(why),
            };
        }
        let prompt = format!("API key for {} (shown while you type)", provider.id);
        match ui.0.input(&prompt).await {
            Ok(key) => match store_key(&self.credentials, provider, &key, label) {
                Ok(line) => CommandOutcome::Show(line),
                Err(why) => CommandOutcome::Error(why),
            },
            Err(_) => CommandOutcome::Show("sign-in cancelled".to_string()),
        }
    }
}

struct LogoutCommand(Arc<Credentials>);

#[async_trait]
impl CommandHandler for LogoutCommand {
    async fn run(&self, args: &str, _: &ExtCtx) -> CommandOutcome {
        let mut words = args.split_whitespace();
        match (words.next(), words.next()) {
            (None, _) => CommandOutcome::Error("usage: /logout <provider> [account]".to_string()),
            (Some(provider), account) => match forget_account(&self.0, provider, account) {
                Ok(line) => CommandOutcome::Show(line),
                Err(why) => CommandOutcome::Error(why),
            },
        }
    }
}

/// Registers `/login` and `/logout`.
pub struct LoginExt {
    pub providers: Vec<ProviderConfig>,
    pub credentials: Arc<Credentials>,
}

impl Extension for LoginExt {
    fn id(&self) -> &str {
        "login"
    }

    fn register(&self, r: &mut Registrar) -> Result<(), ExtError> {
        r.command(Command {
            name: "login".to_string(),
            description: "Sign in to a provider or store its API key".to_string(),
            argument_hint: Some("[provider] [account] [--device] [--enterprise <domain>]".to_string()),
            handler: Arc::new(LoginCommand {
                providers: self.providers.clone(),
                credentials: self.credentials.clone(),
            }),
        });
        r.command(Command {
            name: "logout".to_string(),
            description: "Forget the stored key or login of a provider".to_string(),
            argument_hint: Some("<provider> [account]".to_string()),
            handler: Arc::new(LogoutCommand(self.credentials.clone())),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn credentials(dir: &std::path::Path, env_key: Option<&'static str>) -> Credentials {
        Credentials::with_env(
            dir.join("auth.json"),
            Arc::new(move |name| (name == "ANTHROPIC_API_KEY").then_some(env_key?.to_string())),
        )
    }

    #[tokio::test]
    async fn a_stored_key_is_used_until_it_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let providers = key_providers(&Config::default()).unwrap();
        let anthropic = find(&providers, "anthropic").unwrap();
        let store = credentials(dir.path(), None);

        assert_eq!(
            store_key(&store, anthropic, "  ", None).unwrap_err(),
            "no key given"
        );
        let line = store_key(&store, anthropic, " sk-stored \n", None).unwrap();
        assert!(
            line.starts_with("stored the anthropic key in ") && !line.contains("note:"),
            "{line}"
        );
        assert_eq!(
            store.resolve(anthropic).await.unwrap(),
            azazel_ai::Auth::ApiKey("sk-stored".into())
        );

        assert_eq!(
            forget_key(&store, "anthropic").unwrap(),
            "forgot the stored anthropic key"
        );
        assert!(
            forget_key(&store, "anthropic")
                .unwrap_err()
                .contains("no stored key")
        );
        assert!(store.resolve(anthropic).await.is_err());
    }

    #[tokio::test]
    async fn a_second_account_is_kept_beside_the_first_and_forgotten_on_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let providers = key_providers(&Config::default()).unwrap();
        let anthropic = find(&providers, "anthropic").unwrap();
        let store = credentials(dir.path(), None);

        store_key(&store, anthropic, "sk-first", None).unwrap();
        let line = store_key(&store, anthropic, "sk-work", Some("work")).unwrap();
        assert!(
            line.starts_with("stored the anthropic key of account `work` in "),
            "{line}"
        );
        assert!(store_key(&store, anthropic, "sk", Some("no spaces")).is_err());
        let labels: Vec<String> = store
            .accounts("anthropic")
            .into_iter()
            .map(|account| account.label)
            .collect();
        assert_eq!(labels, ["default", "work"]);
        // The default account answers until another one is selected.
        assert_eq!(
            store.resolve(anthropic).await.unwrap(),
            azazel_ai::Auth::ApiKey("sk-first".into())
        );

        assert_eq!(
            forget_account(&store, "anthropic", Some("work")).unwrap(),
            "forgot the stored anthropic key of account `work`"
        );
        assert!(
            forget_account(&store, "anthropic", Some("work"))
                .unwrap_err()
                .contains("no stored key or login for `anthropic` of account `work`")
        );
        assert_eq!(store.accounts("anthropic").len(), 1);
        assert_eq!(
            forget_account(&store, "anthropic", Some("default")).unwrap(),
            "forgot the stored anthropic key"
        );
    }

    #[test]
    fn the_command_line_picks_the_device_or_the_enterprise_sign_in() {
        let providers = key_providers(&Config::default()).unwrap();
        let codex = find(&providers, "openai-codex").unwrap();
        let copilot = find(&providers, "github-copilot").unwrap();
        let groq = find(&providers, "groq").unwrap();

        let (device, given) = chosen_sign_in(codex, true, None).unwrap().unwrap();
        assert_eq!(device.flow, azazel_ai::OAuthFlow::DeviceAuthCode);
        assert!(given.is_empty());
        let (enterprise, given) = chosen_sign_in(copilot, false, Some("ghe.example.com"))
            .unwrap()
            .unwrap();
        assert!(enterprise.device_url.contains("{domain}"));
        assert_eq!(given["domain"], "ghe.example.com");
        // Without a flag, the provider's own sign-in; none for a provider that takes keys only.
        assert_eq!(
            chosen_sign_in(copilot, false, None).unwrap().unwrap().0,
            copilot.oauth.clone().unwrap()
        );
        assert!(chosen_sign_in(groq, false, None).unwrap().is_none());

        assert!(
            chosen_sign_in(copilot, true, None)
                .unwrap_err()
                .contains("--device works with openai-codex")
        );
        assert!(
            chosen_sign_in(codex, false, Some("x"))
                .unwrap_err()
                .contains("--enterprise works with github-copilot")
        );
        assert!(chosen_sign_in(codex, true, Some("x")).is_err());
    }

    fn code_sign_in() -> OAuthSettings {
        OAuthSettings {
            client_id: "app".into(),
            authorize_url: "https://id.example/authorize".into(),
            token_url: "https://id.example/token".into(),
            ..OAuthSettings::default()
        }
    }

    async fn begun() -> Begun {
        azazel_ai::oauth::begin(&http_client(), &code_sign_in(), &BTreeMap::new())
            .await
            .ok()
            .unwrap()
    }

    #[tokio::test]
    async fn a_begun_sign_in_stays_open_for_ten_minutes_and_a_provider_has_one() {
        let pending = PendingLogins::default();
        let first = pending.open("gateway", begun().await, 1_000);
        let other = pending.open("other", begun().await, 2_000);
        // A sign-in is taken once: a second finish for it finds nothing until it is put back.
        let taken = pending.take(&first, 1_000 + OPEN_MS - 1).unwrap();
        assert!(pending.take(&first, 1_000 + OPEN_MS - 1).is_none());
        pending.put_back(taken);
        // Ten minutes after it was begun it is gone; the one begun later is not.
        assert!(pending.take(&first, 1_000 + OPEN_MS).is_none());
        let taken = pending.take(&other, 1_000 + OPEN_MS).unwrap();
        pending.put_back(taken);

        // Beginning again for a provider closes the earlier sign-in.
        let again = pending.open("other", begun().await, 3_000);
        assert!(pending.take(&other, 3_000).is_none());
        assert_eq!(pending.take(&again, 3_000).unwrap().provider, "other");
        assert!(pending.take(&again, 3_000).is_none());
    }

    #[tokio::test]
    async fn a_sign_in_without_a_fixed_port_names_a_real_port_in_its_redirect() {
        let url = begun().await.url;
        assert!(!url.contains("%3A0%2F") && !url.contains(":0/"), "{url}");
    }
}
