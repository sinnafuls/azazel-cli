//! The settings table: every configuration key as the settings screen shows it, with the page
//! it is on, how it is edited and one sentence that says what it does.
//!
//! The table sits beside the schema in [`crate::config`] so that the two can be compared: every
//! leaf of `Config::default()` has a row in [`SETTINGS`] or a line in [`NOT_EDITABLE`] that says
//! why it has none. A row carries no default of its own: [`Setting::default_value`] reads it
//! from `Config::default()`, so it cannot drift from the schema.

use std::sync::LazyLock;

use toml::{Table, Value};

use crate::config::{
    AdvisorWhen, Autocomplete, BackgroundApproval, CacheWarming, CheckReport, CodeFirstListing, Config,
    DesktopNotify, DestructivePolicy, DiffView, DigestMode, EditorMode, GlyphSetting, ImageMode, Indicator,
    InputShape, LspInstall, MessageStyle, ModelRouting, PasteMode, PatchMode, PermissionMode,
    ProcessPriority, ProfileReset, QueueMode, ReadGuard, RemoteAccess, ScreenDriver, ScreenForeground,
    SessionResume, StatusPreset, StatusSeparator, TelemetryExporter, ToolStyle, WorktreeTarget,
    WriteSeverity,
};

/// A page of the settings screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Accounts,
    Models,
    Appearance,
    Input,
    Permissions,
    Tools,
    Sessions,
    Usage,
    Advanced,
}

impl Page {
    /// The pages in the order of their tabs.
    pub const ALL: [Page; 9] = [
        Page::Accounts,
        Page::Models,
        Page::Appearance,
        Page::Input,
        Page::Permissions,
        Page::Tools,
        Page::Sessions,
        Page::Usage,
        Page::Advanced,
    ];

    /// The name on the tab.
    pub fn title(self) -> &'static str {
        match self {
            Page::Accounts => "Accounts",
            Page::Models => "Models",
            Page::Appearance => "Appearance",
            Page::Input => "Input",
            Page::Permissions => "Permissions",
            Page::Tools => "Tools",
            Page::Sessions => "Sessions",
            Page::Usage => "Usage",
            Page::Advanced => "Advanced",
        }
    }

    /// One sentence about what the page holds.
    pub fn lead(self) -> &'static str {
        match self {
            Page::Accounts => "Subscriptions, API keys and the order accounts are tried in.",
            Page::Models => "Which model does what, and how requests to models are retried and cached.",
            Page::Appearance => "Colours, symbols, the working indicator, notifications and the status line.",
            Page::Input => "The input: its keys, the external editor, queued messages and voice.",
            Page::Permissions => "What agents may do without asking, and the guards that watch them.",
            Page::Tools => "Tools, checks after a write, language servers, MCP, web, media and verification.",
            Page::Sessions => "Sessions, checkpoints, compaction, memory and the context files agents read.",
            Page::Usage => "Subscription usage and spending limits.",
            Page::Advanced => "Team size, schedules, updates, trace export and what only the file can say.",
        }
    }
}

/// How a setting is edited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// On or off.
    Switch,
    /// One of these values.
    Choice(&'static [&'static str]),
    /// One of the themes there are: the built-in ones and the files in `~/.azazel/themes`.
    Theme,
    /// A number that is not negative: whole, or with a fraction when the default has one.
    Number,
    Text,
    /// A list of texts.
    List,
    /// A table of names to values (`rs = "rustfmt"`); a value is any TOML value.
    Table,
    /// The chain of a model role, chosen with the model picker.
    Role,
}

/// One configuration key on the settings screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Setting {
    /// Where it lives in the config file, as `table.key`.
    pub path: &'static str,
    pub page: Page,
    /// The heading it stands under on its page.
    pub group: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// The running UI takes a new value at once; the others apply to the next session.
    pub live: bool,
    /// One sentence about what it does.
    pub description: &'static str,
}

impl Setting {
    /// What the key is when no file sets it; `None` for a key that has no default (the
    /// `default` role).
    pub fn default_value(&self) -> Option<Value> {
        lookup(defaults(), self.path).cloned()
    }
}

static DEFAULTS: LazyLock<Table> = LazyLock::new(|| Table::try_from(Config::default()).unwrap_or_default());

/// `Config::default()` as a table.
pub fn defaults() -> &'static Table {
    &DEFAULTS
}

/// The value at `table.key` in a configuration table.
pub fn lookup<'a>(table: &'a Table, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value)
}

/// The paths of every leaf of a configuration table, as `table.key`: each value that is not a
/// table, and each table that is empty.
pub fn leaves(table: &Table) -> Vec<String> {
    fn walk(table: &Table, prefix: &str, out: &mut Vec<String>) {
        for (key, value) in table {
            let path = match prefix.is_empty() {
                true => key.clone(),
                false => format!("{prefix}.{key}"),
            };
            match value {
                Value::Table(inner) if !inner.is_empty() => walk(inner, &path, out),
                _ => out.push(path),
            }
        }
    }
    let mut out = Vec::new();
    walk(table, "", &mut out);
    out
}

/// The row of a configuration key.
pub fn setting(path: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.path == path)
}

/// The search backends `web.search` takes.
const WEB_SEARCH: &[&str] = &[
    "auto",
    "provider",
    "brave",
    "tavily",
    "exa",
    "searxng",
    "duckduckgo",
];

macro_rules! settings {
    ($( $page:ident / $group:literal {
        $( $path:literal : $kind:expr, $label:literal, $description:literal $(, $live:ident)? ; )*
    } )*) => {
        /// Every setting the settings screen can change, page by page and group by group, in the
        /// order they are shown.
        pub const SETTINGS: &[Setting] = &[
            $( $( Setting {
                path: $path,
                page: Page::$page,
                group: $group,
                label: $label,
                kind: $kind,
                live: settings!(@live $($live)?),
                description: $description,
            }, )* )*
        ];
    };
    (@live) => { false };
    (@live live) => { true };
}

