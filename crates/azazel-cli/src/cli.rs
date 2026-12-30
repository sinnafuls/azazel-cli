//! Command-line definition.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// The final assistant text.
    Text,
    /// One JSON event per line.
    Json,
}

#[cfg(feature = "lua")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub enum ExtAction {
    /// Write the type declarations of the `azazel` global to ~/.azazel/types/azazel.d.luau
    Types,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum PkgAction {
    /// Install a package: a git URL, github:<owner>/<repo>[@ref], npm:<name>[@version], a directory,
    /// or a registry name
    Add {
        source: String,
        /// The name to install it under instead of its own
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Show the installed packages
    List,
    /// Fetch the newest version of one package, or of all
    Update { name: Option<String> },
    /// Uninstall a package
    Remove { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum SkillsAction {
    /// Install a package of skills, or offer one skill of a package to the model: <package>/<skill>
    Add { source: String },
    /// Show every skill available in this project, with who made it and how often it was used
    List {
        /// Only the user's own skills that nobody has used for `skills.stale_days`
        #[arg(long)]
        stale: bool,
    },
    /// Uninstall the package of that name
    Remove { name: String },
    /// Lock a skill: agents may not change or archive it
    Pin { name: String },
    /// Let agents change a skill they made again
    Unpin { name: String },
    /// Move a skill of this project or of your home to its `.archive` folder; nothing is deleted
    Archive { name: String },
    /// Move an archived skill back
    Restore { name: String },
    /// Mark skills nobody uses as stale and archive unused agent-made ones (`skills.archive_days`)
    Curate {
        /// Show what would be archived and change nothing
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum SessionsAction {
    /// The sessions started in this folder, most recently used first
    List {
        /// Of every project
        #[arg(long)]
        all_projects: bool,
        /// Of every folder of this project, not only this one
        #[arg(long)]
        all_folders: bool,
        /// Archived sessions too (those of `azazel -p --archived`)
        #[arg(long)]
        all: bool,
        /// One JSON object per session
        #[arg(long)]
        json: bool,
    },
    /// Sessions whose messages contain a text (case-insensitive)
    Search {
        query: String,
        /// In every project
        #[arg(long)]
        all_projects: bool,
        /// In every folder of this project, not only this one
        #[arg(long)]
        all_folders: bool,
        /// One JSON object per matching line
        #[arg(long)]
        json: bool,
    },
    /// Delete a session: its file and its sub-agents' transcripts
    Delete {
        /// A path to its file, or its id (a unique prefix is enough)
        session: String,
        /// Do not ask first
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Delete the unpinned sessions not used for a while
    Prune {
        /// How long unused: 30d, 12h, 2w
        #[arg(long, value_name = "AGE", default_value = "30d")]
        older_than: String,
        /// In every project
        #[arg(long)]
        all_projects: bool,
        /// Only list what would be deleted
        #[arg(long)]
        dry_run: bool,
    },
    /// Write a session to a file (the latest of this project when no id is given)
    Export {
        session: Option<String>,
        /// markdown, html or jsonl; else taken from the file name, else markdown
        #[arg(long, value_enum)]
        format: Option<crate::export::Format>,
        /// The file to write, or - for standard output
        #[arg(short = 'o', long = "output-file", value_name = "FILE")]
        file: Option<PathBuf>,
        /// Hide secrets and leave out what files held, for sharing
        #[arg(long)]
        sanitize: bool,
    },
    /// Make a session of this project from a session file or an export as JSON lines: a path
    /// or an https:// address
    Import {
        #[arg(value_name = "FILE|URL")]
        source: String,
        /// The project to bring it into instead of this one
        #[arg(long, value_name = "DIR")]
        project: Option<PathBuf>,
    },
}

/// The checks, the end and the time zone of a schedule (`azazel schedule add`).
#[cfg(feature = "detach")]
#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct ScheduleLimits {
    /// At each due time, run the prompt only when this shell command holds (exits 0)
    #[arg(long = "if", value_name = "COMMAND")]
    pub if_run: Option<String>,
    /// The exit code the --if command holds with, instead of 0
    #[arg(long, value_name = "CODE", requires = "if_run", allow_hyphen_values = true)]
    pub if_is: Option<i32>,
    /// The --if command holds only when what it prints matches this regular expression
    #[arg(long, value_name = "REGEX", requires = "if_run")]
    pub if_matches: Option<String>,
    /// The --if command holds only when it prints something else than the time before
    #[arg(long, requires = "if_run")]
    pub if_changes: bool,
    /// At each due time, before anything else, run this shell command: once it holds, the
    /// schedule ends
    #[arg(long = "until", value_name = "COMMAND")]
    pub until_run: Option<String>,
    /// The exit code the --until command holds with, instead of 0
    #[arg(long, value_name = "CODE", requires = "until_run", allow_hyphen_values = true)]
    pub until_is: Option<i32>,
    /// The --until command holds only when what it prints matches this regular expression
    #[arg(long, value_name = "REGEX", requires = "until_run")]
    pub until_matches: Option<String>,
    /// The --until command holds only when it prints something else than the time before
    #[arg(long, requires = "until_run")]
    pub until_changes: bool,
    /// End the schedule this long after it is added: 2h, 7d
    #[arg(long, value_name = "LENGTH")]
    pub ends_after: Option<String>,
    /// End the schedule at this time, written as `at` takes it
    #[arg(long, value_name = "TIME")]
    pub ends_at: Option<String>,
    /// End the schedule once its prompt has run this many times
    #[arg(long, value_name = "N")]
    pub times: Option<u32>,
    /// The time zone the cron expression or `at` time is in: Europe/Berlin, UTC
    #[arg(long, value_name = "ZONE")]
    pub tz: Option<String>,
}

#[cfg(feature = "detach")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ScheduleAction {
    /// Add a schedule: `add "0 9 * * 1-5" "<prompt>"`, `add every 10m "<prompt>"`,
    /// `add at +2h "<prompt>"`, or `add --on ci-failure "<prompt>"`
    Add {
        /// Run when this happens instead of at a time: ci-failure, pr-comment, slack:<channel id>, or file:<glob>
        #[arg(long, value_name = "EVENT")]
        on: Option<String>,
        /// Send the prompt to this session every time, instead of starting a new one
        #[arg(long, value_name = "ID", conflicts_with = "new")]
        session: Option<String>,
        /// Start a new background session every time (what a time does unless --session is given)
        #[arg(long)]
        new: bool,
        /// When to run (five cron fields, `every 10m`, `at +2h`), then the prompt as the last word
        #[arg(required = true, value_name = "WHEN… PROMPT")]
        spec: Vec<String>,
        #[command(flatten)]
        limits: Box<ScheduleLimits>,
    },
    /// The schedules of this project: state, next run, what the last run and the checks came to
    List {
        /// One JSON object per schedule
        #[arg(long)]
        json: bool,
    },
    /// Remove a schedule, from the system's scheduler too
    Rm {
        /// Its id as `azazel schedule list` shows it (the start of it is enough)
        id: String,
    },
    /// Stop a schedule from running until it is resumed; it leaves the system's scheduler
    Pause {
        /// Its id as `azazel schedule list` shows it (the start of it is enough)
        id: String,
    },
    /// Let a paused schedule run again
    Resume {
        /// Its id as `azazel schedule list` shows it (the start of it is enough)
        id: String,
    },
    /// Run a schedule now
    Run {
        /// Its id as `azazel schedule list` shows it (the start of it is enough)
        id: Option<String>,
        /// Run only what is due now: every schedule of the project, or the one named
        #[arg(long)]
        due: bool,
        /// How the system's scheduler calls it: run only when due, and print nothing
        #[arg(long, hide = true)]
        scheduled: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum AuthAction {
    /// Where each provider's credential comes from, without printing it
    Status {
        /// One JSON object per provider
        #[arg(long)]
        json: bool,
    },
    /// Renew stored sign-ins whose access token is about to run out, with no request to a model.
    /// A renewal that fails or is refused exits 1 and says why, even when the token in hand still
    /// works: that is the point of asking early. Safe to run beside any other azazel process
    Refresh {
        /// Only this provider's sign-ins; every stored sign-in when left out
        provider: Option<String>,
        /// Only this account of the provider (`azazel login --as`); every account when left out
        #[arg(long, value_name = "LABEL", requires = "provider")]
        account: Option<String>,
        /// Renew a token that has this many minutes left or fewer (at most 525600, a year)
        #[arg(long, value_name = "MINUTES", default_value_t = 30,
              value_parser = clap::value_parser!(u64).range(..=525_600))]
        within: u64,
        /// One JSON array, an object per sign-in
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum RolesAction {
    /// Point a role at a model, with the models it falls back on after it; --thinking gives
    /// the level the role asks its model for
    Set {
        role: String,
        /// The model, then the fallbacks in order: provider/id[:level], a name as --model takes
        /// it, or @role
        #[arg(required = true, value_name = "MODEL")]
        models: Vec<String>,
        /// Write this project's config instead of the home config (a trusted project only)
        #[arg(long)]
        project: bool,
    },
    /// Take a role out of the home config (or the project's), so that it falls back to the
    /// next config file, or its built-in value
    Clear {
        role: String,
        /// Take it out of this project's config instead of the home config
        #[arg(long)]
        project: bool,
    },
    /// Every role at once, saved under a name
    Preset {
        #[command(subcommand)]
        action: PresetAction,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum PresetAction {
    /// Save every role as it is now as a preset, in the home config
    Save { name: String },
    /// Write every role of a saved preset into the home config (or the project's)
    Load {
        name: String,
        /// Write this project's config instead of the home config (a trusted project only)
        #[arg(long)]
        project: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigAction {
    /// Print the value of a setting in effect and which layer sets it: `get permissions.mode`
    Get {
        /// The setting, as `table.key`
        key: String,
    },
    /// Write a setting into the home config: `set retry.max_attempts 5`, or a list as TOML
    /// (`set triggers.slack_users '["U0123ABCD"]'`)
    Set {
        /// The setting, as `table.key`
        key: String,
        /// The value; a list is comma-separated or written as a TOML array. An empty value is
        /// not "back to the default": to take the setting out of the config, use `config unset`
        value: String,
        /// Write this project's config instead of the home config (a trusted project only)
        #[arg(long)]
        project: bool,
    },
    /// Take a setting (or one entry of a table) out of the home config, so that it falls back
    /// to the next config file or its default: `unset retry.max_attempts`
    Unset {
        /// The setting, as `table.key`
        key: String,
        /// Take it out of this project's config instead of the home config (a trusted project only)
        #[arg(long)]
        project: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum SecretsAction {
    /// Store a credential that is added to the agents' requests to one host
    Add {
        /// A name for the service
        name: String,
        /// The host the requests go to: api.example.com, *.example.com or localhost:8080
        #[arg(long)]
        host: String,
        /// A request header, as "Name: value"; - reads it from the terminal
        #[arg(long, value_name = "HEADER", allow_hyphen_values = true)]
        header: Option<String>,
        /// A query parameter, as "name=value"; - reads it from the terminal
        #[arg(long, value_name = "PARAMETER", allow_hyphen_values = true)]
        query: Option<String>,
        /// Basic authentication, as "user:password"; - reads it from the terminal
        #[arg(long, value_name = "LOGIN", allow_hyphen_values = true)]
        basic: Option<String>,
    },
    /// Store the login of a site, which the browser tool types into its sign-in page
    AddSite {
        /// The address of the sign-in page; * stands for any run of characters in its path
        url_pattern: String,
        #[arg(long)]
        username: String,
        /// Asked for at the terminal when left out
        #[arg(long, allow_hyphen_values = true)]
        password: Option<String>,
        /// A name for the login; taken from the host of the page when left out
        #[arg(long)]
        name: Option<String>,
    },
    /// What is stored, without the secrets
    List {
        /// One JSON object per entry
        #[arg(long)]
        json: bool,
    },
    /// Forget a stored credential or login
    #[command(alias = "remove")]
    Rm { name: String },
}

#[derive(Debug, Clone, PartialEq, Subcommand)]
pub enum Sub {
    /// Choose the default model and create this project's config file
    Init,
    /// Check the installation and this project's setup
    Doctor {
        /// Ask each provider you have a credential for to list its models
        #[arg(long)]
        live: bool,
        /// Also send one small request to each provider, which uses your account
        #[arg(long, requires = "live")]
        spend: bool,
    },
    /// Write a bug report (version, system, doctor, settings without secrets, log) as a zip
    Bug {
        /// What went wrong
        #[arg(value_name = "DESCRIPTION")]
        description: Vec<String>,
        /// Include the latest session of this project, secrets hidden
        #[arg(long)]
        transcript: bool,
        /// Include this session instead: a path to its file, or its id
        #[arg(long, value_name = "PATH|ID")]
        session: Option<String>,
        /// Open an issue on azazel's repository with the summary, through `gh`
        #[arg(long)]
        issue: bool,
    },
    /// Sign in to a provider, or store its API key, in ~/.azazel/auth.json
    Login {
        /// The provider; asked for when left out
        provider: Option<String>,
        /// Store an API key even when the provider also has a sign-in
        #[arg(long)]
        key: bool,
        /// Sign in without a browser on this machine, with a code entered on another device
        /// (openai-codex)
        #[arg(long)]
        device: bool,
        /// Sign in through a GitHub Enterprise at this domain (github-copilot)
        #[arg(long, value_name = "DOMAIN")]
        enterprise: Option<String>,
        /// Keep it as another account of the provider, under this label
        #[arg(long = "as", value_name = "LABEL")]
        label: Option<String>,
        /// List the stored sign-ins instead: when each was made, when its access token runs out
        /// and how its last renewal went; with `--output json`, as a JSON array
        #[arg(long, conflicts_with_all = ["provider", "key", "device", "enterprise", "label"])]
        status: bool,
    },
    /// Forget the stored key or login of a provider
    Logout {
        provider: String,
        /// The account to forget; the default account when left out
        #[arg(long, value_name = "LABEL")]
        account: Option<String>,
    },
    /// Credentials of the providers
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    /// Read and change settings without opening the UI
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Credentials the agents use without seeing them: API keys by host, logins by site
    Secrets {
        #[command(subcommand)]
        action: SecretsAction,
    },
    /// List the models of the providers you have a credential for
    Models {
        /// Only models whose name matches this, fuzzily
        query: Option<String>,
        /// Only this provider's models
        #[arg(long, value_name = "ID")]
        provider: Option<String>,
        /// Every model in the catalogue, credential or not
        #[arg(long)]
        all: bool,
        /// One JSON object per model
        #[arg(long)]
        json: bool,
    },
    /// The model roles: each one's models, what it resolves to, its thinking level and where it
    /// is set; `set`, `clear` and `preset` change them
    Roles {
        #[command(subcommand)]
        action: Option<RolesAction>,
        /// JSON: one object per role
        #[arg(long, global = true)]
        json: bool,
    },
    /// Print a completion script for a shell
    Completions { shell: clap_complete::Shell },
    /// What changed in each release, newest first
    Changelog {
        /// Only the releases newer than this version
        #[arg(long, value_name = "VERSION")]
        since: Option<String>,
    },
    /// What your Claude, ChatGPT and OpenCode Go subscriptions have left, and when each window resets
    Usage {
        /// One JSON array, an object per account
        #[arg(long)]
        json: bool,
    },
    /// Requests, tokens and cost over time and per provider, model, project and agent, from the usage log
    Stats {
        /// How many days back, today included (30 when no window is given)
        #[arg(long, value_name = "N", conflicts_with_all = ["period", "since"])]
        days: Option<u32>,
        /// A calendar window: today, the last 7 days, this month, this year, or everything
        #[arg(long, value_enum, conflicts_with = "since")]
        period: Option<crate::stats::Period>,
        /// What the table groups by
        #[arg(long, value_enum, default_value = "provider")]
        by: crate::stats::By,
        /// From this day on, as 2026-03-01
        #[arg(long, value_name = "DATE")]
        since: Option<String>,
        /// One JSON object
        #[arg(long)]
        json: bool,
        /// Import the history of the session files into the log again
        #[arg(long)]
        rebuild: bool,
    },
    /// List, search, delete, prune and export sessions
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// What the last request of a session was made of: tokens by category
    Context {
        /// A path to its file, or its id; the latest session of this project when left out
        session: Option<String>,
        /// One JSON object
        #[arg(long)]
        json: bool,
    },
    /// Write a session to a file: Markdown, HTML or JSON lines
    Export {
        /// A path to its file, or its id; the latest session of this project when left out
        session: Option<String>,
        /// markdown, html or jsonl; else taken from the file name, else markdown
        #[arg(long, value_enum)]
        format: Option<crate::export::Format>,
        /// The file to write, or - for standard output
        #[arg(short = 'o', long = "output-file", value_name = "FILE")]
        file: Option<PathBuf>,
        /// Hide secrets and leave out what files held, for sharing
        #[arg(long)]
        sanitize: bool,
    },
    /// Pick a recent session of any project and open it in the interactive UI
    Open,
    /// Install the newest release from GitHub over this binary
    Update {
        /// Only report whether a newer release exists
        #[arg(long)]
        check: bool,
    },
    /// Tools for writing Luau extensions
    #[cfg(feature = "lua")]
    Ext {
        #[command(subcommand)]
        action: ExtAction,
    },
    /// Work on an objective until the checker verifies it; exits 0 when done, 2 when not
    Goal {
        /// What should be true when the work is finished
        objective: String,
        /// Failed attempts to finish after which the goal fails
        #[arg(long, value_name = "N")]
        max_iterations: Option<u32>,
        /// Stop when this much has been spent
        #[arg(long, value_name = "USD")]
        max_cost: Option<f64>,
        /// Stop after this long
        #[arg(long, value_name = "N")]
        max_minutes: Option<u64>,
    },
    /// Manage MCP servers
    #[cfg(feature = "mcp")]
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Bring over what pi, omp, jcode, Claude Code, Codex CLI, Hermes, OpenCode, Gemini CLI, Qwen
    /// Code, Kimi CLI, Mistral Vibe, DeepSeek TUI, Continue, Crush, Goose, Cline, Roo Code, Kilo
    /// Code, Aider, OpenClaw, Antigravity CLI, GitHub Copilot CLI and Cloudroom hold: models, keys,
    /// skills, commands, agents, MCP servers, rules, settings, chats and memory
    Migrate {
        /// Where from: pi, omp, jcode, claude, codex, hermes, opencode, kilo, gemini, qwen, kimi, vibe,
        /// deepseek, continue, crush, goose, cline, roo, editors, aider, openclaw, antigravity, copilot, cloudroom or all; several separated by commas
        #[arg(long, value_name = "SOURCE", value_delimiter = ',')]
        from: Vec<String>,
        /// Only these kinds: models, keys, skills, commands, agents, mcp, rules, settings, chats, memory
        #[arg(long, value_name = "KINDS", value_delimiter = ',')]
        only: Vec<String>,
        /// Say what would be brought over, and write nothing
        #[arg(long)]
        dry_run: bool,
        /// Replace what is already there instead of leaving it
        #[arg(long)]
        overwrite: bool,
        /// A project whose own files (skills, commands, MCP servers) are brought over, instead of this one; may be
        /// given several times
        #[arg(long, value_name = "DIR")]
        project: Vec<PathBuf>,
        /// Bring over the own files of every project the sources know of
        #[arg(long, conflicts_with = "project")]
        all_projects: bool,
        /// Rename the tool calls of conversations imported earlier to azazel's tools, keeping a copy of each file it changes
        #[arg(long, conflicts_with_all = ["from", "only", "dry_run", "overwrite", "project", "all_projects"])]
        fix_chats: bool,
    },
    /// Move over from another coding agent: opens the interactive UI, where the agent brings your
    /// setup over with you
    Convert,
    /// Install and manage packages of skills, agents, commands and extensions
    Pkg {
        #[command(subcommand)]
        action: PkgAction,
    },
    /// Install and list skills
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// List the language servers and install the ones azazel can
    #[cfg(feature = "lsp")]
    Lsp {
        #[command(subcommand)]
        action: LspAction,
    },
    /// Sign in to sites in the agents' own browser profile
    #[cfg(feature = "browser")]
    Browser {
        #[command(subcommand)]
        action: BrowserAction,
    },
    /// Install and remove Cua Driver, the helper of the `screen` tool
    #[cfg(feature = "screen")]
    Screen {
        #[command(subcommand)]
        action: ScreenAction,
    },
    /// Show the rule files of this project and test one
    Rules {
        #[command(subcommand)]
        action: RulesAction,
    },
    /// List, show and delete the saved Luau scripts that `eval` scripts run with `tools.run`
    Scripts {
        #[command(subcommand)]
        action: ScriptsAction,
    },
    /// Serve one session to another program: JSON lines on standard input and output
    Rpc {
        /// Instead of a session of its own, connect standard input and output to this
        /// background session
        #[arg(long, value_name = "ID")]
        attach: Option<String>,
    },
    /// Run a prompt in a background session and print the session's id
    #[cfg(feature = "detach")]
    Bg {
        /// A name for this request: the same command sent again starts nothing and prints
        /// the id of the session the first one started
        #[arg(long, value_name = "ID")]
        request_id: Option<String>,
        /// What to do
        #[arg(required = true, value_name = "PROMPT")]
        prompt: Vec<String>,
    },
    /// List the background sessions that are running
    #[cfg(feature = "detach")]
    Ps {
        /// One JSON object per session
        #[arg(long)]
        json: bool,
    },
    /// Show what a background session has done so far
    #[cfg(feature = "detach")]
    Logs {
        /// Its id as `azazel ps` shows it (the start of it is enough), or its name
        id: String,
        /// Keep printing as the session goes on
        #[arg(short = 'f', long)]
        follow: bool,
        /// The frames as they were written, one JSON object per line
        #[arg(long)]
        json: bool,
    },
    /// Open a background session in the UI; --plain shows it as lines instead
    #[cfg(feature = "detach")]
    Attach {
        /// Its id as `azazel ps` shows it (the start of it is enough), or its name
        id: String,
        /// End the background session after its current work, which disconnects every client,
        /// and continue it here
        #[arg(long)]
        take: bool,
        /// With --take: stop the current work instead of waiting for it
        #[arg(long, requires = "take")]
        now: bool,
    },
    /// Stop a background session
    #[cfg(feature = "detach")]
    Kill {
        /// Its id as `azazel ps` shows it (the start of it is enough), or its name
        id: String,
    },
    /// The process of one background session; `azazel bg` starts it
    #[cfg(feature = "detach")]
    #[command(hide = true)]
    Host {
        /// The id the session is listed under
        #[arg(long)]
        id: String,
        /// How long to stay with nothing to do and nobody attached
        #[arg(long, value_name = "SECONDS", default_value_t = 600)]
        idle_secs: u64,
        /// The name `azazel bg` was given for the first message
        #[arg(long, value_name = "ID")]
        request_id: Option<String>,
        /// The first message; without one the session waits for a client
        #[arg(value_name = "PROMPT")]
        prompt: Vec<String>,
    },
    /// Follow and steer the background sessions from a browser or a phone
    #[cfg(feature = "remote")]
    Remote(RemoteArgs),
    /// Serve the background sessions to a browser behind a user name and password, as a server
    #[cfg(feature = "serve")]
    Serve(ServeArgs),
    /// Connect this PC to a hosted azazel, so its sessions can work on this PC's files
    #[cfg(feature = "connect")]
    Connect(ConnectArgs),
    /// Run prompts at a time or when something happens: add, list, rm, run
    #[cfg(feature = "detach")]
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Serve editors that speak the Agent Client Protocol, on standard input and output
    #[cfg(feature = "acp")]
    Acp,
    /// Show, search and forget what is remembered about this project
    #[cfg(feature = "memory")]
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Rebuild the index of this project's code that `semantic_search` uses
    #[cfg(feature = "memory")]
    Index,
    /// Manage collections of documents that `semantic_search` can look through
    #[cfg(feature = "memory")]
    Rag {
        #[command(subcommand)]
        action: RagAction,
    },
}

#[cfg(feature = "memory")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum MemoryAction {
    /// Every memory of this project and the global ones
    List,
    /// The memories closest to a query
    Search {
        query: String,
        #[arg(long, value_name = "N", default_value_t = 8)]
        limit: usize,
    },
    /// Delete a memory by its id
    Forget { id: String },
    /// Every memory as JSON lines
    Export,
}

#[cfg(feature = "memory")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum RagAction {
    /// Index files or directories into the collection `docs:<name>`
    Add {
        name: String,
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
    /// The document collections and their sizes
    List,
    /// Delete a collection from the index
    Remove { name: String },
}

#[cfg(feature = "mcp")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum McpAction {
    /// Show every configured server and whether it connects
    List,
    /// Add a server: `azazel mcp add <name> -- <command> [args…]` or `azazel mcp add <name> --url <url>`
    Add {
        name: String,
        /// Write to this project's .azazel/mcp.json instead of ~/.azazel/mcp.json
        #[arg(long)]
        project: bool,
        /// A remote server's address (streamable HTTP)
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// A header sent with every request to --url; repeat for more
        #[arg(long = "header", value_name = "NAME=VALUE")]
        headers: Vec<String>,
        /// The command that starts a local server, after `--`
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Remove a server from the config file that defines it
    Remove { name: String },
    /// Log in to a remote server in the browser
    Login { name: String },
    /// Forget the stored login of a remote server
    Logout { name: String },
    /// Let servers this project defines start, now and in later sessions
    Approve {
        /// The servers; with --all, every one that waits for approval
        names: Vec<String>,
        #[arg(long)]
        all: bool,
    },
    /// Keep a server this project defines from starting
    Reject { name: String },
    /// Serve azazel to another MCP client on standard input and output
    Serve,
    /// Copy the servers another client is configured with into ~/.azazel/mcp.json
    Import {
        /// claude-desktop, claude-code, cursor, vscode, windsurf or jcode; all of them when left out
        client: Option<String>,
        /// Import every server found without asking; names already configured are left alone
        #[arg(long)]
        yes: bool,
    },
}

#[cfg(feature = "lsp")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum LspAction {
    /// Every known language server: whether it is installed, and where from
    List {
        /// One JSON array, an object per server
        #[arg(long)]
        json: bool,
    },
    /// Install a language server into ~/.azazel/lsp
    Install {
        /// A name from `azazel lsp list` (rust, typescript, python, go)
        server: String,
    },
}

#[cfg(feature = "browser")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum BrowserAction {
    /// Show the agents' browser profile in a window, to sign in to sites; waits until it is closed
    Open {
        /// An http or https address to open the window on
        url: Option<String>,
    },
}

#[cfg(feature = "screen")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ScreenAction {
    /// Say whether Cua Driver is installed and unchanged
    Status,
    /// Download the pinned Cua Driver into ~/.azazel/cua-driver, check it and install it
    Install,
    /// Delete ~/.azazel/cua-driver
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ScriptsAction {
    /// Show every saved script and where it comes from
    List,
    /// Print one script with its description and source
    Show {
        /// The script's name
        name: String,
    },
    /// Delete one script's file
    Delete {
        /// The script's name
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum RulesAction {
    /// Show every rule, where it comes from and when it applies
    List,
    /// Say whether a rule file would apply to a path, a text or a tool
    Test {
        /// The rule file
        rule: PathBuf,
        /// Match the rule's trigger against this file's text; `-` reads standard input
        #[arg(long, value_name = "FILE|-")]
        text: Option<String>,
        /// Match the rule's paths against this path
        #[arg(long, value_name = "PATH")]
        path: Option<String>,
        /// Say whether the rule checks calls to this tool
        #[arg(long, value_name = "NAME")]
        tool: Option<String>,
    },
}

/// The flags of `azazel remote`.
#[cfg(feature = "remote")]
#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct RemoteArgs {
    /// The port to listen on (7420 unless `[remote] port` says otherwise; 0 lets the system choose)
    #[arg(long, value_name = "N")]
    pub port: Option<u16>,
    /// The address of your own tunnel or reverse proxy in front of the server
    #[arg(long, value_name = "URL", conflicts_with_all = ["tunnel", "tailscale", "share"])]
    pub public_url: Option<String>,
    /// Reach it from other devices through a Cloudflare quick tunnel
    #[arg(long, conflicts_with_all = ["tailscale", "share"])]
    pub tunnel: bool,
    /// Reach it from other devices through Tailscale
    #[arg(long, conflicts_with = "share")]
    pub tailscale: bool,
    /// Reach it from other devices the way `[remote] access` says
    #[arg(long)]
    pub share: bool,
    /// Make the first link a view link: it can watch but not steer
    #[arg(long)]
    pub view: bool,
    /// Print the first line as JSON: {"url", "pair", "port"}
    #[arg(long)]
    pub json: bool,
}

/// The flags and actions of `azazel serve`.
#[cfg(feature = "serve")]
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ServeArgs {
    /// The address to listen on (`[serve] bind`, 127.0.0.1 unless set)
    #[arg(long, value_name = "ADDRESS")]
    pub bind: Option<String>,
    /// The port to listen on (`[serve] port`, 7420 unless set; 0 lets the system choose)
    #[arg(long, value_name = "N")]
    pub port: Option<u16>,
    /// Listen on a non-loopback address over plain HTTP, with no TLS and no `https://` public URL
    #[arg(long)]
    pub insecure_http: bool,
    #[command(subcommand)]
    pub action: Option<ServeAction>,
}

/// The flags of `azazel connect`.
#[cfg(feature = "connect")]
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConnectArgs {
    /// The address of the server (`https://azazel.example.com`); not needed again once paired
    #[arg(value_name = "URL")]
    pub url: Option<String>,
    /// The one-time code the server's Machines page shows
    #[arg(long, value_name = "CODE")]
    pub code: Option<String>,
    /// The name this PC shows on the server (`[connect] name`, else the host name)
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// What the server may do on this PC: read, edit or full (`[connect] allow`, default edit)
    #[arg(long, value_name = "LEVEL")]
    pub allow: Option<azazel_core::config::ConnectAllow>,
}

#[cfg(feature = "serve")]
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ServeAction {
    /// Set a new password, read from standard input, and sign every session out
    Password,
    /// List the signed-in sessions, or sign them all out
    Sessions {
        /// Sign every session out
        #[arg(long)]
        revoke_all: bool,
    },
}

#[derive(Debug, Parser)]
#[command(name = "azazel", version, about = "A team of coding agents in your terminal")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Sub>,

    /// Run the prompt without the interactive UI and print the result
    #[arg(short = 'p', long = "print")]
    pub print: bool,

    /// The prompt: the first message of the session, or with -p the whole run; `--` before it
    /// when it starts like a subcommand
    #[arg(value_name = "PROMPT")]
    pub prompt: Vec<String>,

    /// Model to use, as provider/model[:thinking] or @role; repeat to add fallbacks
    #[arg(long = "model", value_name = "SPEC", global = true)]
    pub model: Vec<String>,

    /// What the model-cycling keys (ctrl+p) step through in this run, in place of the
    /// favourites: models and @roles, separated by commas
    #[arg(long = "models", value_name = "SPECS", value_delimiter = ',', global = true)]
    pub models: Vec<String>,

    /// Thinking level: off, minimal, low, medium, high, xhigh, max
    #[arg(long, value_name = "LEVEL", global = true)]
    pub thinking: Option<String>,

    /// Permission mode: plan, manual, accept-edits, auto, bypass
    #[arg(long, value_name = "MODE", global = true)]
    pub mode: Option<String>,

    /// Primary agent the lead is for this run: build, plan or one of your own (`/agents` lists them in the UI)
    #[arg(long, value_name = "NAME", global = true)]
    pub agent: Option<String>,

    /// Output of print mode
    #[arg(long, value_enum, default_value = "text", global = true)]
    pub output: OutputFormat,

    /// Continue the most recent session of this project
    #[arg(short = 'c', long = "continue", conflicts_with_all = ["session", "fork"])]
    pub resume_latest: bool,

    /// Open a session: a path to its .jsonl file, or its id (a unique prefix is enough)
    #[arg(
        short = 'r',
        long = "session",
        alias = "resume",
        value_name = "PATH|ID",
        conflicts_with = "fork"
    )]
    pub session: Option<String>,

    /// With -c or --session: go on with the session's last run (stopped, failed or cut short),
    /// instead of sending a prompt
    #[arg(long = "continue-run")]
    pub continue_run: bool,

    /// Continue a copy of a session, given like --session, leaving the original as it is
    #[arg(long, value_name = "PATH|ID")]
    pub fork: Option<String>,

    /// Name the session
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,

    /// Keep this run's sessions in DIR instead of the project's own directory
    #[arg(long = "session-dir", value_name = "DIR", global = true)]
    pub session_dir: Option<PathBuf>,

    /// Keep nothing of this run: no session file, no checkpoints
    #[arg(long = "no-session")]
    pub no_session: bool,

    /// Start a new session, also when `[session] resume = "last"` would continue the latest
    #[arg(long, conflicts_with_all = ["resume_latest", "session", "fork"])]
    pub new: bool,

    /// Let agents work in this directory too; repeat for more
    #[arg(long = "add-dir", value_name = "DIR", global = true)]
    pub add_dir: Vec<PathBuf>,

    /// Change one setting for this run, as in config.toml: --set limits.max_turns=20
    #[arg(long = "set", value_name = "TABLE.KEY=VALUE", global = true)]
    pub set: Vec<String>,

    /// Offer only these tools (comma-separated; globs such as mcp__github__* work)
    #[arg(
        long,
        value_name = "NAMES",
        value_delimiter = ',',
        conflicts_with = "no_tools"
    )]
    pub tools: Option<Vec<String>>,

    /// Offer no tools at all
    #[arg(long = "no-tools")]
    pub no_tools: bool,

    /// Never offer these tools (comma-separated; globs work)
    #[arg(long = "disallowed-tools", value_name = "NAMES", value_delimiter = ',')]
    pub disallowed_tools: Vec<String>,

    /// Replace the lead's built-in instructions with this text, or with a file's as @FILE
    #[arg(long = "system-prompt", value_name = "TEXT|@FILE")]
    pub system_prompt: Option<String>,

    /// Add this text, or a file's as @FILE, to the lead's instructions
    #[arg(long = "append-system-prompt", value_name = "TEXT|@FILE")]
    pub append_system_prompt: Option<String>,

    /// Load this Luau script, or this directory laid out like a package, for this run; repeat
    /// for more
    #[arg(short = 'e', long = "extension", value_name = "PATH", conflicts_with = "ssh")]
    pub extension: Vec<PathBuf>,

    /// Add this skill, or this directory of skills, for this run; repeat for more
    #[arg(long = "skill", value_name = "PATH", conflicts_with = "ssh")]
    pub skill: Vec<PathBuf>,

    /// Connect to the MCP servers this file defines, for this run; repeat for more
    #[arg(long = "mcp-config", value_name = "FILE", conflicts_with = "ssh")]
    pub mcp_config: Vec<PathBuf>,

    /// Show this run in a theme: the name of a built-in or installed one, or a theme file
    #[arg(long, value_name = "NAME|FILE", global = true)]
    pub theme: Option<String>,

    /// Take this run's models from this provider only
    #[arg(long, value_name = "ID")]
    pub provider: Option<String>,

    /// Load no Luau extensions but those named with --extension
    #[arg(long = "no-extensions")]
    pub no_extensions: bool,

    /// Load no skills but those named with --skill
    #[arg(long = "no-skills")]
    pub no_skills: bool,

    /// Run no hooks
    #[arg(long = "no-hooks")]
    pub no_hooks: bool,

    /// Read no AGENTS.md or CLAUDE.md files and no rule files
    #[arg(long = "no-context-files")]
    pub no_context_files: bool,

    /// Connect to no MCP servers but those named with --mcp-config
    #[arg(long = "no-mcp")]
    pub no_mcp: bool,

    /// Use no memory
    #[arg(long = "no-memory")]
    pub no_memory: bool,

    /// All of the --no-* switches above
    #[arg(long)]
    pub bare: bool,

    /// Requests the lead may make per prompt
    #[arg(long = "max-turns", value_name = "N", global = true)]
    pub max_turns: Option<u32>,

    /// Stop every agent once the run has spent this much
    #[arg(long = "max-cost", value_name = "USD")]
    pub max_cost: Option<f64>,

    /// Service tier of the requests: priority (faster, costs more), standard, economy
    #[arg(long, value_name = "TIER", global = true)]
    pub tier: Option<String>,

    /// Coordinator mode: the lead plans and delegates, and gets no tool that edits or runs commands
    #[arg(long, global = true)]
    pub coordinator: bool,

    /// The connected machine this session's files and commands are on (set by `azazel serve`)
    #[arg(long, global = true, hide = true, value_name = "ID")]
    pub machine: Option<String>,

    /// With --machine: the folder on that machine the session works in
    #[arg(long, global = true, hide = true, value_name = "DIR")]
    pub machine_cwd: Option<String>,

    /// Refuse `git push` for the lead as well as for sub-agents (set for runs a trigger starts)
    #[arg(long, global = true, hide = true)]
    pub never_push: bool,

    /// Nobody watches this run: the loop guard ends it when it refuses a call (set for runs a
    /// schedule or trigger starts; print mode, `azazel goal` and `mcp serve` set it themselves)
    #[arg(long, global = true, hide = true)]
    pub unattended: bool,

    /// With -p: a file for the prompt; text is added to it as an @path mention is, an image is
    /// attached. Repeat for more, up to 100
    #[arg(short = 'f', long = "file", value_name = "PATH", requires = "print")]
    pub files: Vec<PathBuf>,

    /// With -p: run in a new git worktree on a new branch from HEAD, named NAME or after the
    /// time; its path is printed at the end. The name goes after `=`: --worktree=NAME
    #[arg(
        long,
        value_name = "NAME",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        requires = "print",
        conflicts_with_all = ["resume_latest", "session", "fork"]
    )]
    pub worktree: Option<String>,

    /// With -p: keep the session out of /resume, /open and `azazel sessions list`
    #[arg(long, requires = "print")]
    pub archived: bool,

    /// With -p: the run must end in JSON that matches this schema (a file, or the schema itself);
    /// only that JSON is printed
    #[arg(long = "json-schema", value_name = "FILE|JSON", requires = "print")]
    pub json_schema: Option<String>,

    /// Use the models of a profile (built-in, or [profiles.<name>]) for this run
    #[arg(long, visible_alias = "preset", value_name = "NAME", global = true)]
    pub profile: Option<String>,

    /// Work in this directory instead of the current one
    #[arg(long, value_name = "DIR", global = true)]
    pub cwd: Option<PathBuf>,

    /// Trust this project's configuration for this run
    #[arg(long, global = true)]
    pub trust: bool,

    /// Keep azazel's own files in this directory instead of ~/.azazel, as AZAZEL_HOME does. A
    /// process azazel starts for itself (a scheduled run, a background session) is told so.
    #[arg(long, value_name = "DIR", global = true, hide = true)]
    pub home: Option<PathBuf>,

    /// Work on another machine: azazel runs there, reached over SSH, and is shown here
    #[arg(long, value_name = "HOST", global = true)]
    pub ssh: Option<String>,

    /// With --ssh: the directory to work in on the other machine
    #[arg(long = "remote-dir", value_name = "DIR", requires = "ssh", global = true)]
    pub remote_dir: Option<String>,

    /// With --ssh: how azazel is started on the other machine
    #[arg(
        long = "remote-azazel",
        value_name = "COMMAND",
        requires = "ssh",
        default_value = "azazel",
        global = true
    )]
    pub remote_azazel: String,

    /// With --ssh: run the prompt in a background session there, which outlives the connection
    #[arg(long, requires = "ssh", conflicts_with = "attach")]
    pub detach: bool,

    /// With --ssh: open a background session of the other machine
    #[arg(long, value_name = "ID", requires = "ssh")]
    pub attach: Option<String>,

    /// Show a background session as lines you answer, not in the full UI
    #[arg(long, global = true)]
    pub plain: bool,

    /// API key for the provider of the first --model, for this run only
    #[arg(long = "api-key", value_name = "KEY")]
    pub api_key: Option<String>,

    /// Write debug-level logs
    #[arg(long)]
    pub debug: bool,
}

/// What each subcommand does with the options every command line accepts (the global ones):
/// the names of those it uses, or `None` when it uses them all, as a command that runs a session.
/// Its `--help` lists only these; the others are still accepted.
fn global_options_of(subcommand: &str) -> Option<&'static [&'static str]> {
    const LIGHT: &[&str] = &["cwd", "set", "trust", "profile"];
    const WITH_SESSIONS: &[&str] = &["cwd", "set", "trust", "profile", "session-dir"];
    const WITH_HOST: &[&str] = &[
        "cwd",
        "set",
        "trust",
        "profile",
        "ssh",
        "remote-dir",
        "remote-azazel",
    ];
    const WITH_THINKING: &[&str] = &["cwd", "set", "trust", "profile", "thinking"];
    // A subcommand that is in none of the lists keeps every option in its help: a new one is
    // never left without options it accepts (the test below makes a list a decision).
    if LIGHT_COMMANDS.contains(&subcommand) {
        Some(LIGHT)
    } else if HOST_COMMANDS.contains(&subcommand) {
        Some(WITH_HOST)
    } else if SESSION_COMMANDS.contains(&subcommand) {
        Some(WITH_SESSIONS)
    } else if subcommand == "roles" {
        Some(WITH_THINKING)
    } else {
        None
    }
}

