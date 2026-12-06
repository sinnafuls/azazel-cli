//! `azazel serve`: the server of `azazel remote` for a machine nobody sits at, behind the user name
//! and password of one account.
//!
//! The sign-in, the sessions and the limits are in `azazel-remote`; this is what ties them to the
//! application: where the account is kept, where the first one comes from, which bind is safe, and
//! the background sessions behind the routes.

use std::io::Read;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub mod machines;

use azazel_core::Paths;
use azazel_core::config::{Config, ServeConfig};
use azazel_remote::{Accounts, Login, Options, Server, SystemClock};

use crate::cli::{Cli, ServeAction, ServeArgs};
use crate::print::{EXIT_FAILED, EXIT_OK};
use crate::remote::background::BackgroundSessions;
use crate::remote::start::Rules;

use crate::detach::SERVER_SECRETS;

/// A longer lifetime is a typo, and a very long one would overflow the clock.
const MAX_SESSION_DAYS: u64 = 365;

const USER_VAR: &str = SERVER_SECRETS[0];
const PASSWORD_VAR: &str = SERVER_SECRETS[1];
const PASSWORD_FILE_VAR: &str = SERVER_SECRETS[2];

pub async fn run(cli: &Cli, paths: &Paths, config: &Config, args: &ServeArgs) -> u8 {
    let serve = &config.serve;
    let dir = paths.home.join("serve");
    let accounts = match Accounts::open(
        &dir,
        Arc::new(SystemClock),
        Duration::from_secs(serve.session_days.clamp(1, MAX_SESSION_DAYS) * 86_400),
    ) {
        Ok(accounts) => Arc::new(accounts),
        Err(e) => {
            eprintln!(
                "azazel: cannot open the account store under {}: {e}",
                dir.display()
            );
            return EXIT_FAILED;
        }
    };
    match &args.action {
        Some(ServeAction::Password) => password(&accounts),
        Some(ServeAction::Sessions { revoke_all }) => sessions(&accounts, *revoke_all),
        None => start(cli, paths, serve, args, accounts).await,
    }
}

/// `azazel serve password`: the new password is the first line of standard input.
fn password(accounts: &Accounts) -> u8 {
    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        eprintln!("azazel: cannot read the password from standard input: {e}");
        return EXIT_FAILED;
    }
    let new = input.lines().next().unwrap_or_default();
    match accounts.reset_password(new) {
        Ok(()) => {
            println!("the password is changed and every session is signed out");
            EXIT_OK
        }
        Err(e) => {
            eprintln!("azazel: {e}");
            EXIT_FAILED
        }
    }
}

/// `azazel serve sessions [--revoke-all]`.
fn sessions(accounts: &Accounts, revoke_all: bool) -> u8 {
    if revoke_all {
        return match accounts.revoke_all() {
            Ok(()) => {
                println!("every session is signed out");
                EXIT_OK
            }
            Err(e) => {
                eprintln!("azazel: cannot sign the sessions out: {e}");
                EXIT_FAILED
            }
        };
    }
    let list = accounts.sessions();
    if list.is_empty() {
        println!("nobody is signed in");
    }
    let at = |time: SystemTime| {
        jiff::Timestamp::try_from(time)
            .map(|t| t.to_string())
            .unwrap_or_default()
    };
    for session in list {
        println!(
            "{}  signed in {}  last used {}  from {}  {}",
            session.id,
            at(session.created),
            at(session.last_used),
            session.address,
            session.agent
        );
    }
    EXIT_OK
}

/// The first account, from the environment: only when there is none, so that changing the
/// variables later changes nothing (`azazel serve password` does).
fn seed(accounts: &Accounts) -> Result<(), String> {
    let Ok(user) = std::env::var(USER_VAR) else {
        return Ok(());
    };
    // The file is not read once there is an account: it may be gone by then.
    if accounts.exists() {
        return Ok(());
    }
    let password = password_from(
        std::env::var(PASSWORD_VAR).ok(),
        std::env::var_os(PASSWORD_FILE_VAR),
    )?;
    match accounts.seed(&user, &password) {
        Ok(true) => eprintln!("azazel: created the account {user}"),
        Ok(false) => {}
        Err(e) => return Err(format!("cannot create the account from {USER_VAR}: {e}")),
    }
    Ok(())
}

/// The first password, from the variable or from the file it names. An empty value counts as unset:
/// compose files pass `${VAR:-}` through, which sets an empty variable when `.env` has none.
fn password_from(value: Option<String>, file: Option<std::ffi::OsString>) -> Result<String, String> {
    let value = value.filter(|v| !v.is_empty());
    let file = file.filter(|f| !f.is_empty());
    match (value, file) {
        (Some(_), Some(_)) => Err(format!(
            "{PASSWORD_VAR} and {PASSWORD_FILE_VAR} are both set: set only one (the file is the better choice, as an environment variable is visible to every process of the container)"
        )),
        (Some(password), None) => Ok(password),
        (None, Some(file)) => Ok(std::fs::read_to_string(&file)
            .map_err(|e| {
                format!(
                    "cannot read {PASSWORD_FILE_VAR} ({}): {e}",
                    std::path::Path::new(&file).display()
                )
            })?
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()),
        (None, None) => Err(format!(
            "{USER_VAR} is set: set {PASSWORD_VAR} or {PASSWORD_FILE_VAR} with it"
        )),
    }
}