use Kind::{Choice, List, Number, Role, Switch, Text, Theme};

settings! {
    Accounts / "Rotation" {
        "accounts.order": Kind::Table, "Account order",
            "Per provider, the labels of its accounts in the order they are tried, such as anthropic = [\"work\", \"default\"].";
    }
    Models / "Roles" {
        "roles.default": Role, "default", "The model for everything that has no model of its own.";
        "roles.lead": Role, "lead", "The agent you talk to.";
        "roles.scout": Role, "scout", "Fast read-only exploration.";
        "roles.planner": Role, "planner", "Writes implementation plans.";
        "roles.coder": Role, "coder", "Implements changes.";
        "roles.tester": Role, "tester", "Writes and runs tests.";
        "roles.reviewer": Role, "reviewer", "Reviews diffs.";
        "roles.verifier": Role, "verifier", "Checks that a goal is really met.";
        "roles.researcher": Role, "researcher", "Web research.";
        "roles.designer": Role, "designer", "User interface work.";
        "roles.artist": Role, "artist", "Images, video, 3D and audio.";
        "roles.playtester": Role, "playtester", "Plays builds and reports defects.";
        "roles.smol": Role, "smol", "Small, quick jobs: summaries, session names, memory.";
        "roles.slow": Role, "slow", "The most capable model, for hard reviews.";
        "roles.plan": Role, "plan", "Planning.";
        "roles.verify": Role, "verify", "Verification.";
        "roles.vision": Role, "vision", "Work that needs to see images.";
        "roles.judge": Role, "judge", "Quick judgements: `classify` in scripts.";
        "roles.memory": Role, "memory", "Extracting memories.";
        "roles.review": Role, "review", "The review after a turn.";
    }
    Models / "Switching and advice" {
        "tui.favourites": List, "Favourite models",
            "Models and @roles ctrl+p steps through, such as @default or anthropic/claude-x; empty steps through the roles that have models.", live;
        "advisor.when": Choice(AdvisorWhen::NAMES), "Second-model advisor",
            "stop: a second model reviews the lead's work each time it is about to finish; off leaves it to /advise.";
        "advisor.model": List, "Advisor model",
            "The chain of the second model: the first that answers is used; empty means no advisor.";
    }
    Models / "Agents" {
        "agents.default": Text, "Lead agent",
            "The primary agent the lead is when a session starts: build, plan or one of your own (tab switches).";
        "agents": Kind::Table, "Agent overrides",
            "Per agent, a model chain and a thinking level that replace its definition's, such as scout = { model = [\"@smol\"], thinking = \"low\" }.";
    }
    Models / "Profiles" {
        "profiles.on_limit": Text, "Profile on a usage limit",
            "The profile a session moves to when its provider reports a usage limit; empty never switches.";
        "profiles.on_reset": Choice(ProfileReset::NAMES), "When the limit resets",
            "ask: offer to go back to the first profile; auto: go back; off: stay on the second.";
        "profiles.disabled": List, "Disabled profiles",
            "Profiles that are switched off, such as cheap: hidden from /profile, the picker, --profile and RPC, and not allowed as the profile on a usage limit. The Profiles page of /models changes it.";
    }
    Models / "Requests" {
        "retry.max_attempts": Number, "Tries per model", "Tries per model before the router moves down the chain.";
        "retry.transient_attempts": Number, "Tries on server errors", "Tries per model for server errors, overload and network failures.";
        "retry.cooldown_secs": Number, "Cooldown after a failure", "Seconds a model that failed is skipped.";
        "retry.first_event_secs": Number, "Wait for the first sign",
            "Seconds to wait for the first sign of a response; 0 waits forever.";
        "retry.stall_secs": Number, "Longest silence", "Seconds a response that has begun may send nothing; 0 waits forever.";
        "retry.max_stalls": Number, "Stalls before falling back",
            "Stalls of one model within a request before the router moves down the chain; 0 asks the stalled model again.";
        "cache.warming": Choice(CacheWarming::NAMES), "Keep the prompt cache warm",
            "idle keeps the provider's prompt cache warm while the session waits for you.";
        "cache.warm_minutes": Number, "Warm for", "Minutes after the lead's last request the cache is kept warm.";
        "cache.report_misses": Switch, "Report cache misses",
            "Say in the transcript when a request misses the cached prefix, and why.";
        "cache.suggest_handoff_at": Number, "Suggest a handoff before the cache cools",
            "Context size in tokens above which /handoff or /compact is suggested a minute before a warm cache runs out; 0 never.";
    }
    Appearance / "Interface" {
        "tui.theme": Theme, "Theme",
            "The colours: a built-in theme, a file in ~/.azazel/themes, or auto (follows the terminal).", live;
        "tui.glyphs": Choice(GlyphSetting::NAMES), "Symbols",
            "The symbols the UI draws with: unicode, nerd (needs a Nerd Font) or ascii; auto is unicode unless the locale is not UTF-8.", live;
        "tui.indicator": Choice(Indicator::NAMES), "Working indicator", "How the working indicator moves.", live;
        "tui.indicator_text": List, "Indicator phrases",
            "Phrases the working indicator shows in turn; empty shows what the agent is doing.";
        "tui.session_accent": Switch, "Session colour in the indicator",
            "Tint the working indicator with a colour derived from the session's name.", live;
        "tui.todo_max": Number, "Todo rows above the input",
            "Rows the todo list above the input takes at most; 0 hides it.";
        "tui.tool_style": Choice(ToolStyle::NAMES), "Tool calls",
            "card frames each tool call; compact shows finished calls as a tree; the others are other layouts.", live;
        "tui.input": Choice(InputShape::NAMES), "Input shape",
            "How the input looks: rules is two lines around it; the other shapes frame it differently.", live;
        "tui.message_style": Choice(MessageStyle::NAMES), "Your messages",
            "How what you send stands in the transcript; band is a filled band.", live;
        "tui.diff_view": Choice(DiffView::NAMES), "Diff layout",
            "How /diff shows a file: split (old beside new), unified (one column), or auto (split from 140 columns on).";
        "tui.redact": Switch, "Hide secrets in what is shown",
            "Hide what looks like a secret (API keys, tokens, private keys) in what the UI shows; the model still sees it.", live;
        "tui.popups": Switch, "Menus and questions as popups",
            "Menus, pickers and questions open as a box in the middle of the window.", live;
        "tui.mouse": Switch, "Mouse in popups",
            "Click, hover and scroll in popups; the terminal's own selection works again once a popup closes.", live;
        "tui.images": Choice(ImageMode::NAMES), "Inline images",
            "auto shows images where the terminal can; off never does; kitty, iterm and sixel force a protocol.";
        "tui.show_thinking": Switch, "Show the model's thinking", "Show the model's thinking as it is written.", live;
        "tui.expand_tools": Switch, "Show tool output in full", "Show the whole output of tool calls instead of a summary.", live;
    }
    Appearance / "Notifications" {
        "notify.bell": Switch, "Ring the terminal bell",
            "Ring the bell when an agent needs you or a long run ends while the terminal is not focused.";
        "notify.desktop": Choice(DesktopNotify::NAMES), "Desktop notifications",
            "A desktop notification at the same moments: through the terminal, through the system, or off.";
        "notify.title": Switch, "Session in the terminal title", "Show the session and its state in the terminal's title.";
        "notify.progress": Switch, "Progress in the terminal tab", "Show working, waiting and failed in the terminal's tab.";
        "notify.min_secs": Number, "Shortest run that notifies",
            "A finished run notifies only when it took at least this many seconds.";
        "notify.keep_awake": Switch, "Keep the computer awake", "Keep the machine from sleeping while agents work.";
    }
    Appearance / "Status line" {
        "statusline.preset": Choice(StatusPreset::NAMES), "Preset",
            "The set of segments shown when the left and right lists are empty; /statusline sets the line up with it in view.", live;
        "statusline.left": List, "Left segments",
            "Segment names on the left, in order (mode, branch, path, context, ...); empty takes the preset's, none leaves the side empty.", live;
        "statusline.right": List, "Right segments",
            "Segment names on the right, in order (model, thinking, time, ...); empty takes the preset's, none leaves the side empty.", live;
        "statusline.separator": Choice(StatusSeparator::NAMES), "Separator",
            "What stands between two segments; powerline makes each segment a block of colour.", live;
        "statusline.segments": Kind::Table, "Segment options",
            "Options of each segment by its name, such as path = { style = \"basename\" } or time = { seconds = true }.", live;
        "statusline.command": Text, "Command",
            "A program given the session as JSON whose first line of output replaces the left side of the status line; empty runs nothing.", live;
    }
    Input / "Editor" {
        "editor.mode": Choice(EditorMode::NAMES), "Keys in the input", "emacs or vim keys in the input.", live;
        "editor.command": Text, "External editor",
            "The program that opens a draft; empty uses $VISUAL, then $EDITOR, then notepad or vi.", live;
        "editor.fold_paste_lines": Number, "Fold long pastes",
            "Pastes longer than this many lines fold into one token; 0 never folds.", live;
        "editor.paste": Choice(PasteMode::NAMES), "Send long pastes",
            "attachment wraps a folded paste in <attachment> tags, file saves it as local://paste-N.md for the agent to read, inline sends it as typed.", live;
        "tui.complete_ignored": Switch, "Ignored files in @",
            "Offer files that .gitignore leaves out when you type @ (target/, node_modules/ and .git/ are still skipped).", live;
        "tui.queue_mode": Choice(QueueMode::NAMES), "Queued messages",
            "How messages queued while the agent works are delivered: one per turn, or all at once.", live;
        "tui.autocomplete": Choice(Autocomplete::NAMES), "Word completion",
            "words shows the rest of the word you are typing as ghost text, from what you wrote before; tab or right accepts it. off shows none.", live;
        "tui.predict_next": Switch, "Predict the next message",
            "After a finished turn, ask the model what you will say next and show it as ghost text in the empty input; tab or right accepts it. Each finished turn costs one more request.", live;
    }
    Input / "Voice" {
        "voice.stt": Text, "Transcription model", "The model that transcribes, as provider/model.";
        "voice.tts": Text, "Speech model", "The model that speaks, as provider/model.";
        "voice.voice": Text, "Voice", "The name of the voice for speech.";
        "voice.language": Text, "Language", "The language of what is dictated, as a code such as en; empty lets the service detect it.";
        "voice.auto_send": Switch, "Send at once", "Send what was dictated as a prompt at once.";
        "voice.max_secs": Number, "Longest recording", "The longest recording, in seconds.";
        "voice.record_command": Text, "Record command", "A program that records instead of the built-in way.";
        "voice.stt_command": Text, "Transcribe command", "A program that transcribes instead of the model.";
        "voice.play_command": Text, "Play command", "A program that plays speech instead of the built-in way.";
    }
    Permissions / "Permissions" {
        "permissions.mode": Choice(PermissionMode::NAMES), "Mode a session starts in",
            "How much is asked before a tool call runs: plan, manual, accept-edits, auto or bypass.";
        "permissions.destructive": Choice(DestructivePolicy::NAMES), "Commands that destroy work",
            "What a command that destroys work (git reset --hard, rm -r ~) needs in every mode but bypass.";
        "permissions.allow": List, "Allow rules", "Rules for calls that run without asking, such as shell(cargo build:*).";
        "permissions.ask": List, "Ask rules", "Rules for calls that are always asked about.";
        "permissions.deny": List, "Deny rules", "Rules for calls that never run.";
        "permissions.additional_dirs": List, "Additional directories",
            "Directories outside the project that agents may work in.";
        "permissions.secret_paths": List, "Secret files",
            "Patterns added to the built-in list of secret files: reading or writing one is asked about.";
    }
    Permissions / "Guards" {
        "guards.done_check": Switch, "Check before done",
            "Send the lead back once when it stops on changed code and ran no build or test since.";
        "guards.todo_reminder": Switch, "Todo reminder",
            "Send an agent back once per prompt when it stops with items on its todo list that are not done.";
        "guards.stuck_after": Number, "Stuck after",
            "Add a note to a tool call that failed this many times in a row in a prompt, and refuse the same call after it; 0 is off.";
        "guards.tool_fail_after": Number, "Tool failing after",
            "Add a note when one tool failed this many times in a row in a prompt, whatever its input; 0 is off.";
        "guards.cycle_after": Number, "Cycle after",
            "Warn when the last calls went round the same two to four calls this many times, and refuse at twice as many; 0 is off.";
        "guards.max_web_per_turn": Number, "Web calls per prompt", "Most web_search, web_fetch and web_grep calls in one prompt; 0 is no limit.";
        "guards.max_spawns_per_turn": Number, "Sub-agents per prompt", "Most sub-agents (task) started in one prompt; 0 is no limit.";
        "guards.stop_unattended": Switch, "Stop unattended runs",
            "End a print-mode, goal, MCP-served, schedule or trigger run as failed when the loop guard refuses a repeated failure or a cycle.";
        "guards.runaway": Switch, "Stop runaway replies",
            "Stop a reply that repeats one block of text three times in a row, and ask again.";
    }
    Tools / "Skills" {
        "skills.agent_write": Switch, "Agents write skills",
            "Offer agents skill_write, which creates, patches and archives the skills they made. Skills you wrote, pinned ones and built-in ones are never changed.";
        "skills.stale_days": Number, "Stale after (days)",
            "azazel skills list --stale shows skills nobody has used for this many days; 0 shows none.";
        "skills.archive_days": Number, "Archive after (days)",
            "Skills an agent or a review made that nobody has used for this many days move to .archive, at start and with azazel skills curate; 0 archives none.";
    }
    Tools / "Tools" {
        "tools.disabled": List, "Disabled tools", "Tool names withheld from every agent.";
        "tools.defer": List, "Deferred tools", "Tools kept out of the prompt until the model searches for them, on Claude 4.5 and later through Anthropic's API; a trailing * covers every name it starts.";
        "tools.code_first": Switch, "Code-first tools",
            "Give the model full schemas only for read, edit, write, shell, eval, ask_user, todo and task; it calls every other tool from a Luau eval script (needs tools.eval.luau).";
        "tools.code_first_listing": Choice(CodeFirstListing::NAMES), "Code-first listing",
            "How eval's description lists the tools code-first mode hides: names only (the model asks tools.search or tools.describe for arguments), or one-line signatures.";
        "tools.max_result_bytes": Number, "Largest tool result", "Tool output beyond this many bytes is cut and saved as an artifact.";
        "tools.shell_timeout_secs": Number, "Shell time limit", "The default time limit of a shell call, in seconds.";
        "tools.cache_reads": Switch, "Cache repeated reads", "Answer a repeated read, grep or glob with a short note while the earlier result is still in the context.";
        "tools.retries": Number, "Tool retries", "How often a read-only web, LSP or MCP call is run again after a transient failure.";
        "tools.call_timeout_secs": Number, "Tool call time limit", "Seconds a web, LSP or MCP call may take; 0 is no limit.";
        "tools.shell": Text, "Shell", "The shell program; empty finds one (bash, sh; on Windows Git's bash, pwsh, powershell).";
        "tools.priority": Choice(ProcessPriority::NAMES), "Process priority",
            "Operating-system priority of what agents run (shell, jobs, terminals, eval, checks, hooks): low, idle or normal.";
        "tools.build_jobs": Text, "Parallel build jobs",
            "Build jobs cargo, make and cmake may run at once for agents: half (of the cores), a number, or all.";
        "tools.patch": Choice(PatchMode::NAMES), "Patch tool",
            "Who gets the patch tool: auto gives it instead of edit to OpenAI GPT and Codex models, on to every model.";
        "tools.redact_output": Switch, "Redact secrets for the model",
            "Replace secrets in tool results with [redacted:<kind>] before the model and the session file get them.";
        "tools.slim_results": Switch, "Slim JSON results",
            "Drop avatars, HTML copies, colours, empty fields and API URLs from large JSON results of MCP tools and web fetches.";
        "tools.digest": Choice(DigestMode::NAMES), "Digest large results",
            "smol: a large MCP, web or PDF result is replaced by notes from the smol role, with the full text saved to a file.";
        "tools.digest_min_chars": Number, "Digest above (characters)",
            "Characters of an MCP or web result above which it is digested.";
        "tools.digest_min_pages": Number, "Digest above (PDF pages)",
            "Pages of a PDF read above which it is digested.";
    }
    Tools / "After a write" {
        "tools.format_on_write": Switch, "Format on write",
            "Run the file's formatter after a tool changes it: the configured one, else one the project uses.";
        "tools.format": Kind::Table, "Formatters",
            "File extension (without the dot) to formatter command, such as rs = rustfmt --edition 2024; empty turns it off.";
        "tools.check_on_write": Switch, "Check on write", "Run the file's checkers (linters) after write and edit, when they are installed.";
        "tools.check": Kind::Table, "Checkers",
            "File extension to checker command, replacing the built-in one; {file} is the file's path.";
        "tools.check_report": Choice(CheckReport::NAMES), "Findings report",
            "What the lead is told about findings when it stops: those on lines it changed (delta), all, or nothing.";
        "tools.read_guard": Choice(ReadGuard::NAMES), "Read before edit",
            "What a read must cover before an edit: the lines the edit changes (range), any read of the file, or nothing.";
        "tools.scan.secrets": Switch, "Scan for committed secrets",
            "Look for secrets committed to the project with gitleaks, once per session.";
        "tools.eval.python": Switch, "Python in eval",
            "Let agents run Python programs with the eval tool. Off for both languages, eval is not offered.";
        "tools.eval.javascript": Switch, "JavaScript in eval",
            "Let agents run JavaScript programs (node, bun or deno) with the eval tool.";
        "tools.eval.luau": Switch, "Luau in eval",
            "Let agents run Luau scripts that call their other tools with the eval tool (builds with the lua feature).";
        "tools.eval.background_max_secs": Number, "Time limit of a background script",
            "Longest a background Luau script may run, in seconds of wall-clock time; 0 is no limit.";
        "tools.eval.background_approval": Choice(BackgroundApproval::NAMES), "Approvals in background scripts",
            "pause: the script waits for your answer and runs again once you give it; deny: the call is refused.";
        "tools.eval.background_pause_secs": Number, "Longest a paused script waits",
            "Seconds a paused background script waits for your answer before it fails; 0 waits until the session ends.";
    }
    Tools / "Language servers" {
        "lsp.servers": Kind::Table, "Servers",
            "Language servers by name, such as rust = { command = \"rust-analyzer\", extensions = [\"rs\"] }.";
        "lsp.idle_secs": Number, "Stop when idle",
            "Stop a server after this many seconds in which none of its files was touched; 0 keeps it running.";
        "lsp.write_severity": Choice(WriteSeverity::NAMES), "Reported after a write", "The lowest severity reported after a write.";
        "lsp.install": Choice(LspInstall::NAMES), "Install servers",
            "When a file has a known language server that is not installed: ask before installing it into ~/.azazel/lsp, install it without asking, or never.";
    }
    Tools / "Debugger" {
        "debug.adapters": Kind::Table, "Adapters",
            "Debug adapter by language, such as python = { command = \"python\", args = [\"-m\", \"debugpy.adapter\"] }; the one on PATH is used otherwise.";
        "debug.timeout_secs": Number, "Wait for a stop",
            "Seconds a debug call waits for the program to stop or end.";
    }
    Tools / "MCP" {
        "mcp.startup_wait_ms": Number, "Startup wait", "Milliseconds the first request waits for MCP servers.";
        "mcp.defer_threshold": Number, "Defer above", "Above this many MCP tools, they are found through tool_search instead.";
        "mcp.idle_timeout_secs": Number, "Idle timeout",
            "A server started on demand stops after this many seconds without a call; 0 never stops it.";
    }
    Tools / "Web and browser" {
        "web.search": Choice(WEB_SEARCH), "Search backend", "Where web_search looks: auto picks the first that is set up.";
        "web.searxng_url": Text, "SearXNG address", "The address of a SearXNG instance.";
        "web.provider_search": Switch, "Provider's own search",
            "Under auto, search through the lead model's provider first when it has a search tool.";
        "browser.path": Text, "Browser program", "The browser binary; empty looks for Chrome, Chromium, Edge or Brave.";
        "browser.headless": Switch, "Headless browser", "Run the browser without a window.";
        "browser.screenshot_scale": Number, "Screenshot scale",
            "Scale screenshots by this (0.1 to 1) before the model gets them, never below 512 pixels on the long side; 0.5 saves about three quarters.";
        "browser.snapshot_diff": Switch, "Snapshot changes only",
            "A new snapshot of the page the agent's last snapshot showed sends only the lines that changed.";
        "browser.live_fps": Number, "Live view rate", "Pictures per second of the live view of the agent's browser in the web page (1 to 15).";
        "browser.live_quality": Number, "Live view quality", "JPEG quality of the live view (20 to 90); lower sends less data.";
        "browser.live_max_width": Number, "Live view width", "Width in pixels the live view is scaled down to (320 to 1920).";
    }
    Tools / "Screen" {
        "screen.driver": Choice(ScreenDriver::NAMES), "Act on elements (Cua Driver)",
            "Read windows by their elements with Cua Driver, a program by Cua AI that is downloaded when first needed.";
        "screen.foreground": Choice(ScreenForeground::NAMES), "Use of the real mouse",
            "Input with your real mouse and keyboard: ask while Cua Driver is there, allow it, or never.";
        "screen.allow_apps": List, "Apps screen input may go to",
            "Program files or app names (notepad.exe, Notepad) the screen tool may send mouse and keyboard input to; empty permits any application.";
        "screen.overlay": Switch, "Screen overlay",
            "While an agent uses the mouse or keyboard, show a glow round the screen, the agent's cursor and how to stop it (Windows).";
    }
    Tools / "Media" {
        "media.output_dir": Text, "Output directory", "Where generated files go, relative to the project.";
        "media.models.image": Text, "Image model", "The model for images, as backend:model id.";
        "media.models.video": Text, "Video model", "The model for video, as backend:model id.";
        "media.models.model3d": Text, "3D model", "The model for 3D, as backend:model id.";
        "media.models.audio": Text, "Audio model", "The model for audio, as backend:model id.";
    }
    Tools / "Verification" {
        "verify.commands": List, "Check commands", "The commands that verify a goal; empty detects them.";
        "verify.agent": Switch, "Verifier agent", "Run the verifier agent after the commands pass.";
        "verify.timeout_secs": Number, "Time limit per command", "The time limit of each check command, in seconds.";
        "verify.on_stop": Switch, "Verify ordinary prompts", "Also run the commands when an ordinary prompt changed something.";
        "goal.max_iterations": Number, "Goal attempts", "Failed verifications after which a goal fails.";
        "goal.max_nudges": Number, "Goal reminders", "Idle reminders before a goal is paused.";
        "swarm.max_parallel": Number, "Swarm workers at once", "Workers of a swarm that run at the same time, never more than team.max_parallel; the other parts wait.";
        "swarm.max_part_minutes": Number, "Time per swarm part (min)", "Minutes the workers of one part may run; waiting does not count.";
        "swarm.max_cost_usd": Number, "Swarm cost cap", "Spend in USD of a swarm's workers and verifier, not of the lead's own turns, at which it pauses; 0 is no cap.";
        "swarm.retries": Number, "Swarm part retries", "Times a part that did not get through is tried again.";
    }
    Sessions / "Sessions" {
        "session.auto_name": Switch, "Name sessions automatically", "Have a small model name a session after its first reply.";
        "session.resume": Choice(SessionResume::NAMES), "Open at start",
            "new starts a new session; last opens this project's most recent one, as -c does.";
        "session.restore_model": Switch, "Restore the model on resume",
            "A resumed session starts on the model and thinking level it last used.";
        "session.retention_days": Number, "Retention",
            "Sessions not used for this many days are deleted at start; 0 keeps everything.";
        "session.resume_runs": Switch, "Continue interrupted runs",
            "A run cut off by a crash or a closed terminal continues when the session is opened again.";
        "session.branch_summary": Switch, "Summarise a branch you leave",
            "Going back with /tree has a small model tell the agent what happened on the branch you left.";
        "session.handoff_at": Number, "Offer a handoff at",
            "Context size in tokens at which /handoff is offered once per session; 0 never.";
    }
    Sessions / "Checkpoints" {
        "checkpoints.enabled": Switch, "Checkpoints", "Snapshot the project before each prompt, so /rewind can bring it back.";
        "checkpoints.max_files": Number, "Largest project", "Checkpoints turn off for projects with more files than this.";
        "checkpoints.timeout_ms": Number, "Snapshot time limit",
            "Longest one snapshot may take, in milliseconds (1000 to 300000); past it checkpoints turn off for the session.";
        "checkpoints.exclude": List, "Left out", "Patterns, as in .gitignore, that checkpoints leave out.";
    }
    Sessions / "Compaction" {
        "compaction.enabled": Switch, "Compaction", "Summarise the conversation when the context window fills up.";
        "compaction.reserve_tokens": Number, "Reserve", "Summarise when the context is within this many tokens of the window.";
        "compaction.auto_percent": Number, "Summarise at %",
            "Summarise once the context fills this percentage of the window (70 summarises at 70%); 0 leaves it to the reserve. Whichever comes first applies.";
        "compaction.keep_recent_tokens": Number, "Kept verbatim", "Roughly how many tokens of recent context are kept as they are.";
        "compaction.keep_user_messages": Number, "User messages kept",
            "The last this many of your messages in a summarised part are kept word for word after the summary; 0 keeps none.";
        "compaction.keep_tool_results": Number, "Tool results kept", "The newest tool results that are never elided.";
        "compaction.micro_threshold": Number, "Elide old results at",
            "The fraction of the window (0 to 1) at which old tool results are elided.";
        "compaction.micro_min_savings": Number, "Elide in batches of",
            "Old tool results are elided only once they add up to this fraction of the window: each elision makes the provider cache the whole conversation again.";
        "compaction.login_max_tokens": Number, "Summarise logins at",
            "On a subscription login the context is summarised as if the window held this many tokens (0: the model's window): every request counts against the usage window by its size.";
    }
    Sessions / "Memory" {
        "memory.enabled": Switch, "Memory", "Project memory and its tools.";
        "memory.auto_extract": Switch, "Save memories from conversations", "Extract memories at session end and after compaction.";
        "review.enabled": Switch, "Review after each turn",
            "After a turn with enough tool calls, ask the review role what is worth keeping.";
        "review.memory": Switch, "Review saves memories", "Save what the review finds as memories.";
        "review.skills": Switch, "Review writes skills", "Let the review create and patch skills.";
        "review.min_tool_calls": Number, "Review after this many calls", "Tool calls a turn needs before it is reviewed.";
        "memory.auto_index": Switch, "Index the project", "Refresh the code index in the background.";
    }
    Sessions / "Context and rules" {
        "context.nested": Switch, "Nested context files",
            "Read the AGENTS.md of every directory an agent works in, not only the root one.";
        "context.include_depth": Number, "Include depth", "How deep @path includes inside context files are followed; 0 follows none.";
        "context.repo_map_tokens": Number, "Repository map size", "Tokens of the repository map put in the lead's system prompt; 0 leaves it out.";
        "rules.compat": Switch, "Rules of other tools", "Also read the rule files of Cursor, Windsurf, Copilot, Gemini and Cline.";
        "compat.claude": Switch, "Claude Code files", "Also read CLAUDE.md and the skills, agents and commands under .claude/.";
    }
    Usage / "Subscription usage" {
        "usage.auto_reset": Switch, "Spend resets unattended",
            "Spend a banked usage reset without asking when nobody is there to ask.";
        "usage.poll_secs": Number, "Fetch usage every",
            "Seconds between two fetches of the usage of subscription accounts while a session is open; 0 never.";
        "usage.redact_email": Switch, "Shorten e-mail addresses", "Show e-mail addresses as j***@example.com.";
        "usage.ledger": Switch, "Keep a usage log", "Write every model request's tokens and cost to ~/.azazel/usage/, the history `azazel stats` shows.";
    }
    Usage / "Spending limits" {
        "limits.max_cost_usd": Number, "Cost cap", "Spend in USD at which a run stops; 0 is no cap.";
        "limits.warn_cost_usd": Number, "Cost warning", "Spend in USD at which a warning is shown once; 0 is no warning.";
        "limits.max_turns": Number, "Turn cap", "Requests per prompt for the lead; 0 is no limit.";
        "limits.stop_hook_retries": Number, "Stop hook retries", "Times a stop hook may send an agent back for another turn in a row; 0 is no cap.";
    }
    Advanced / "Team" {
        "team.coordinator": Switch, "Coordinator mode",
            "The lead only plans and delegates: it is offered no tool that edits or runs commands.";
        "team.max_parallel": Number, "Agents at once", "Sub-agents working at the same time.";
        "team.max_depth": Number, "Spawn depth", "How deep agents may spawn agents.";
        "team.wait_secs": Number, "Task wait (s)", "Seconds a task call waits for its agents before they report as messages; 0 waits for all.";
        "team.worktree_target": Choice(WorktreeTarget::NAMES), "Worktree build cache",
            "Where an agent in a worktree builds: shared (the main checkout's target/), own, or sccache (own, through sccache).";
        "team.max_turns": Number, "Sub-agent turn cap", "Requests per task for a sub-agent whose definition sets no limit; 0 is no limit.";
        "team.agent_retention_days": Number, "Keep finished agents (days)", "Finished sub-agents older than this leave the agent hub and their transcripts are deleted; 0 keeps them.";
        "team.model_routing": Choice(ModelRouting::NAMES), "Sub-agent model routing",
            "The smol role rates each sub-agent's task: suggest only records the model it would pick, auto uses it.";
        "team.routing_fast": Text, "Model for mechanical tasks", "A model or @role for well-specified, local work.";
        "team.routing_balanced": Text, "Model for ordinary tasks", "A model or @role for ordinary engineering work.";
        "team.routing_deep": Text, "Model for hard tasks", "A model or @role for open design, unknown causes and irreversible actions.";
        "team.allow_deep": Switch, "Route up to the hard-task model", "Off, routing never picks the model for hard tasks.";
        "team.min_upgrade_confidence": Number, "Confidence to route up", "How sure the rating must be (0 to 1) to move an agent to a stronger model.";
        "team.min_downgrade_confidence": Number, "Confidence to route down", "How sure the rating must be (0 to 1) to move an agent to a cheaper model.";
    }
    Advanced / "Schedules and loops" {
        "schedule.register": Switch, "Use the system scheduler",
            "Hand schedules to Task Scheduler, cron or launchd; off, they run only when `azazel schedule run` is called.";
        "schedule.poll_secs": Number, "CI poll", "Seconds between two looks at the CI runs of a ci-failure trigger (10 at least).";
        "schedule.loop_max": Number, "Loop rounds", "Rounds after which /loop stops by itself; 0 is no limit.";
    }
    Advanced / "Triggers" {
        "triggers.handle": Text, "Pull-request handle", "The handle a pull-request comment has to mention to start a run (on pr-comment).";
        "triggers.mode": Choice(PermissionMode::NAMES), "Mode of triggered runs",
            "The permission mode of runs started by a comment or a message; bypass counts as auto.";
        "triggers.github_authors": List, "GitHub users who may start runs",
            "Empty: the user gh is signed in as and users with write access.";
        "triggers.slack_users": List, "Slack users who may start runs", "Slack user ids; empty means nobody.";
        "triggers.slack_url": Text, "Slack API address", "Where the Slack bot token is sent.";
    }
    Advanced / "Remote" {
        "remote.port": Number, "Port", "The port `azazel remote` listens on; 7420 by default, 0 lets the system choose.";
        "remote.access": Choice(RemoteAccess::NAMES), "Way in", "How --share and /remote reach the server from another device: a Cloudflare quick tunnel or Tailscale.";
        "remote.public_url": Text, "Public address", "The address of your own tunnel or reverse proxy, such as https://remote.example.com; it becomes the link and an accepted origin.";
        "remote.link_minutes": Number, "Link lifetime", "Minutes a pairing link works.";
        "remote.device_hours": Number, "Device lifetime", "Hours a paired device stays signed in.";
        "remote.redact": Switch, "Redact output", "Replace API keys and tokens in the messages and tool results sent to a browser.";
        "remote.allow_bypass": Switch, "Allow bypass", "Let a browser with control access switch to the bypass mode, and start sessions in any folder without asking here.";
        "remote.full_access": Switch, "Full access", "Let a browser with control access do everything the terminal can: shell commands, files, settings, sign-ins, trust and any folder. Use it only on a machine and with links you trust.";
        "remote.view_browser": Switch, "View links watch the browser", "Let a view link watch the agent's browser live too. The picture is not redacted, so by default only a control link may.";
        "remote.view_files": Switch, "View links read files", "Let a view link browse and read the files of the session's folder in the Code tab. Files that hold credentials are never shown; by default only a control link may.";
        "remote.folders": List, "Folders for new chats", "Folders a browser may start sessions in, and the folders inside them, beside the projects sessions have worked in.";
    }
    Advanced / "Updates" {
        "update.check": Switch, "Look for updates", "Look for a newer release at most once a day, in the background.";
        "update.auto": Switch, "Install updates", "Download a newer release in the background and install it when the UI exits.";
    }
    Advanced / "Trace export" {
        "telemetry.exporter": Choice(TelemetryExporter::NAMES), "Exporter", "Where traces of what a session does are sent.";
        "telemetry.endpoint": Text, "Endpoint", "The collector's address; empty uses the exporter's default.";
        "telemetry.project": Text, "Project", "The project name shown by the backend.";
        "telemetry.api_key_env": Text, "Key variable", "The environment variable that holds the backend's key.";
        "telemetry.content": Switch, "Send text", "Send prompt and reply text, not only the shape of each step.";
    }
}