/// Subcommands that run a session, or take what they need from the whole command line: their
/// help lists every option.
#[cfg(test)]
const SESSION_RUNNERS: &[&str] = &[
    "goal", "rpc", "acp", "host", "bg", "attach", "remote", "serve", "schedule", "mcp", "open", "convert",
];
const HOST_COMMANDS: &[&str] = &["ps", "logs", "kill"];
const SESSION_COMMANDS: &[&str] = &["sessions", "context", "export"];
/// Subcommands that use the working directory, `--set`, `--trust` and `--profile` and nothing else.
const LIGHT_COMMANDS: &[&str] = &[
    "help",
    "screen",
    "init",
    "doctor",
    "bug",
    "login",
    "logout",
    "auth",
    "config",
    "secrets",
    "models",
    "completions",
    "changelog",
    "usage",
    "stats",
    "update",
    "ext",
    "migrate",
    "pkg",
    "skills",
    "scripts",
    "lsp",
    "browser",
    "rules",
    "memory",
    "index",
    "rag",
    "connect",
];

/// The number of single-character edits (insertions, deletions, substitutions and swaps of two
/// neighbours) that turn `a` into `b`.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

/// The visible subcommand `word` is a near miss of: one edit away for a short word, two for a
/// longer one. A word that is a subcommand itself is not a near miss.
fn closest_subcommand(command: &clap::Command, word: &str) -> Option<String> {
    let allowed = if word.chars().count() >= 6 { 2 } else { 1 };
    if word.chars().count() < 4 {
        return None;
    }
    command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .flat_map(|sub| std::iter::once(sub.get_name()).chain(sub.get_all_aliases()))
        .map(|name| (edit_distance(word, name), name))
        .filter(|(distance, name)| (1..=allowed).contains(distance) && *name != word)
        .min()
        .map(|(_, name)| name.to_string())
}