/// The address to bind, refusing one that others can reach over plain HTTP unless that was asked
/// for: a password sent in clear text is no sign-in.
fn bind_of(serve: &ServeConfig, args: &ServeArgs, tls: bool) -> Result<IpAddr, String> {
    let text = args.bind.as_deref().unwrap_or(&serve.bind);
    let bind: IpAddr = text
        .parse()
        .map_err(|_| format!("`{text}` is not an IP address: set `[serve] bind` or --bind to one"))?;
    let behind_https = serve
        .public_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://");
    // The server sees the proxy's address on every connection unless it is told to believe the
    // proxy: all clients would share one set of sign-in limits, and anyone guessing the password
    // would lock the owner out.
    if behind_https && !tls && serve.trusted_proxies.is_empty() {
        return Err(
            "`[serve] public_url` is https:// but the server has no certificate, so a reverse proxy must be in              front of it: set `[serve] trusted_proxies` to the proxy's address (such as 172.18.0.0/16), or              give the server a certificate with `tls_cert` and `tls_key`. Without it every client looks like              the proxy, and somebody guessing the password would lock the owner out"
                .into(),
        );
    }
    if !bind.is_loopback() && !tls && !behind_https && !args.insecure_http {
        return Err(format!(
            "refusing to serve on {bind} over plain HTTP: passwords would travel in the clear. Do one of: set \
             `[serve] tls_cert` and `tls_key`; put a reverse proxy with HTTPS in front and set `[serve] \
             public_url` to its https:// address; or pass --insecure-http if the network is trusted"
        ));
    }
    Ok(bind)
}

/// The folder of `[serve] workspaces`, with `~` for the home directory.
fn workspaces_of(serve: &ServeConfig, user_home: Option<&PathBuf>) -> Option<PathBuf> {
    match serve.workspaces.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            user_home.map(|home| home.join(rest.trim_start_matches(['/', '\\'])))
        }
        _ => Some(PathBuf::from(&serve.workspaces)),
    }
}

async fn start(
    cli: &Cli,
    paths: &Paths,
    serve: &ServeConfig,
    args: &ServeArgs,
    accounts: Arc<Accounts>,
) -> u8 {
    let tls = match (serve.tls_cert.trim(), serve.tls_key.trim()) {
        ("", "") => None,
        ("", _) | (_, "") => {
            eprintln!("azazel: `[serve] tls_cert` and `tls_key` go together: set both or neither");
            return EXIT_FAILED;
        }
        (cert, key) => match azazel_remote::server_config(cert.as_ref(), key.as_ref()) {
            Ok(config) => Some(config),
            Err(e) => {
                eprintln!("azazel: {e}");
                return EXIT_FAILED;
            }
        },
    };
    let bind = match bind_of(serve, args, tls.is_some()) {
        Ok(bind) => bind,
        Err(e) => {
            eprintln!("azazel: {e}");
            return EXIT_FAILED;
        }
    };
    if let Err(e) = seed(&accounts) {
        eprintln!("azazel: {e}");
        return EXIT_FAILED;
    }
    if !accounts.exists() {
        eprintln!(
            "azazel: there is no account yet: set {USER_VAR} and {PASSWORD_VAR} (or {PASSWORD_FILE_VAR}) and \
             start the server again"
        );
        return EXIT_FAILED;
    }
    let user_home = std::env::home_dir();
    let workspaces = workspaces_of(serve, user_home.as_ref());
    if let Some(dir) = &workspaces
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("azazel: cannot make the workspaces folder {}: {e}", dir.display());
        return EXIT_FAILED;
    }
    let options = Options {
        login: Login::Accounts(accounts),
        trusted_proxies: serve.trusted_proxies.clone(),
        tls,
        bind,
        port: args.port.unwrap_or(serve.port),
        public_url: Some(serve.public_url.clone()).filter(|url| !url.trim().is_empty()),
        push_dir: Some(paths.home.join("serve")),
        link_ttl: Duration::from_secs(60),
        device_ttl: Duration::from_secs(3600),
        redact: serve.redact,
        // The signed-in account is the owner: what the terminal could do, the page may.
        allow_bypass: true,
        full_access: true,
        view_browser: true,
        view_files: true,
        gated: azazel_core::config::is_trust_gated,
    };
    let rules = Rules {
        home: paths.home.clone(),
        user_home,
        roots: workspaces.iter().map(|dir| dir.display().to_string()).collect(),
        // Only the workspaces and the projects sessions have worked in; a folder whose project is
        // not trusted is started when the request confirms it.
        anywhere: false,
        confirm_in_request: true,
    };
    let carried = cli.carried().into_iter().filter(|arg| arg != "--trust").collect();
    let sessions = BackgroundSessions::new(
        paths.clone(),
        serve.redact,
        carried,
        rules,
        None,
        crate::remote::load_options(cli, paths),
    );
    sessions.set_max_sessions(serve.max_sessions);
    sessions.set_machines(machines::Machines::open(
        paths.home.clone(),
        Duration::from_secs(serve.machine_wait_secs),
    ));
    let server = match Server::start(options, sessions).await {
        Ok(server) => server,
        Err(e) => {
            eprintln!("azazel: could not start the server: {e}");
            return EXIT_FAILED;
        }
    };
    println!("listening on {}", server.urls().remove(0));
    interrupted().await;
    // Background sessions the page started go on running; `azazel ps` lists them.
    server.shutdown().await;
    EXIT_OK
}

/// Returns on Ctrl-C, and on SIGTERM, which is how a container is stopped.
async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::password_from;

    #[test]
    fn an_empty_password_variable_is_unset() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pw");
        std::fs::write(
            &file,
            "from-file
",
        )
        .unwrap();
        let got = password_from(Some(String::new()), Some(file.into_os_string()));
        assert_eq!(got.unwrap(), "from-file");
        assert!(password_from(Some(String::new()), None).is_err());
        assert!(password_from(Some("x".into()), Some("f".into())).is_err());
    }
}