/// Configuration keys the settings screen shows but does not edit, each with why: their values
/// are lists of tables or tables of tables with members of their own.
pub const NOT_EDITABLE: &[(&str, &str)] = &[
    (
        "providers",
        "Endpoints, headers and keys of providers: sign in or add a key on the Accounts page; a new \
         provider is written as [providers.<id>] in the config file or in models.yml.",
    ),
    (
        "models",
        "Limits, capabilities and prices per model: written as [models.\"<provider>/<id>\"] in the \
         config file or in models.yml.",
    ),
    (
        "presets",
        "The old name of profiles: `[presets.<name>]` still loads, as `[profiles.<name>]`.",
    ),
    (
        "profiles",
        "Saved sets of role chains, each written as [profiles.<name>.roles]: `/profile save <name>` writes one, `/profile <name>` applies it, and the Profiles page of /models creates, renames, edits and deletes them.",
    ),
    (
        "hooks",
        "Programs run on events, each a table of its own: written as [[hooks.<event>]] in the config file.",
    ),
    (
        "stream_rules",
        "Patterns that stop a reply as it is written, each a table of its own: written as \
         [[stream_rules]] in the config file.",
    ),
    (
        "serve.bind",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.port",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.public_url",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.trusted_proxies",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.tls_cert",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.tls_key",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.session_days",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.workspaces",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.redact",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.max_sessions",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "serve.machine_wait_secs",
        "Settings of `azazel serve`, a server that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "connect.folders",
        "Settings of `azazel connect`, a program that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "connect.allow",
        "Settings of `azazel connect`, a program that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "connect.name",
        "Settings of `azazel connect`, a program that is started from the command line: set in the config file or with `--set`.",
    ),
    (
        "embeddings",
        "The embedding endpoint needs its provider and its model together: written as [embeddings] in \
         the config file.",
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::config::TABLES;

    /// Whether the configuration accepts `value` at `path`.
    fn accepted(path: &str, value: Value) -> Result<(), String> {
        let mut nested = value;
        for part in path.rsplit('.') {
            let mut table = Table::new();
            table.insert(part.to_string(), nested);
            nested = Value::Table(table);
        }
        nested
            .try_into::<Config>()
            .map(|_| ())
            .map_err(|e| e.message().to_string())
    }

    /// `get_settings` sends every row to a browser. A row holds a name, a switch or a command,
    /// never a credential: a setting that could hold one must be decided on here, with the way it
    /// is kept out (`remote.redact` hides what looks like a secret in every response).
    #[test]
    fn no_setting_holds_a_credential() {
        const SECRETISH: [&str; 7] = [
            "token",
            "secret",
            "password",
            "header",
            "headers",
            "key",
            "credential",
        ];
        // Switches, lists of patterns and the name of an environment variable are no credential.
        const KNOWN: [&str; 5] = [
            "tools.redact_output",
            "tools.scan.secrets",
            "permissions.secret_paths",
            "telemetry.api_key_env",
            "tui.redact",
        ];
        let found: Vec<&str> = SETTINGS
            .iter()
            .map(|setting| setting.path)
            .filter(|path| path.split(['.', '_']).any(|word| SECRETISH.contains(&word)))
            .filter(|path| !KNOWN.contains(path))
            .collect();
        assert!(
            found.is_empty(),
            "decide how these are kept from a browser: {found:?}"
        );
        assert!(
            !SETTINGS
                .iter()
                .any(|setting| setting.path.starts_with("providers"))
        );
    }

    #[test]
    fn every_leaf_of_the_default_configuration_has_a_row_or_a_reason_for_having_none() {
        let rows: BTreeSet<&str> = SETTINGS.iter().map(|setting| setting.path).collect();
        assert_eq!(rows.len(), SETTINGS.len(), "a path has two rows");
        let fixed: BTreeSet<&str> = NOT_EDITABLE.iter().map(|(path, _)| *path).collect();
        let leaves = leaves(defaults());
        assert!(leaves.len() > 120, "the walk found only {} keys", leaves.len());
        let missing: Vec<&String> = leaves
            .iter()
            .filter(|leaf| !rows.contains(leaf.as_str()) && !fixed.contains(leaf.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "configuration keys with no row in SETTINGS and no line in NOT_EDITABLE: {missing:?}"
        );

        // The other way round: a row or a reason names a key the configuration has. The roles
        // are an open table, and `embeddings` is absent until it is set.
        let leaves: BTreeSet<&str> = leaves.iter().map(String::as_str).collect();
        for path in rows.iter().chain(&fixed) {
            // `agents` and `profiles` hold the entries the user names beside their own keys.
            let known = leaves.contains(path)
                || *path == "roles.default"
                || *path == "agents"
                || *path == "profiles"
                || (*path == "embeddings" && TABLES.contains(path));
            assert!(known, "{path} is not a configuration key");
        }
        for (path, why) in NOT_EDITABLE {
            assert!(
                !rows.contains(path),
                "{path} has a row and a reason for having none"
            );
            assert!(why.ends_with('.') && why.len() > 40, "{path}: {why}");
        }
    }

    #[test]
    fn every_row_edits_a_value_of_its_kind() {
        for setting in SETTINGS {
            let default = setting.default_value();
            let fits = match (setting.kind, &default) {
                (Kind::Switch, Some(value)) => value.is_bool(),
                (Kind::Choice(options), Some(value)) => {
                    assert!(!options.is_empty(), "{}", setting.path);
                    for option in options {
                        accepted(setting.path, Value::String(option.to_string()))
                            .unwrap_or_else(|why| panic!("{} = {option}: {why}", setting.path));
                    }
                    // A word that is not among them is refused, unless the key takes any text.
                    let free = accepted(setting.path, Value::String("no such value".into())).is_ok();
                    assert_eq!(free, setting.path == "web.search", "{}", setting.path);
                    value.as_str().is_some_and(|now| options.contains(&now))
                }
                (Kind::Number, Some(value)) => value.is_integer() || value.is_float(),
                (Kind::Text, Some(value)) => value.is_str(),
                (Kind::Theme, Some(value)) => value.is_str(),
                (Kind::List, Some(value)) => value.is_array(),
                (Kind::Table, Some(value)) => value.is_table(),
                (Kind::Role, Some(value)) => value.is_array(),
                (Kind::Role, None) => setting.path == "roles.default",
                (_, None) => false,
            };
            assert!(fits, "{} is {default:?}, not a {:?}", setting.path, setting.kind);
        }
    }

    #[test]
    fn every_page_has_rows_and_every_row_says_what_it_does() {
        for page in Page::ALL {
            assert!(
                SETTINGS.iter().any(|setting| setting.page == page),
                "{} has no rows",
                page.title()
            );
            assert!(page.lead().ends_with('.'));
        }
        for setting in SETTINGS {
            assert!(!setting.label.is_empty() && !setting.group.is_empty());
            assert!(
                setting.description.ends_with('.') && setting.description.len() >= 8,
                "{}: {}",
                setting.path,
                setting.description
            );
        }
        // A group keeps its rows together: its name does not come back later on the page.
        let mut seen: Vec<(Page, &str)> = Vec::new();
        for setting in SETTINGS {
            let group = (setting.page, setting.group);
            if seen.last() != Some(&group) {
                assert!(!seen.contains(&group), "{group:?} is split");
                seen.push(group);
            }
        }
    }
}