/// `command` with the global options a subcommand does not use hidden from that subcommand's
/// help, so that `azazel roles --help` does not offer `--model`. The option stays accepted: the
/// subcommand gets a hidden copy of it, which clap passes on to its own subcommands too.
fn tidy_help(command: clap::Command) -> clap::Command {
    let globals: Vec<clap::Arg> = command
        .get_arguments()
        .filter(|arg| arg.is_global_set() && !arg.is_hide_set())
        .cloned()
        .collect();
    let names: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_string())
        .collect();
    names.into_iter().fold(command, |command, name| {
        let Some(used) = global_options_of(&name) else {
            return command;
        };
        command.mut_subcommand(&name, |sub| {
            globals
                .iter()
                .filter(|arg| arg.get_long().is_some_and(|long| !used.contains(&long)))
                .fold(sub, |sub, arg| sub.arg(arg.clone().hide(true)))
        })
    })
}

impl Cli {
    /// Reads the process arguments; ends the process with the usage status (2) on a mistake, and
    /// on `--help` or `--version`, as clap does.
    pub fn parse_args() -> Cli {
        use clap::FromArgMatches;
        let mut command = tidy_help(<Cli as clap::CommandFactory>::command());
        let matches = command.get_matches_mut();
        let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
        let escaped = std::env::args_os().any(|arg| arg == "--");
        if !escaped && let Some(word) = cli.mistyped_subcommand(&command) {
            let close = closest_subcommand(&command, &word).unwrap_or_default();
            eprintln!(
                "azazel: unknown command `{word}`; did you mean `{close}`? To send `{word}` as a prompt, run `azazel -- {word}`."
            );
            std::process::exit(i32::from(crate::print::EXIT_USAGE));
        }
        cli
    }

