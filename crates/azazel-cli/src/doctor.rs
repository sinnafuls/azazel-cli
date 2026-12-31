//! `azazel doctor` and `/doctor`: what the harness found on this machine and in this project.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use azazel_ai::credentials::{account_key, now_ms};
use azazel_ai::oauth::refresh::{REFRESH_MARGIN, Renewal, refresh_login};
use azazel_ai::providers::http::{HttpProvider, http_client};
use azazel_ai::providers::presets;
use azazel_ai::{
    AiError, Auth, Catalog, Credentials, Discovery, Message, ModelInfo, ModelSpec, Provider, ProviderConfig,
    Request, RetryPolicy, Router, StreamEvent,
};
use azazel_core::checkpoint::Checkpoints;
use azazel_core::config::AdvisorWhen;
use azazel_core::packages::Packages;
use azazel_core::process::Shell;
use azazel_core::skills::{discover, standard_roots};
use azazel_core::trust::needs_trust;
use azazel_core::{Config, LoadOptions, Paths, TrustStore};
use azazel_tui::text::redact;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use tokio_util::sync::CancellationToken;

use crate::cli::Cli;
use crate::roles_cli::Setup;

/// How long the one request of `--spend` may take.
const SPEND_TIMEOUT: Duration = Duration::from_secs(30);
/// The output cap of that request: the least the Responses API accepts.
const SPEND_OUTPUT: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
}

impl Report {
    fn add(&mut self, severity: Severity, text: impl Into<String>) {
        self.findings.push(Finding {
            severity,
            text: text.into(),
        });
    }

    fn ok(&mut self, text: impl Into<String>) {
        self.add(Severity::Ok, text);
    }

    fn warn(&mut self, text: impl Into<String>) {
        self.add(Severity::Warn, text);
    }

    fn error(&mut self, text: impl Into<String>) {
        self.add(Severity::Error, text);
    }

    pub fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| f.severity == Severity::Error)
    }

    /// One finding per line, each led by `ok`, `warn` or `FAIL`.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for finding in &self.findings {
            let mark = match finding.severity {
                Severity::Ok => "ok  ",
                Severity::Warn => "warn",
                Severity::Error => "FAIL",
            };
            out.push_str(&format!("{mark}  {}\n", finding.text));
        }
        out
    }
}