    /// The only word of the command line when it is no subcommand but close to one, so that it
    /// is a typo and not a prompt. Several words, `-p` and `--` make a prompt.
    fn mistyped_subcommand(&self, command: &clap::Command) -> Option<String> {
        match (&self.command, self.prompt.as_slice(), self.print) {
            (None, [word], false) => closest_subcommand(command, word).map(|_| word.clone()),
            _ => None,
        }
    }

    /// The prompt as one text; empty when none was given.
    pub fn prompt_text(&self) -> String {
        self.prompt.join(" ")
    }

    /// Whether this run opens the interactive UI on a session of this process.
    pub fn interactive(&self) -> bool {
        !self.print && self.command.is_none() && self.ssh.is_none()
    }

    /// Whether this process is a background session, which keeps its session to itself.
    pub fn background(&self) -> bool {
        #[cfg(feature = "detach")]
        if matches!(self.command, Some(Sub::Host { .. })) {
            return true;
        }
        false
    }

    /// The options that shape a run whatever its session and prompt are, as arguments for
    /// another azazel that is to work the same way (`/bg`). The model, the thinking level and
    /// the permission mode are not among them: they change while a session runs, so whoever
    /// starts the other process says what they are now. An option added to [`Cli`] that
    /// belongs here has to be added here. `--unattended` is not: the process that starts a run
    /// nobody watches (a schedule, a trigger) says so itself, and `/bg` from a run that was
    /// unattended is a session a person may watch.
    #[cfg(feature = "detach")]
    pub fn carried(&self) -> Vec<std::ffi::OsString> {
        use std::ffi::OsString;
        let mut args: Vec<OsString> = Vec::new();
        let mut value = |flag: &str, value: OsString| args.extend([OsString::from(flag), value]);
        for assignment in &self.set {
            value("--set", assignment.into());
        }
        for dir in &self.add_dir {
            value("--add-dir", dir.into());
        }
        for path in &self.extension {
            value("--extension", path.into());
        }
        for path in &self.skill {
            value("--skill", path.into());
        }
        for file in &self.mcp_config {
            value("--mcp-config", file.into());
        }
        if let Some(provider) = &self.provider {
            value("--provider", provider.into());
        }
        if let Some(dir) = &self.session_dir {
            value("--session-dir", dir.into());
        }
        if let Some(dir) = &self.home {
            value("--home", dir.into());
        }
        if let Some(tools) = &self.tools {
            value("--tools", tools.join(",").into());
        }
        if !self.disallowed_tools.is_empty() {
            value("--disallowed-tools", self.disallowed_tools.join(",").into());
        }
        if let Some(text) = &self.system_prompt {
            value("--system-prompt", text.into());
        }
        if let Some(text) = &self.append_system_prompt {
            value("--append-system-prompt", text.into());
        }
        if let Some(turns) = self.max_turns {
            value("--max-turns", turns.to_string().into());
        }
        if let Some(cost) = self.max_cost {
            value("--max-cost", cost.to_string().into());
        }
        if let Some(tier) = &self.tier {
            value("--tier", tier.into());
        }
        if let Some(profile) = &self.profile {
            value("--profile", profile.into());
        }
        if let Some(key) = &self.api_key {
            value("--api-key", key.into());
        }
        if let Some(machine) = &self.machine {
            value("--machine", machine.into());
        }
        if let Some(dir) = &self.machine_cwd {
            value("--machine-cwd", dir.into());
        }
        let switches = [
            (self.no_tools, "--no-tools"),
            (self.no_extensions, "--no-extensions"),
            (self.no_skills, "--no-skills"),
            (self.no_hooks, "--no-hooks"),
            (self.no_context_files, "--no-context-files"),
            (self.no_mcp, "--no-mcp"),
            (self.no_memory, "--no-memory"),
            (self.bare, "--bare"),
            (self.coordinator, "--coordinator"),
            (self.trust, "--trust"),
            (self.never_push, "--never-push"),
            (self.debug, "--debug"),
        ];
        args.extend(
            switches
                .into_iter()
                .filter(|(on, _)| *on)
                .map(|(_, flag)| OsString::from(flag)),
        );
        args
    }

    /// Whether a discovery switch (`--no-<what>` or `--bare`) is on.
    pub fn skips(&self, what: Discovery) -> bool {
        self.bare
            || match what {
                Discovery::Extensions => self.no_extensions,
                Discovery::Skills => self.no_skills,
                Discovery::Hooks => self.no_hooks,
                Discovery::ContextFiles => self.no_context_files,
                Discovery::Mcp => self.no_mcp,
                Discovery::Memory => self.no_memory,
            }
    }
}

/// What the `--no-*` switches turn off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    Extensions,
    Skills,
    Hooks,
    ContextFiles,
    Mcp,
    Memory,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_subcommand_is_listed_for_what_its_help_shows_of_the_global_options() {
        let command = <Cli as clap::CommandFactory>::command();
        let listed = |name: &str| {
            SESSION_RUNNERS.contains(&name)
                || LIGHT_COMMANDS.contains(&name)
                || HOST_COMMANDS.contains(&name)
                || SESSION_COMMANDS.contains(&name)
                || name == "roles"
        };
        let unlisted: Vec<&str> = command
            .get_subcommands()
            .map(clap::Command::get_name)
            .filter(|name| !listed(name))
            .collect();
        assert!(
            unlisted.is_empty(),
            "decide which global options these subcommands show in `--help`: {unlisted:?}"
        );
        // Whatever a subcommand hides stays accepted, and one in no list shows everything.
        assert_eq!(global_options_of("not-a-listed-command"), None);
        assert_eq!(global_options_of("goal"), None);
        assert!(global_options_of("doctor").is_some_and(|used| used.contains(&"cwd")));
    }
}