/// Looks at the installation and the project `paths` points at. `trusted` is whether this run
/// treats the project as trusted.
pub async fn examine(paths: &Paths, trusted: bool) -> Report {
    let mut report = Report::default();
    report.ok(format!("azazel {}", env!("CARGO_PKG_VERSION")));
    report.ok(format!("home: {}", paths.home.display()));
    report.ok(format!("project root: {}", paths.project_root.display()));

    let options = LoadOptions {
        trusted,
        overrides: toml::Table::new(),
        env: std::env::vars().collect(),
    };
    let config = match Config::load(paths, &options) {
        Ok(loaded) => {
            if loaded.layers.is_empty() {
                report.ok("config: no files, defaults in use");
            }
            for layer in &loaded.layers {
                report.ok(format!("config: loaded {}", layer.path.display()));
            }
            for file in &loaded.models_files {
                report.ok(format!(
                    "models: loaded {} ({} providers, {} models)",
                    file.path.display(),
                    file.providers,
                    file.models
                ));
            }
            for skipped in &loaded.ignored {
                report.warn(format!(
                    "config: skipped because the project is not trusted: {skipped}"
                ));
            }
            loaded.config
        }
        Err(e) => {
            report.error(format!("config: {e}"));
            Config::default()
        }
    };

    let reasons = needs_trust(paths, config.compat.claude, &config.tools);
    match (
        TrustStore::new(paths.trust_file()).decision(&paths.project_root),
        trusted,
    ) {
        (_, true) => report.ok("trust: this project is trusted"),
        (Some(false), _) => report.warn("trust: you declined to trust this project"),
        _ if reasons.is_empty() => report.ok("trust: nothing in this project needs it"),
        _ => report.warn(format!(
            "trust: not decided; the project has {}",
            reasons.join(", ")
        )),
    }

    let credentials = crate::app::credentials(paths, trusted).configured(&config.providers);
    match presets::resolve(&config.providers) {
        Ok(providers) => {
            let (mut with_key, mut local, mut without) = (0, Vec::new(), Vec::new());
            for provider in &providers {
                let id = provider.id.as_str();
                let endpoint = format!("{} at {}", provider.api, provider.base_url);
                // A provider the configuration adds is always shown: it is there on purpose.
                let added = !presets::is_builtin(id);
                match (credentials.source(provider), provider.unset_variable()) {
                    (Some(source), Some(variable)) => {
                        with_key += 1;
                        report.warn(format!(
                            "provider {id}: credential from {source}, but its address needs {variable} set"
                        ));
                    }
                    (Some(source), None) => {
                        with_key += 1;
                        report.ok(format!("provider {id}: credential from {source} ({endpoint})"));
                    }
                    (None, _) if !provider.requires_key && added => {
                        report.ok(format!("provider {id}: no key needed ({endpoint})"));
                    }
                    (None, _) if !provider.requires_key => local.push(id),
                    (None, _) if added => {
                        let how = match provider.api_key_env.first() {
                            Some(variable) => format!("set {variable}"),
                            None => format!("run `azazel login {id}`"),
                        };
                        report.warn(format!("provider {id}: no credential, {how} ({endpoint})"));
                    }
                    (None, _) => without.push(id),
                }
            }
            if !local.is_empty() {
                report.ok(format!(
                    "providers needing no key (local servers): {}",
                    local.join(", ")
                ));
            }
            if with_key == 0 {
                report.warn("providers: no API key found; only local servers can be used");
            }
            if !without.is_empty() {
                // Hundreds of names bury the report; the models listing and /login name them.
                report.ok(format!(
                    "providers without a credential: {} (`azazel login` signs in to one; `azazel models --all` lists the models of every provider)",
                    without.len()
                ));
            }
        }
        Err(e) => report.error(format!("providers: {e}")),
    }
    // The cloud providers use the platform's own credentials, looked up when a model is first used.
    #[cfg(feature = "bedrock")]
    {
        let settings = config.providers.get(presets::BEDROCK);
        let region = settings
            .and_then(|s| s.region.as_deref())
            .unwrap_or("from the AWS configuration");
        report.ok(format!(
            "provider bedrock: AWS default credential chain, region {region}"
        ));
    }
    #[cfg(feature = "vertex")]
    {
        let settings = config.providers.get(presets::VERTEX);
        let project = settings
            .and_then(|s| s.project.as_deref())
            .unwrap_or("from the environment or the credentials");
        let location = settings
            .and_then(|s| s.location.as_deref())
            .unwrap_or(azazel_ai::providers::vertex::DEFAULT_LOCATION);
        report.ok(format!(
            "provider vertex: Google application default credentials, project {project}, location {location}"
        ));
    }

    let router = Router::new(
        Vec::new(),
        Catalog::default(),
        config.roles.clone(),
        RetryPolicy::default(),
    );
    if !config.roles.contains_key("default") {
        report.error("role default: not set; run `azazel init` or pass --model provider/id");
    }
    for role in config.roles.keys() {
        let chain: Vec<String> = router
            .resolve(&[ModelSpec::Role(role.clone())])
            .iter()
            .map(ToString::to_string)
            .collect();
        if chain.is_empty() {
            if role != "default" && config.roles.contains_key("default") {
                report.warn(format!("role {role}: resolves to no model"));
            }
        } else {
            report.ok(format!("role {role}: {}", chain.join(", ")));
        }
    }
    if config.limits.max_cost_usd > 0.0 {
        let catalog = Catalog::load(Some(&paths.models_cache()), &config.models);
        let unpriced: Vec<String> = router
            .resolve(&[ModelSpec::Role("default".to_string())])
            .iter()
            .filter(|model| catalog.get(&model.provider, &model.model).cost.is_none())
            .map(ToString::to_string)
            .collect();
        if unpriced.is_empty() {
            report.ok(format!("cost limit: ${:.2} per run", config.limits.max_cost_usd));
        } else {
            report.warn(format!(
                "cost limit: ${:.2} is set, but {} has no known price and never counts towards it",
                config.limits.max_cost_usd,
                unpriced.join(", ")
            ));
        }
    }

    let advisor: Vec<String> = router
        .resolve(&config.advisor.model)
        .iter()
        .map(ToString::to_string)
        .collect();
    match (config.advisor.when, advisor.is_empty()) {
        (AdvisorWhen::Stop, true) => report.warn(
            "advisor: `when = \"stop\"` is set, but [advisor] model names no model; nothing is reviewed",
        ),
        (AdvisorWhen::Stop, false) => report.ok(format!(
            "advisor: {} reviews the lead's work each time it is about to stop",
            advisor.join(", ")
        )),
        (AdvisorWhen::Off, false) => report.ok(format!("advisor: {} answers /advise", advisor.join(", "))),
        (AdvisorWhen::Off, true) => {}
    }
    if config.team.coordinator {
        report.ok("coordinator mode: on for new sessions (the lead plans and delegates)");
    }

    let shell = Shell::resolve(&config.tools.shell);
    report.ok(format!("shell: {} ({})", shell.name(), shell.program.display()));

    match which::which("git") {
        Ok(git) => {
            report.ok(format!("git: {}", git.display()));
            match Checkpoints::new(paths, "doctor", &config.checkpoints)
                .disabled()
                .await
            {
                None => report.ok("checkpoints: on"),
                Some(reason) => report.warn(format!("checkpoints: off, {reason}")),
            }
        }
        Err(_) => report.warn("git: not found on PATH; checkpoints and rewind are off"),
    }
    match azazel_tools::schemes::gh_program() {
        Some(gh) => report.ok(format!(
            "gh: {}; `read` takes pr:// and issue:// addresses, GitHub URLs are read with its login when it is \
             signed in, and /share and /bug upload through it",
            gh.display()
        )),
        None => report.ok(
            "gh: not found on PATH; pr:// and issue:// addresses, /share and the issue of /bug are off, and \
             GitHub URLs are read without a login",
        ),
    }

    let store = Packages::new(paths);
    let packages = store.load();
    match (&packages.problem, store.list()) {
        (Some(why), _) => report.warn(format!("packages: not loaded, {why}")),
        (None, Ok(installed)) if !installed.is_empty() => {
            let names: Vec<String> = installed
                .iter()
                .map(|package| match package.code_enabled {
                    true => format!("{} (code enabled)", package.name),
                    false => package.name.clone(),
                })
                .collect();
            report.ok(format!("packages: {}", names.join(", ")));
        }
        _ => {}
    }
    #[cfg(feature = "lua")]
    for line in tool_overrides(paths, trusted, &config, &packages) {
        report.ok(line);
    }
    let skills = discover(&standard_roots(paths, config.compat.claude, &packages));
    report.ok(format!("skills: {} found", skills.skills.len()));
    for invalid in &skills.invalid {
        report.warn(format!(
            "skill skipped: {}: {}",
            invalid.path.display(),
            invalid.error
        ));
    }
    {
        use azazel_core::rules::{Sources, load};
        let rules = load(&Sources {
            paths: paths.clone(),
            files: true,
            claude_compat: config.compat.claude,
            compat: config.rules.compat,
            stream_rules: config.stream_rules.clone(),
            include_depth: config.context.include_depth,
        });
        report.ok(format!("rules: {} found", rules.rules.len()));
        for (file, problem) in &rules.problems {
            report.warn(format!("rule skipped: {file}: {problem}"));
        }
    }
    #[cfg(feature = "mcp")]
    {
        use azazel_mcp::config::{Approval, Lifecycle, Transport, apply_approvals, config_files, load};
        let mut files = packages.mcp_files.clone();
        files.extend(config_files(paths, trusted));
        let mut loaded = load(&files, &paths.project_root, &|name| std::env::var(name).ok());
        apply_approvals(&mut loaded, paths, &TrustStore::new(paths.trust_file()), false);
        for server in &loaded.servers {
            let target = match &server.transport {
                Transport::Stdio { command, .. } => command,
                Transport::Http { url, .. } => url,
            };
            let state = match (server.enabled, server.lifecycle) {
                (false, _) => "disabled",
                (true, Lifecycle::Eager) => "enabled",
                (true, Lifecycle::Lazy | Lifecycle::LazyKeepAlive) => "enabled, starts on first use",
            };
            match server.approval {
                Approval::Granted => report.ok(format!("mcp server {}: {target} ({state})", server.name)),
                Approval::Waiting => report.warn(format!(
                    "mcp server {}: {target} (waiting for approval: azazel mcp approve {})",
                    server.name, server.name
                )),
                Approval::Rejected => report.ok(format!("mcp server {}: {target} (rejected)", server.name)),
            }
        }
        for (what, why) in &loaded.problems {
            report.warn(format!("mcp {what}: not loaded, {why}"));
        }
    }
    #[cfg(feature = "browser")]
    match azazel_browser::find_binary(&config.browser.path, &|name| std::env::var(name).ok()) {
        Some(binary) => report.ok(format!("browser: {}", binary.display())),
        None => report.warn(format!("browser: {}", azazel_browser::NOT_FOUND)),
    }
    // What `azazel secrets` stored: named, never shown.
    let stored = azazel_ai::ServiceStore::new(paths.secrets_file()).services();
    if !stored.is_empty() {
        let named = |sites: bool| -> Vec<&str> {
            let of_kind = stored
                .iter()
                .filter(|(_, service)| matches!(service, azazel_ai::Service::Site { .. }) == sites);
            of_kind.map(|(name, _)| name.as_str()).collect()
        };
        for (what, names) in [
            ("request credentials", named(false)),
            ("site logins", named(true)),
        ] {
            if !names.is_empty() {
                report.ok(format!("{what} for agents: {}", names.join(", ")));
            }
        }
    }
    let backend = azazel_tools::web::active_backend(&config.web.search, &config.web.searxng_url, &|name| {
        std::env::var(name).ok()
    });
    // The lead's provider answers first when it has a search tool of its own.
    let lead = router
        .resolve(&[ModelSpec::Role("default".to_string())])
        .into_iter()
        .next();
    let searches = |model: &azazel_ai::ModelRef| {
        presets::resolve(&config.providers)
            .unwrap_or_default()
            .iter()
            .any(|provider| provider.id == model.provider && azazel_ai::wire::hosted_api(provider).is_some())
    };
    let hosted = lead
        .as_ref()
        .filter(|model| searches(model))
        .map(azazel_ai::ModelRef::key);
    let provider =
        azazel_tools::web::ProviderSearch::from_config(&config.web.search, config.web.provider_search);
    match (provider, hosted, backend) {
        (azazel_tools::web::ProviderSearch::Only, Some(model), _) => {
            report.ok(format!("web search: provider ({model})"));
        }
        (azazel_tools::web::ProviderSearch::Only, None, _) => report.warn(format!(
            "web search: `provider` is set, but {} has no web search of its own, so every search fails",
            lead.map_or_else(|| "no model".to_string(), |model| model.key()),
        )),
        (azazel_tools::web::ProviderSearch::First, Some(model), name) => {
            report.ok(format!("web search: provider ({model}), then {name}"));
        }
        (_, _, "none") => report.warn(format!(
            "web search: `{}` is not a search backend",
            config.web.search
        )),
        (_, _, name) => report.ok(format!("web search: {name}")),
    }
    #[cfg(feature = "lsp")]
    {
        let places = azazel_tools::lsp::Places::system(paths.lsp_dir());
        let in_project = azazel_tools::lsp::extensions_in(&paths.project_root);
        let mut ready = Vec::new();
        for server in azazel_tools::lsp::known(&config.lsp.servers, &places) {
            let used = server
                .extensions
                .iter()
                .any(|extension| in_project.contains(extension));
            match (server.found.is_some(), server.builtin, used) {
                (true, _, _) => ready.push(server.name),
                // The defaults are optional, unless the project has files for them.
                (false, true, false) => {}
                (false, true, true) => {
                    let how = server.install.unwrap_or_default();
                    let how = if server.installable {
                        format!("`azazel lsp install {}` runs `{how}`", server.name)
                    } else {
                        how
                    };
                    report.warn(format!(
                        "lsp server `{}` is not installed, and this project has {} files: {how}",
                        server.name,
                        server
                            .extensions
                            .iter()
                            .map(|e| format!(".{e}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    ));
                }
                (false, false, _) => {
                    report.warn(format!("lsp server `{}`: its command was not found", server.name))
                }
            }
        }
        if ready.is_empty() {
            report.ok("lsp: no language server is installed");
        } else {
            report.ok(format!("lsp: {}", ready.join(", ")));
        }
    }
    if config.tools.check_on_write {
        let installed = azazel_tools::check::installed(trusted);
        let named = |used: bool| -> Vec<&str> {
            let of_kind = installed.iter().filter(|(_, is_used)| *is_used == used);
            of_kind.map(|(checker, _)| checker.as_str()).collect()
        };
        match named(true) {
            ready if !ready.is_empty() => report.ok(format!("checks on write: {}", ready.join(", "))),
            _ if installed.is_empty() => {
                report.ok("checks on write: none of the built-in checkers is installed");
            }
            _ => {}
        }
        // These run the project's code (build scripts, lint configuration) to check a file.
        for checker in named(false) {
            report.ok(format!(
                "checks on write: {checker}: off, the project is not trusted"
            ));
        }
        for (kind, program) in azazel_tools::check::missing(&config.tools.check) {
            report.warn(format!("checker for `{kind}` files: `{program}` was not found"));
        }
    } else {
        report.ok("checks on write: off");
    }
    if config.tools.format_on_write {
        use azazel_tools::format::{Formatters, Planned};
        let formatters = Formatters::new(config.tools.format.clone(), paths.project_root.clone(), trusted);
        let mut used = Vec::new();
        for (extension, command) in config
            .tools
            .format
            .iter()
            .filter(|(_, command)| !command.trim().is_empty())
        {
            used.push(format!("{command} ({extension})"));
        }
        let mut untrusted = Vec::new();
        for (name, extensions, planned) in formatters.planned() {
            let kinds = match extensions.as_slice() {
                few if few.len() <= 4 => few.join(", "),
                many => format!("{}, … {} kinds", many[..3].join(", "), many.len()),
            };
            match planned {
                Planned::Used { .. } => used.push(format!("{name} ({kinds})")),
                // These run the project's code (a config file in JavaScript, its own copy of
                // the program) to format a file.
                Planned::Untrusted => untrusted.push(name),
            }
        }
        if used.is_empty() {
            report.ok("format on write: no formatter is installed that this project uses");
        } else {
            report.ok(format!("format on write: {}", used.join(", ")));
        }
        for name in untrusted {
            report.ok(format!(
                "format on write: {name}: off, the project is not trusted"
            ));
        }
        for (extension, program) in formatters.missing() {
            report.warn(format!(
                "formatter for `{extension}` files: `{program}` was not found"
            ));
        }
    } else {
        report.ok("format on write: off");
    }
    match azazel_tools::scan::scanner(config.tools.scan.secrets, config.tools.check_report, trusted) {
        Ok(gitleaks) => report.ok(format!("secret scan: {}", gitleaks.display())),
        Err(why) => report.ok(format!("secret scan: {why}")),
    }
    match azazel_tools::ast_grep::program() {
        Some(program) => report.ok(format!("ast_grep: {}", program.display())),
        None => report.ok("ast_grep: off, ast-grep is not installed"),
    }
    #[cfg(feature = "detach")]
    {
        use crate::schedule::{Store, os};
        let schedules = Store::of(paths).list();
        let (triggers, timed): (Vec<_>, Vec<_>) =
            schedules.iter().partition(|schedule| schedule.when.is_trigger());
        match (config.schedule.register, os::scheduler()) {
            (false, _) => report.ok(format!(
                "schedules: {} here, not handed to {} (`schedule.register` is off)",
                timed.len(),
                os::Kind::HERE.name()
            )),
            (true, Ok(_)) => report.ok(format!(
                "schedules: {} here, started by {}",
                timed.len(),
                os::Kind::HERE.name()
            )),
            (true, Err(why)) => report.warn(format!("schedules: {why}")),
        }
        let ci = triggers
            .iter()
            .any(|schedule| schedule.when == crate::schedule::when::When::CiFailure);
        let comments = triggers
            .iter()
            .any(|schedule| schedule.when == crate::schedule::when::When::PrComment);
        if ci && which::which("gh").is_err() {
            report.warn("trigger on ci-failure: `gh` is not on PATH, so CI runs cannot be looked at");
        } else if comments && which::which("gh").is_err() {
            report.warn("trigger on pr-comment: `gh` is not on PATH, so pull requests cannot be looked at");
        } else if !triggers.is_empty() {
            report.ok(format!(
                "triggers: {} here, watched while a session is open",
                triggers.len()
            ));
        }
    }
    let variable = |name: &str| std::env::var(name).ok();
    match crate::telemetry::Wire::from_config(&config.telemetry, &variable) {
        None => report.ok("trace export: off"),
        Some(wire) => {
            report.ok(format!(
                "trace export: {}, {} prompt and reply text",
                wire.describe(),
                if config.telemetry.content {
                    "with"
                } else {
                    "without"
                }
            ));
            let named = &config.telemetry.api_key_env;
            let keyless = wire.headers().is_empty();
            if !named.is_empty() && variable(named).is_none_or(|key| key.trim().is_empty()) {
                report.warn(format!(
                    "trace export: {named} (telemetry.api_key_env) is not set; spans go out without a key"
                ));
            } else if keyless && matches!(wire, crate::telemetry::Wire::Langsmith { .. }) {
                report.warn("trace export: no LangSmith key; set LANGSMITH_API_KEY or telemetry.api_key_env");
            }
        }
    }
    #[cfg(feature = "memory")]
    match &config.embeddings {
        _ if !config.memory.enabled => report.ok("memory: off"),
        Some(embeddings) => report.ok(format!(
            "memory: on, embeddings from {}/{}",
            embeddings.provider, embeddings.model
        )),
        None => report.ok("memory: on, word search only (no [embeddings] configured)"),
    }
    #[cfg(feature = "voice")]
    report
        .findings
        .extend(crate::voice::findings(&config, &credentials));
    report
}

/// The built-in tools the Luau scripts of this project and of the user replace or wrap, one line
/// each. The scripts are loaded the way a session loads them, into a registry of their own.
#[cfg(feature = "lua")]
fn tool_overrides(
    paths: &Paths,
    trusted: bool,
    config: &Config,
    packages: &azazel_core::packages::Loaded,
) -> Vec<String> {
    use std::sync::Arc;

    use azazel_agent::{AgentInfo, Services};
    use azazel_core::{ExtCtx, Headless, McpRegistrar, McpServers, Registry, Ui};

    /// Scripts may add MCP servers as they load; here nothing is started.
    struct NoServers;
    impl McpRegistrar for NoServers {
        fn add_server(&self, _: &str, _: serde_json::Value) -> Result<(), String> {
            Ok(())
        }
    }

    let services = Arc::new(Services::new());
    services.insert(Arc::new(Ui(Arc::new(Headless))));
    services.insert(Arc::new(McpServers(Arc::new(NoServers))));
    let registry = Registry::new(ExtCtx {
        services,
        cwd: paths.cwd.clone(),
        session_id: String::new(),
    });
    let scripts = azazel_lua::LuaExt::new(
        paths.clone(),
        trusted,
        Arc::new(crate::app::credentials(paths, trusted)),
        config
            .permissions
            .additional_dirs
            .iter()
            .map(|dir| paths.project_root.join(dir))
            .collect(),
        azazel_lua::Scripts {
            packaged: packages.scripts.clone(),
            ..azazel_lua::Scripts::default()
        },
    );
    if let Err(e) = registry.load(&scripts) {
        return vec![format!("extensions: not loaded, {e}")];
    }
    let lead = AgentInfo {
        id: "lead".into(),
        def: "lead".into(),
        parent: None,
        depth: 0,
        session_id: String::new(),
    };
    let who = crate::reports::overrider;
    let replaced = registry.tools.replacements(&lead).into_iter();
    let wrapped = registry.tools.wraps().into_iter();
    replaced
        .map(|(by, tool)| format!("tool `{tool}`: replaced by {}", who(&by)))
        .chain(wrapped.map(|(by, tool)| format!("tool `{tool}`: wrapped by {}", who(&by))))
        .collect()
}

/// A provider `--live` asks; `config` is `None` for the clouds, which use their platform's own
/// credentials and have no model list.
struct Target {
    provider: Arc<dyn Provider>,
    http: Option<Arc<HttpProvider>>,
}

impl Target {
    fn status(&self) -> Option<u16> {
        self.http.as_ref().and_then(|http| http.last_status())
    }

    fn failure(&self, id: &str, error: &AiError, took: &str) -> (Severity, String) {
        // The clouds tell no status, so nothing says whether their credential was turned down.
        failure(id, error, self.status(), took)
    }
}

/// The providers the user is signed in to or has a key for.
fn targets(setup: &Setup, credentials: &Arc<Credentials>) -> Vec<Target> {
    let client = http_client();
    let mut targets: Vec<Target> = setup
        .providers
        .iter()
        .filter(|config| crate::models::usable(credentials, config))
        .map(|config| {
            // Cursor is no HTTP model API, and tells no status.
            if config.id == azazel_ai::providers::cursor::ID {
                let provider = azazel_ai::providers::for_config(
                    config.clone(),
                    client.clone(),
                    credentials.clone(),
                    Vec::new(),
                    Default::default(),
                );
                return Target { provider, http: None };
            }
            let http = Arc::new(HttpProvider::new(
                config.clone(),
                client.clone(),
                credentials.clone(),
            ));
            Target {
                provider: http.clone(),
                http: Some(http),
            }
        })
        .collect();
    #[allow(unused_mut)]
    let mut clouds: Vec<Arc<dyn Provider>> = Vec::new();
    #[cfg(feature = "bedrock")]
    {
        let settings = setup.config.providers.get(presets::BEDROCK);
        clouds.push(Arc::new(azazel_ai::providers::bedrock::BedrockProvider::new(
            settings.and_then(|s| s.region.clone()),
            settings.and_then(|s| s.profile.clone()),
        )));
    }
    #[cfg(feature = "vertex")]
    {
        let settings = setup.config.providers.get(presets::VERTEX);
        clouds.push(Arc::new(azazel_ai::providers::vertex::VertexProvider::new(
            settings.and_then(|s| s.project.clone()),
            settings.and_then(|s| s.location.clone()),
            client.clone(),
        )));
    }
    targets.extend(
        clouds
            .into_iter()
            .filter(|provider| provider.configured())
            .map(|provider| Target { provider, http: None }),
    );
    targets
}

/// What a failed request means. Only the kind of failure and the status are told: the body a
/// provider answers with can repeat what was sent. `status` is what the provider answered with;
/// `None` when it answered nothing.
fn failure(id: &str, error: &AiError, status: Option<u16>, took: &str) -> (Severity, String) {
    // Google reports a rejected key as 400, which its classifier tells from other bad requests.
    if status == Some(401) || (status == Some(400) && matches!(error, AiError::Auth(_))) {
        let text = format!("provider {id}: credential rejected; run `azazel login {id}` or replace its key");
        return (Severity::Error, format!("{text} ({took})"));
    }
    let answered = |what: String| format!("answered with an error: {what}");
    let what = match (error, status) {
        (AiError::Network(_) | AiError::Stalled { .. }, _) => "could not be reached".to_string(),
        (_, Some(status @ (402 | 403)))
        | (AiError::Auth(_) | AiError::Quota { .. }, Some(status @ 400..)) => {
            format!("refused, HTTP {status}")
        }
        // The command's own words, a file's path: the error's text is left out.
        (AiError::Auth(_), None) => {
            format!("could not get the credential; check its key or run `azazel login {id}`")
        }
        (AiError::RateLimit { .. }, _) => answered("rate limited".to_string()),
        (AiError::Quota { .. }, _) => answered("usage limit reached".to_string()),
        (AiError::NotInPlan(_), _) => answered("the plan does not include the model".to_string()),
        (AiError::Overloaded, _) => answered("overloaded".to_string()),
        (AiError::Server { status, .. }, _) => answered(format!("server error {status}")),
        (AiError::InvalidRequest(_), Some(status @ 400..)) => answered(format!("HTTP {status}")),
        _ => answered("request refused".to_string()),
    };
    (Severity::Warn, format!("provider {id}: {what} ({took})"))
}

/// Why no credential could be had for `id`. Only a sign-in the provider refused to renew is an
/// error: every other reason says nothing about the credential.
fn no_credential(
    credentials: &Credentials,
    id: &str,
    error: &AiError,
    since: u64,
    took: &str,
) -> (Severity, String) {
    let label = credentials.selected(id);
    let refused = credentials.logins().iter().any(|login| {
        login.provider == id
            && Some(&login.label) == label.as_ref()
            && login.refusal.as_ref().is_some_and(|refusal| {
                // An older refusal stands only when the token itself was turned down.
                refusal.is_final()
                    || (matches!(refusal.status, Some(400 | 401 | 403))
                        && login.last_refresh.is_some_and(|(at, ok)| !ok && at >= since))
            })
    });
    if refused && matches!(error, AiError::Auth(_)) {
        let text = format!("provider {id}: sign-in refused; run `azazel login {id}` ({took})");
        return (Severity::Error, text);
    }
    failure(id, error, None, took)
}

/// The cheapest model the catalogue prices among those the provider listed (all it knows of
/// when there is no list), else the first listed.
// shortcut: the price is the only sign of a small model; upgrade when the catalogue marks them.
fn cheap_model(catalog: &Catalog, id: &str, listed: &[ModelInfo]) -> Option<ModelInfo> {
    let price = |model: &ModelInfo| {
        let price = model.cost.map_or(0.0, |cost| cost.input + cost.output);
        // Free and unpriced entries come last: they are often the ones that are turned away.
        if price > 0.0 { price } else { f64::MAX }
    };
    catalog
        .for_provider(id)
        .into_iter()
        .filter(|model| listed.is_empty() || listed.iter().any(|l| l.id == model.id))
        .min_by(|a, b| price(a).total_cmp(&price(b)))
        .or_else(|| listed.iter().find(|model| !model.id.contains("embed")))
        .cloned()
}

/// One small request to `model`, with no retry and no other model to fall back on.
async fn send_one(provider: &dyn Provider, model: &ModelInfo) -> Result<(), AiError> {
    let request = Request {
        messages: vec![Message::user("Reply with OK.")],
        max_output: Some(SPEND_OUTPUT),
        one_off: true,
        ..Request::default()
    };
    let mut events = provider.stream(model, &request, CancellationToken::new()).await?;
    while let Some(event) = events.next().await {
        match event {
            StreamEvent::Done { .. } => return Ok(()),
            StreamEvent::Error { error, .. } => return Err(error),
            _ => {}
        }
    }
    Err(AiError::Network("the reply ended early".to_string()))
}

/// `future` under `limit`, when there is one; `None` when it passed.
async fn limited<T>(limit: Option<Duration>, future: impl Future<Output = T>) -> Option<T> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, future).await.ok(),
        None => Some(future.await),
    }
}

/// Waits until no other process holds the lock of `auth.json`, for `LIST_TIMEOUT` at most: the
/// renewal that follows waits for it with no limit of its own.
// shortcut: a process that takes the lock right after is waited for without limit; upgrade when
// `azazel-ai` can bound that wait itself.
async fn lock_is_free(auth_file: &Path) -> bool {
    let Ok(lock) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(auth_file.with_extension("json.lock"))
    else {
        // The renewal opens it too and says what is wrong.
        return true;
    };
    let deadline = Instant::now() + crate::models::LIST_TIMEOUT;
    // Dropping the file lets the lock go again.
    while matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    true
}

/// Renews the stored sign-in `config` uses when it is due, before anything that has a time limit:
/// a renewal cut off after the server gave out a new refresh token would lose the sign-in.
/// `Ok(false)` says it can still become due while the provider is checked, so nothing may be cut
/// off then either. `Err(None)` says `auth.json` stayed locked.
async fn renew_if_due(
    config: &ProviderConfig,
    credentials: &Credentials,
    turn: &tokio::sync::Mutex<()>,
) -> Result<bool, Option<AiError>> {
    let login = credentials
        .source(config)
        .is_some_and(|source| source.starts_with("auth.json (login"));
    let Some(label) = login.then(|| credentials.selected(&config.id)).flatten() else {
        return Ok(true);
    };
    let within = |ahead: Duration| {
        let ahead = u64::try_from(ahead.as_millis()).unwrap_or(u64::MAX);
        let soon = now_ms().saturating_add(ahead);
        credentials.logins().iter().any(|login| {
            login.provider == config.id && login.label == label && login.expires.is_some_and(|at| at <= soon)
        })
    };
    if within(REFRESH_MARGIN) {
        // One at a time, so that the lock is not found held by this run's own renewals.
        let _turn = turn.lock().await;
        if !lock_is_free(credentials.auth_file()).await {
            return Err(None);
        }
        let key = account_key(&config.id, &label);
        let renewal = refresh_login(credentials, config, &key, REFRESH_MARGIN)
            .await
            .map_err(Some)?;
        if matches!(renewal, Renewal::CannotRenew { .. }) {
            return Ok(true);
        }
    }
    Ok(!within(
        REFRESH_MARGIN + crate::models::LIST_TIMEOUT + SPEND_TIMEOUT,
    ))
}

/// The findings of one provider.
async fn check(
    target: Target,
    credentials: &Credentials,
    catalog: &Catalog,
    spend: bool,
    turn: &tokio::sync::Mutex<()>,
) -> Report {
    let mut report = Report::default();
    let id = target.provider.id().to_string();
    let started = Instant::now();
    let took = |since: Instant| format!("{:.1} s", since.elapsed().as_secs_f64());
    let mut listed = Vec::new();
    let mut has_list = false;
    // Whether requests may be cut off: not when a login could be renewed inside one.
    let mut bounded = true;
    let since = now_ms();
    if let Some(http) = &target.http {
        let config = http.config();
        match renew_if_due(config, credentials, turn).await {
            Ok(safe) => bounded = safe,
            Err(None) => {
                report.warn(format!(
                    "provider {id}: cannot be checked, its login is due and auth.json is locked ({})",
                    took(started)
                ));
                return report;
            }
            Err(Some(e)) => {
                let (severity, text) = no_credential(credentials, &id, &e, since, &took(started));
                report.add(severity, text);
                return report;
            }
        }
        let limit = bounded.then_some(crate::models::LIST_TIMEOUT);
        let Some(resolved) = limited(limit, credentials.resolve(config)).await else {
            report.warn(format!(
                "provider {id}: cannot be checked, its key did not arrive ({})",
                took(started)
            ));
            return report;
        };
        match resolved {
            Ok(auth) => {
                if let Some(variable) = config.unset_variable()
                    && !matches!(auth, Auth::OAuth { .. })
                {
                    report.warn(format!(
                        "provider {id}: cannot be checked, its address needs {variable} set"
                    ));
                    return report;
                }
            }
            Err(e) => {
                let (severity, text) = no_credential(credentials, &id, &e, since, &took(started));
                report.add(severity, text);
                return report;
            }
        }
        has_list = config.discovery != Discovery::Off;
    }
    if has_list {
        let limit = bounded.then_some(crate::models::LIST_TIMEOUT);
        match limited(limit, target.provider.list_models()).await {
            Some(Ok(models)) => {
                report.ok(format!(
                    "provider {id}: works, {} models listed ({})",
                    models.len(),
                    took(started)
                ));
                listed = models;
            }
            Some(Err(e)) => {
                let status = target.status();
                let (severity, text) = target.failure(&id, &e, &took(started));
                report.add(severity, text);
                // A key may be let in where listing is not, or the list may cost nothing while
                // the account has nothing left: only the request can tell.
                let refused = matches!(status, Some(402 | 403))
                    || (status.is_some() && matches!(e, AiError::Auth(_) | AiError::Quota { .. }));
                if !refused || matches!(severity, Severity::Error) {
                    return report;
                }
            }
            None => {
                report.warn(format!("provider {id}: could not be reached ({})", took(started)));
                return report;
            }
        }
    } else {
        report.ok(format!(
            "provider {id}: cannot be checked this way (no model list) ({})",
            took(started)
        ));
    }
    if !spend {
        return report;
    }
    let Some(model) = cheap_model(catalog, &id, &listed) else {
        report.warn(format!("provider {id}: no request sent, no model of it is known"));
        return report;
    };
    let started = Instant::now();
    let limit = bounded.then_some(SPEND_TIMEOUT);
    match limited(limit, send_one(target.provider.as_ref(), &model)).await {
        Some(Ok(())) => report.ok(format!(
            "provider {id}: works, {} answered a request ({})",
            model.id,
            took(started)
        )),
        Some(Err(e)) => {
            let (severity, text) = target.failure(&id, &e, &took(started));
            report.add(severity, format!("{text}, asking {}", model.id));
        }
        None => report.warn(format!(
            "provider {id}: could not be reached ({}), asking {}",
            took(started),
            model.id
        )),
    }
    report
}

/// `--live`: asks the providers, all at the same time, and prints what each answered as soon as
/// it did, so that a slow one hides no other. Whether there was an error.
async fn live_checks(cli: &Cli, paths: &Paths, trusted: bool, spend: bool) -> bool {
    let mut report = Report::default();
    let setup = match Setup::new(cli, paths.clone(), trusted) {
        Ok(setup) => setup,
        Err(e) => {
            report.error(format!("live check: {}", redact(&e)));
            print!("{}", report.render());
            return true;
        }
    };
    let catalog = Catalog::load(Some(&paths.models_cache()), &setup.config.models);
    let credentials = Arc::new(crate::app::credentials(paths, trusted).configured(&setup.config.providers));
    let targets = targets(&setup, &credentials);
    if targets.is_empty() {
        report.warn("live check: no provider has a credential");
        print!("{}", report.render());
    }
    let turn = tokio::sync::Mutex::new(());
    let mut checks: FuturesUnordered<_> = targets
        .into_iter()
        .map(|target| check(target, &credentials, &catalog, spend, &turn))
        .collect();
    let mut failed = false;
    while let Some(checked) = checks.next().await {
        print!("{}", checked.render());
        failed |= checked.has_errors();
    }
    failed
}

/// Runs `azazel doctor`: prints the report; the exit code is 1 when a finding is an error.
pub async fn run(cli: &Cli, paths: &Paths, trusted: bool, live: bool, spend: bool) -> u8 {
    // Reading credentials through a key command can take a moment; nothing else here blocks.
    let report = match tokio::time::timeout(Duration::from_secs(30), examine(paths, trusted)).await {
        Ok(report) => report,
        Err(_) => {
            eprintln!("azazel: doctor timed out");
            return 1;
        }
    };
    print!("{}", report.render());
    let mut failed = report.has_errors();
    if live {
        if spend {
            println!("--spend: sending one small request to each provider, which uses your accounts");
        }
        failed |= live_checks(cli, paths, trusted, spend).await;
    }
    u8::from(failed)
}
