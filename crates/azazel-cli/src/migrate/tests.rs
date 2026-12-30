//! The readers against the made-up homes under `tests/fixtures/migrate`, and whole migrations
//! into a scratch azazel home.

use std::path::{Path, PathBuf};

use azazel_ai::{AuthStyle, Block, Credential, Credentials, ThinkingLevel, WireApi};
use azazel_core::{Config, EntryKind, LoadOptions, Paths, SessionStore, frontmatter};
use serde_json::Value;

use super::model::{Body, FileItem, Scope, Setting, Turn, TurnKind};
use super::*;

fn fixture(source: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/migrate")
        .join(source)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy_dir(&entry.path(), &target),
            false => drop(std::fs::copy(entry.path(), target).unwrap()),
        }
    }
}

/// A copy of a fixture's home and project, and an azazel home with nothing in it.
struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new(source: &str) -> Sandbox {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&fixture(source).join("home"), &dir.path().join("home"));
        let project = fixture(source).join("project");
        if project.is_dir() {
            copy_dir(&project, &dir.path().join("project"));
        }
        // The project is its own root, whatever lies above the temporary directory.
        std::fs::create_dir_all(dir.path().join("project/.git")).unwrap();
        Sandbox { dir }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn env(&self) -> Env {
        Env::at(&self.path("home"))
    }

    fn project(&self) -> PathBuf {
        azazel_core::paths::canonical(&self.path("project"))
    }

    /// The azazel home, and the project the migration runs in.
    fn paths(&self) -> Paths {
        let home = self.path("azazel");
        Paths::discover(&self.project(), Some(&home.to_string_lossy()))
    }

    fn found(&self, source: Source) -> Found {
        scan(&self.env(), &self.project(), &[source]).remove(0)
    }

    async fn migrate(&self, source: Source, options: &Options) -> Report {
        migrate(&self.paths(), &[self.found(source)], options).await
    }

    fn config(&self) -> Config {
        let options = LoadOptions {
            trusted: false,
            overrides: toml::Table::new(),
            env: Vec::new(),
        };
        Config::load(&self.paths(), &options).unwrap().config
    }

    fn keys(&self) -> std::collections::BTreeMap<String, Credential> {
        Credentials::new(self.paths().auth_file()).load()
    }

    fn json(&self, relative: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.path(relative)).unwrap()).unwrap()
    }

    /// The sessions azazel holds for the project at `cwd`.
    fn sessions(&self, cwd: &str) -> Vec<azazel_core::session::SessionSummary> {
        let home = self.path("azazel");
        let dir = Paths::discover(Path::new(cwd), Some(&home.to_string_lossy())).sessions_dir();
        SessionStore::list(&dir)
    }
}

fn everything() -> Options {
    Options::new(Kind::ALL.to_vec(), false, false)
}

fn setting<'a>(found: &'a Found, key: &str) -> Option<&'a toml::Value> {
    found
        .settings
        .iter()
        .find(|setting| setting.key.join(".") == key)
        .map(|setting| &setting.value)
}

fn text_of(found: &Found, to: &str) -> String {
    let item = file_to(found, to);
    match &item.body {
        Body::Text(text) => text.clone(),
        Body::Copy => std::fs::read_to_string(&item.from).unwrap(),
    }
}

fn file_to<'a>(found: &'a Found, to: &str) -> &'a FileItem {
    found
        .files
        .iter()
        .find(|item| item.to == Path::new(to))
        .unwrap_or_else(|| {
            panic!(
                "no file goes to {to}: {:?}",
                found.files.iter().map(|f| &f.to).collect::<Vec<_>>()
            )
        })
}

fn lossy(found: &Found, needle: &str) -> bool {
    found.lossy.iter().any(|note| note.text.contains(needle))
}

fn strings(value: &toml::Value) -> Vec<&str> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(toml::Value::as_str).collect())
        .unwrap_or_default()
}

/// What was said in a conversation, in order: who, and the text or what stands for it.
fn spoken(turns: &[Turn]) -> Vec<String> {
    let blocks = |blocks: &[Block]| -> String {
        blocks
            .iter()
            .map(|block| match block {
                Block::Text { text } => text.clone(),
                Block::Thinking { signature, .. } => {
                    format!("<thinking{}>", if signature.is_some() { " signed" } else { "" })
                }
                Block::Image { mime, .. } => format!("<{mime}>"),
                Block::ToolCall { name, .. } => format!("<call {name}>"),
                other => format!("{other:?}"),
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    turns
        .iter()
        .map(|turn| match &turn.kind {
            TurnKind::User(said) => format!("user: {}", blocks(said)),
            TurnKind::Assistant { blocks: said, .. } => format!("assistant: {}", blocks(said)),
            TurnKind::ToolResult {
                call_id,
                content,
                is_error,
            } => format!(
                "result {call_id}{}: {}",
                if *is_error { " (failed)" } else { "" },
                blocks(content)
            ),
            TurnKind::Compaction { summary, kept, .. } => format!("compaction keeping {kept}: {summary}"),
            TurnKind::Note { name, .. } => format!("note: {name}"),
        })
        .collect()
}

// ---------------------------------------------------------------- pi

#[test]
fn pi_models_keys_settings_and_resources_are_found() {
    let home = fixture("pi").join("home");
    let project = fixture("pi").join("project");
    let found = scan(&Env::at(&home), &project, &[Source::Pi]).remove(0);

    let gateway = &found.providers[0];
    assert_eq!(gateway.id, "team-gateway");
    assert_eq!(gateway.settings.api, Some(WireApi::OpenAiChat));
    assert_eq!(
        gateway.settings.base_url.as_deref(),
        Some("https://llm.example.com/v1")
    );
    assert_eq!(gateway.settings.auth, Some(AuthStyle::Bearer));
    assert_eq!(gateway.settings.headers["X-Team"], "platform");
    assert_eq!(
        gateway.settings.api_key, None,
        "a key never goes into the settings"
    );
    let (id, big) = &gateway.models[0];
    assert_eq!(id, "big-model");
    assert_eq!(
        (big.context_window, big.max_output, big.vision, big.reasoning),
        (Some(200_000), Some(32_000), Some(true), Some(true))
    );
    assert_eq!(
        big.cost.map(|cost| (cost.input, cost.cache_write)),
        Some((3.0, 3.75))
    );
    // A built-in provider only gains the models named for it.
    let ollama = &found.providers[1];
    assert_eq!((ollama.id.as_str(), ollama.settings.api), ("ollama", None));
    assert_eq!(ollama.models[0].1.context_window, Some(32_768));

    let keyed: Vec<(&str, &str)> = found
        .keys
        .iter()
        .map(|key| (key.provider.as_str(), key.key.expose()))
        .collect();
    assert_eq!(
        keyed,
        [
            ("team-gateway", "test-key-team-gateway"),
            ("openrouter", "test-key-openrouter")
        ]
    );
    assert_eq!(found.logins.len(), 1);
    assert_eq!(found.logins[0].provider, "anthropic");

    assert_eq!(found.roles[0].name, "default");
    assert_eq!(found.roles[0].chain, ["team-gateway/big-model:high"]);
    assert_eq!(
        strings(setting(&found, "tui.favourites").unwrap()),
        ["team-gateway/big-model", "ollama/local-coder"]
    );
    assert_eq!(setting(&found, "tui.theme").unwrap().as_str(), Some("light"));
    assert_eq!(setting(&found, "tui.queue_mode").unwrap().as_str(), Some("all"));
    assert_eq!(
        setting(&found, "tui.show_thinking").unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        setting(&found, "compaction.reserve_tokens").unwrap().as_integer(),
        Some(20_000)
    );
    assert_eq!(
        setting(&found, "retry.max_attempts").unwrap().as_integer(),
        Some(5)
    );
    assert!(lossy(&found, "extensions"));

    assert_eq!(file_to(&found, "skills/release-notes").scope, Scope::Home);
    assert_eq!(
        file_to(&found, "skills/deploy").scope,
        Scope::Project(project.clone())
    );
    let review = text_of(&found, "commands/review.md");
    assert!(
        review.contains("Review $ARGUMENTS carefully. Compare $1 with ${2:-main}."),
        "{review}"
    );
    assert!(review.contains("argument-hint: <branch> [base]"), "{review}");
    let noted = &file_to(&found, "commands/review.md").notes;
    assert!(noted.iter().any(|note| note.contains("${@:2}")), "{noted:?}");
    assert_eq!(
        file_to(&found, "commands/ship.md").scope,
        Scope::Project(project.clone())
    );
    assert!(text_of(&found, "rules/pi-agents.md").contains("Never push without asking."));

    let servers: Vec<(&str, &Scope, Option<u64>)> = found
        .servers
        .iter()
        .map(|server| (server.name.as_str(), &server.scope, server.timeout))
        .collect();
    assert_eq!(
        servers,
        [
            ("notes", &Scope::Home, Some(30)),
            ("docs", &Scope::Home, None),
            ("tickets", &Scope::Project(project), None),
        ]
    );
    let chats: Vec<(&str, Option<&Path>)> = found
        .chats
        .iter()
        .map(|chat| (chat.id.as_str(), chat.cwd.as_deref()))
        .collect();
    assert_eq!(
        chats,
        [
            (
                "0f0f0f0f-0000-4000-8000-000000000001",
                Some(Path::new("/work/app"))
            ),
            (
                "0f0f0f0f-0000-4000-8000-000000000002",
                Some(Path::new("/work/app"))
            ),
        ]
    );
}

#[test]
fn a_pi_session_is_read_along_the_branch_it_ended_on() {
    let found = scan(
        &Env::at(&fixture("pi").join("home")),
        Path::new("/nowhere"),
        &[Source::Pi],
    )
    .remove(0);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: read notes.txt",
            // The signature of another provider's thinking is no use to azazel.
            "assistant: <thinking> | Reading it. | <call read>",
            "result call_1: hello",
            "assistant: It says hello.",
            "user: what about todo.txt?",
            "assistant: There is no todo.txt.",
        ]
    );
    assert_eq!(chat.title.as_deref(), Some("Notes review"));
    assert_eq!(chat.cwd.as_deref(), Some(Path::new("/work/app")));
    assert_eq!(chat.created, Some("2026-02-16T10:20:30Z".parse().unwrap()));
    assert_eq!(
        chat.dropped,
        ["2 messages on branches that were left are not imported"]
    );
    let TurnKind::Assistant {
        model, api, usage, ..
    } = &chat.turns[1].kind
    else {
        panic!("a reply");
    };
    assert_eq!(
        model.clone().unwrap(),
        ("team-gateway".to_string(), "big-model".to_string())
    );
    assert_eq!(*api, Some(WireApi::OpenAiChat));
    assert_eq!(
        (usage.input, usage.cache_read, usage.cost_usd),
        (120, 900, Some(0.001))
    );

    // A compaction names the first entry it kept; here, the two turns before it.
    let compacted = read_chat(&found, &found.chats[1]).unwrap();
    assert_eq!(
        spoken(&compacted.turns)[2..5],
        [
            "user: go on",
            "assistant: two",
            "compaction keeping 2: They counted to two."
        ]
    );
    assert_eq!(compacted.title.as_deref(), Some("count to two"));
}

// ---------------------------------------------------------------- omp

#[test]
fn omp_roles_follow_models_that_moved_and_settings_take_azazels_names() {
    let home = fixture("omp").join("home");
    let project = fixture("omp").join("project");
    let found = scan(&Env::at(&home), &project, &[Source::Omp]).remove(0);

    let chain = |name: &str| -> Vec<&str> {
        let role = found.roles.iter().find(|role| role.name == name);
        role.map(|role| role.chain.iter().map(String::as_str).collect())
            .unwrap_or_default()
    };
    assert_eq!(chain("default"), ["anthropic/claude-test-1:high"]);
    assert_eq!(chain("smol"), ["gate/small-chat:low"]);
    // The model that speaks another wire format than its provider went to a provider of its own.
    assert_eq!(chain("slow"), ["gate-responses/big-responses:xhigh"]);
    // A role's fallbacks follow it.
    assert_eq!(
        chain("advisor"),
        ["openrouter/vendor/model-x:max", "gate/small-chat:high"]
    );
    assert!(chain("odd").is_empty());
    assert!(lossy(&found, "role odd: `nowhere/model-y` is left out"));
    assert!(lossy(&found, "retry.fallbackChains.gate/small-chat"));

    let ids: Vec<&str> = found.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["gate", "gate-responses"]);
    let levels = found.providers[1].models[0].1.thinking_levels.clone().unwrap();
    assert_eq!(levels.last(), Some(&ThinkingLevel::Xhigh));

    assert_eq!(setting(&found, "tui.glyphs").unwrap().as_str(), Some("nerd"));
    assert_eq!(
        setting(&found, "tui.theme").unwrap().as_str(),
        Some("tokyo-night")
    );
    assert_eq!(
        setting(&found, "statusline.separator").unwrap().as_str(),
        Some("powerline")
    );
    assert_eq!(
        setting(&found, "tui.session_accent").unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        setting(&found, "team.max_parallel").unwrap().as_integer(),
        Some(6)
    );
    assert_eq!(
        setting(&found, "compaction.keep_recent_tokens")
            .unwrap()
            .as_integer(),
        Some(24_000)
    );
    assert_eq!(setting(&found, "tui.queue_mode").unwrap().as_str(), Some("one"));
    // `yolo` asks nothing, and neither does `auto`; the guards stay unless the user lifts them.
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    assert!(lossy(&found, "yolo becomes `auto`"));
    // Only roles that exist are stepped through.
    assert_eq!(
        strings(setting(&found, "tui.favourites").unwrap()),
        ["@default", "@slow"]
    );
    assert_eq!(strings(setting(&found, "advisor.model").unwrap()), ["@advisor"]);
    assert_eq!(setting(&found, "statusline.preset"), None);
    assert!(lossy(&found, "statusLine.preset: compact has no equivalent"));
    assert!(lossy(&found, "disabledProviders, extensions"));

    let keyed: Vec<(&str, &str)> = found
        .keys
        .iter()
        .map(|key| (key.provider.as_str(), key.origin.as_str()))
        .collect();
    assert_eq!(
        keyed,
        [
            ("gate", "models.yml (provider gate)"),
            ("gate-responses", "models.yml (provider gate)"),
            ("anthropic", ".env (ANTHROPIC_API_KEY)"),
        ]
    );

    let standup = text_of(&found, "commands/standup.md");
    assert!(
        standup.contains("since ${1:-yesterday}") && !standup.contains("side:"),
        "{standup}"
    );
    let auditor = text_of(&found, "agents/auditor.md");
    let (yaml, body) = frontmatter::split(&auditor).unwrap();
    let meta = frontmatter::parse(yaml).unwrap();
    assert_eq!(meta["tools"], serde_json::json!(["read", "grep", "shell"]));
    assert_eq!(meta["model"], "gate/small-chat:high");
    assert_eq!(meta["thinking"], "high");
    assert_eq!(meta["spawns"], "scout");
    assert!(!meta.contains_key("blocking") && body.contains("You audit code"));
    assert!(file_to(&found, "agents/auditor.md").notes[0].contains("blocking"));

    let rules = text_of(&found, "rules/omp-rules.md");
    assert!(rules.contains("always: true") && rules.contains("Scratch files go under tmp/ only."));
    let rust = text_of(&found, "rules/omp/rust.md");
    let (yaml, _) = frontmatter::split(&rust).unwrap();
    let meta = frontmatter::parse(yaml).unwrap();
    assert_eq!(meta["trigger"], r"\.unwrap\(\)");
    assert_eq!(meta["globs"], serde_json::json!(["crates/**/*.rs"]));
    assert!(!meta.contains_key("condition") && !meta.contains_key("interruptMode"));
    assert_eq!(
        file_to(&found, "commands/deploy.md").scope,
        Scope::Project(project.clone())
    );
    assert_eq!(
        found
            .files
            .iter()
            .filter(|item| item.to == Path::new("rules/omp-rules.md"))
            .count(),
        2,
        "the user's and the project's"
    );

    let files = &found.servers[0];
    assert_eq!((files.name.as_str(), files.timeout), ("files", Some(30)));
    assert_eq!(
        found.servers[1].entry["enabled"], false,
        "a server omp lists as disabled stays so"
    );
    assert_eq!(found.chats[0].title.as_deref(), Some("Fix the cart total"));
    assert_eq!(found.chats[0].cwd.as_deref(), Some(Path::new("/work/shop")));
    // A file that does not begin as a session is no conversation, and is said.
    assert_eq!(found.chats.len(), 1);
    assert!(lossy(
        &found,
        "1 session files do not start with a session header"
    ));
}

#[test]
fn an_omp_session_gets_its_images_back_and_its_sub_agents_along() {
    let found = scan(
        &Env::at(&fixture("omp").join("home")),
        Path::new("/nowhere"),
        &[Source::Omp],
    )
    .remove(0);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: the cart total is wrong, see the screenshot | <image/png>",
            // Anthropic's own signature goes back to it with the thinking.
            "assistant: <thinking signed> | <call grep> | <call read>",
            "result toolu_1: src/cart.ts:12: const total = sum(items)",
            "result toolu_2: export function total() {}",
            "user: I ran `npm test` myself:\n1 failed\nexit code 1",
            "assistant: The total skipped the discount. Fixed in src/cart.ts.",
        ]
    );
    // The image was moved out of the session file by omp; the bytes come from its blob store.
    let TurnKind::User(blocks) = &chat.turns[0].kind else {
        panic!("a prompt");
    };
    let Block::Image { data, .. } = &blocks[1] else {
        panic!("an image");
    };
    assert!(data.starts_with("iVBORw0KGgo"), "{data}");
    assert_eq!(chat.title.as_deref(), Some("Fix the cart total"));
    // The session had gone back to an earlier leaf before it ended; what came after is a branch.
    assert_eq!(
        chat.dropped,
        ["1 messages on branches that were left are not imported"]
    );

    // Its sub-agent, and the sub-agent that one started.
    let names: Vec<&str> = chat.agents.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Scout", "Scout.Helper"]);
    let (_, scout) = &chat.agents[0];
    assert_eq!(
        spoken(&scout.turns),
        [
            "user: find where the discount is applied",
            "assistant: In src/discount.ts."
        ]
    );
}

/// The SQLite stores of an omp home: two keys of one provider, sign-ins (one of them removed),
/// and a memory bank with a fact, a superseded fact and a transcript episode.
#[cfg(feature = "memory")]
fn omp_databases(agent: &Path, project: &Path) {
    let conn = rusqlite::Connection::open(agent.join("agent.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE auth_credentials (
            id INTEGER PRIMARY KEY AUTOINCREMENT, provider TEXT NOT NULL, credential_type TEXT NOT NULL,
            data TEXT NOT NULL, disabled_cause TEXT DEFAULT NULL, identity_key TEXT DEFAULT NULL);
         INSERT INTO auth_credentials (provider, credential_type, data, disabled_cause) VALUES
            ('openrouter', 'api_key', '{\"key\":\"test-key-openrouter-one\"}', NULL),
            ('openrouter', 'api_key', '{\"key\":\"test-key-openrouter-two\",\"source\":\"login\"}', NULL),
            ('lm-studio', 'api_key', '{\"key\":\"test-key-lmstudio\"}', NULL),
            ('zai', 'api_key', '{\"key\":\"test-key-removed\"}', 'deleted by user'),
            ('openai-codex', 'oauth', '{\"access\":\"a\",\"refresh\":\"r\",\"expires\":1,\"email\":\"old@example.com\"}', 'oauth refresh failed'),
            ('openai-codex', 'oauth', '{\"access\":\"a\",\"refresh\":\"r\",\"expires\":1,\"email\":\"dev@example.com\"}', NULL),
            ('anthropic', 'oauth', '{\"access\":\"a\",\"refresh\":\"r\",\"expires\":1}', NULL);",
    )
    .unwrap();
    let bank = agent.join("memories/mnemopi/banks/shop-1abc");
    std::fs::create_dir_all(&bank).unwrap();
    let conn = rusqlite::Connection::open(bank.join("mnemopi.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE working_memory (
            id TEXT PRIMARY KEY, content TEXT NOT NULL, timestamp TEXT, metadata_json TEXT,
            memory_type TEXT DEFAULT 'unknown', superseded_by TEXT DEFAULT NULL);",
    )
    .unwrap();
    let metadata = serde_json::json!({ "cwd": project, "session_id": "s1" }).to_string();
    for (id, content, kind, superseded) in [
        ("m1", "The cart total includes the discount.", "fact", None),
        ("m2", "The cart total excludes the discount.", "fact", Some("m1")),
        (
            "m3",
            "user: the cart total is wrong\nassistant: ...",
            "episode",
            None,
        ),
    ] {
        conn.execute(
            "INSERT INTO working_memory (id, content, timestamp, metadata_json, memory_type, superseded_by)
             VALUES (?1, ?2, '2026-03-01T09:00:00Z', ?3, ?4, ?5)",
            rusqlite::params![id, content, metadata, kind, superseded],
        )
        .unwrap();
    }
}

#[cfg(feature = "memory")]
#[tokio::test]
async fn omp_keys_and_memories_come_out_of_its_databases() {
    let sandbox = Sandbox::new("omp");
    omp_databases(&sandbox.path("home/.omp/agent"), &sandbox.project());
    let found = sandbox.found(Source::Omp);
    let from_database: Vec<&str> = found
        .keys
        .iter()
        .filter(|key| key.origin == "agent.db")
        .map(|key| key.provider.as_str())
        .collect();
    // Credentials omp marked as removed are not among them.
    assert_eq!(from_database, ["openrouter", "openrouter", "lmstudio"]);
    assert_eq!(found.logins.len(), 2);
    assert_eq!(found.logins[0].who.as_deref(), Some("dev@example.com"));
    assert_eq!(found.memories.len(), 1);
    assert_eq!(found.memories[0].scope, Scope::Project(sandbox.project()));
    assert!(lossy(&found, "1 transcript episodes"));

    let options = Options::new(vec![Kind::Keys, Kind::Memory], false, false);
    let report = sandbox.migrate(Source::Omp, &options).await;
    let keys = sandbox.keys();
    // The first key of a provider is its default account; the next is an account beside it.
    let key = |slot: &str| match keys.get(slot) {
        Some(Credential::ApiKey { key }) => key.as_str(),
        other => panic!("{slot}: {other:?}"),
    };
    assert_eq!(key("openrouter"), "test-key-openrouter-one");
    assert_eq!(key("openrouter#omp-2"), "test-key-openrouter-two");
    assert_eq!(key("lmstudio"), "test-key-lmstudio");
    // omp signs in to Anthropic: the key it also has for it would change who is billed.
    assert!(!keys.contains_key("anthropic"));
    let skipped = report.of(Source::Omp, Kind::Keys, Status::Skipped).join("\n");
    assert!(
        skipped
            .contains("anthropic: omp signs in to it, so its key from .env (ANTHROPIC_API_KEY) is left out"),
        "{skipped}"
    );
    // A key of a provider that only exists in omp's models.yml is not stored without it.
    assert!(!keys.contains_key("gate"));
    assert!(report.of(Source::Omp, Kind::Keys, Status::Lossy)[0].contains("azazel has no provider"));
    // A sign-in is named with what to run, its address cut; nothing of it is stored.
    let logins = report.of(Source::Omp, Kind::Keys, Status::Login);
    assert_eq!(
        logins,
        [
            "openai-codex (d***@example.com): sign-ins are not copied; run `azazel login openai-codex`",
            "anthropic: sign-ins are not copied; run `azazel login anthropic`",
        ]
    );
    assert!(!keys.contains_key("openai-codex"));
    // No key shows in the report.
    assert!(!report.render().contains("test-key-"), "{}", report.render());

    let config = sandbox.config();
    let credentials = std::sync::Arc::new(Credentials::new(sandbox.paths().auth_file()));
    let store = azazel_memory::MemoryExt::open(&sandbox.paths(), &config, credentials)
        .unwrap()
        .store();
    let remembered = store.list(azazel_memory::Scope::Project).await.unwrap();
    assert_eq!(remembered.len(), 1);
    assert_eq!(remembered[0].text, "The cart total includes the discount.");
    assert_eq!(remembered[0].tags, ["imported", "omp"]);

    // A second run finds it all there.
    let again = sandbox.migrate(Source::Omp, &options).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
    assert!(again.of(Source::Omp, Kind::Memory, Status::Skipped)[0].contains("already remembered"));
    assert_eq!(store.list(azazel_memory::Scope::Project).await.unwrap().len(), 1);
}

// ---------------------------------------------------------------- jcode

#[test]
fn jcode_providers_keys_and_memories_are_found() {
    let home = fixture("jcode").join("home");
    let found = scan(&Env::at(&home), Path::new("/nowhere"), &[Source::Jcode]).remove(0);

    assert_eq!(found.roles[0].chain, ["anthropic/claude-test-1"]);
    let api = &found.providers[0];
    assert_eq!(api.id, "my-api");
    assert_eq!(api.settings.api, Some(WireApi::OpenAiChat));
    assert_eq!(api.settings.api_key_env.as_deref(), Some("MY_API_KEY"));
    let (id, fast) = &api.models[0];
    assert_eq!(
        (id.as_str(), fast.context_window, fast.vision),
        ("fast-1", Some(128_000), Some(true))
    );

    // The provider's key is in its environment file; the other file names a built-in provider.
    let keyed: Vec<(&str, &str)> = found
        .keys
        .iter()
        .map(|key| (key.provider.as_str(), key.key.expose()))
        .collect();
    assert_eq!(
        keyed,
        [
            ("my-api", "test-key-my-api"),
            ("openrouter", "test-key-openrouter-jcode")
        ]
    );
    assert_eq!(found.logins[0].provider, "anthropic");
    assert_eq!(found.logins[0].who.as_deref(), Some("dev@example.com"));

    assert_eq!(setting(&found, "tui.theme").unwrap().as_str(), Some("dark"));
    assert_eq!(setting(&found, "memory.enabled").unwrap().as_bool(), Some(false));
    assert!(lossy(&found, "hooks, keybindings"));
    assert!(file_to(&found, "skills/lint-rust").notes.is_empty());
    assert!(text_of(&found, "rules/jcode-prompt-overlay.md").contains("Prefer small commits."));
    assert_eq!(found.servers[0].timeout, Some(60));
    assert_eq!(found.chats[0].cwd.as_deref(), Some(Path::new("/work/tool")));

    // Only memories in force; one of a project that cannot be told becomes everybody's.
    let memories: Vec<(&str, &str, &Scope)> = found
        .memories
        .iter()
        .map(|memory| (memory.kind, memory.text.as_str(), &memory.scope))
        .collect();
    assert_eq!(
        memories,
        [
            ("preference", "Prefers ripgrep over grep.", &Scope::Home),
            (
                "convention",
                "The parser tests live in tests/parse.",
                &Scope::Home
            ),
        ]
    );
    assert!(lossy(&found, "names only by a hash (00000000deadbeef)"));
}

#[test]
fn a_jcode_session_is_its_snapshot_and_what_the_journal_added() {
    let found = scan(
        &Env::at(&fixture("jcode").join("home")),
        Path::new("/nowhere"),
        &[Source::Jcode],
    )
    .remove(0);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            "compaction keeping 0: Earlier they set the project up.",
            "user: read notes.txt",
            "assistant: <thinking signed> | <call read>",
            "result tu_1: hello",
            "note: system",
            // From the journal; the message it repeats is not there twice.
            "assistant: It says hello.",
        ]
    );
    assert_eq!(
        chat.title.as_deref(),
        Some("fix the parser"),
        "the journal's newer title"
    );
    let TurnKind::Assistant { model, usage, .. } = &chat.turns[2].kind else {
        panic!("a reply");
    };
    assert_eq!(
        model.clone().unwrap(),
        ("anthropic".to_string(), "claude-test-1".to_string())
    );
    assert_eq!((usage.input, usage.output, usage.cache_read), (120, 18, 700));
}

// ---------------------------------------------------------------- Claude Code

#[test]
fn claude_settings_become_rules_modes_and_keys_azazel_has() {
    let home = fixture("claude").join("home");
    let project = Path::new("/work/site");
    let found = scan(&Env::at(&home), project, &[Source::Claude]).remove(0);

    assert_eq!(found.roles[0].chain, ["anthropic/claude-test-2"]);
    assert_eq!(
        strings(setting(&found, "permissions.allow").unwrap()),
        [
            "shell(npm run test:*)",
            // A rule for editing covers writing a file anew, as it does in Claude Code.
            "edit(src/**)",
            "write(src/**)",
            "mcp__db__query",
            "mcp__search__*",
            "web_fetch(domain:docs.example.com)",
        ]
    );
    assert!(lossy(&found, "`NotebookEdit` names a tool azazel does not have"));
    assert_eq!(
        strings(setting(&found, "permissions.deny").unwrap()),
        ["read(.env)", "read(/etc/passwd)"]
    );
    assert_eq!(
        strings(setting(&found, "permissions.ask").unwrap()),
        ["shell(git push:*)"]
    );
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("accept-edits")
    );
    assert_eq!(
        strings(setting(&found, "permissions.additional_dirs").unwrap()),
        ["../lib"]
    );
    assert_eq!(
        setting(&found, "session.retention_days").unwrap().as_integer(),
        Some(45)
    );
    assert_eq!(
        setting(&found, "statusline.command").unwrap().as_str(),
        Some("~/.claude/statusline.sh")
    );
    assert_eq!(
        setting(&found, "providers.anthropic.api_key_command")
            .unwrap()
            .as_str(),
        Some("pass show anthropic")
    );
    assert_eq!(
        setting(&found, "tui.theme").unwrap().as_str(),
        Some("dark-daltonized")
    );
    assert!(lossy(&found, "hooks: not converted"));

    // An API key: the account beside it is the Console's that made the key, no subscription.
    assert_eq!(found.keys[0].provider, "anthropic");
    assert!(found.logins.is_empty());
    let servers: Vec<(&str, &Scope)> = found
        .servers
        .iter()
        .map(|server| (server.name.as_str(), &server.scope))
        .collect();
    assert_eq!(
        servers,
        [
            ("search", &Scope::Home),
            ("db", &Scope::Project(project.to_path_buf()))
        ]
    );

    let sync = text_of(&found, "commands/git/sync.md");
    let (yaml, body) = frontmatter::split(&sync).unwrap();
    let meta = frontmatter::parse(yaml).unwrap();
    assert_eq!(meta["model"], "@smol");
    assert!(!meta.contains_key("allowed-tools"));
    assert!(body.starts_with("Rebase $1 onto ${2:-origin/main}"), "{body}");

    let reviewer = text_of(&found, "agents/reviewer.md");
    let (yaml, _) = frontmatter::split(&reviewer).unwrap();
    let meta = frontmatter::parse(yaml).unwrap();
    assert_eq!(
        meta["tools"],
        serde_json::json!(["read", "grep", "shell(git diff:*)"])
    );
    assert_eq!(meta["model"], "@slow");
    assert_eq!(meta["permission-mode"], "plan");
    assert_eq!(meta["max-turns"], 20);
    assert!(!meta.contains_key("color"));

    // The user's CLAUDE.md is not read by azazel where it is: it becomes a rule, with the file
    // it includes written into it.
    let mine = text_of(&found, "rules/claude.md");
    assert!(
        mine.contains("always: true") && mine.contains("Be brief. No exclamation marks."),
        "{mine}"
    );
    assert_eq!(file_to(&found, "rules/claude/style.md").body, Body::Copy);
    // Its skills are: azazel reads them in place.
    assert!(
        found
            .in_place
            .iter()
            .any(|place| place.path == home.join(".claude/skills"))
    );
    assert!(found.files.iter().all(|item| item.kind != Kind::Skills));

    let memories: Vec<(&str, &Scope)> = found
        .memories
        .iter()
        .map(|memory| (memory.kind, &memory.scope))
        .collect();
    let site = Scope::Project(project.to_path_buf());
    assert_eq!(memories, [("convention", &site), ("preference", &site)]);
    assert!(found.memories[0].text.starts_with("Run `npm run test:visual`"));
}

#[tokio::test]
async fn a_claude_subscription_is_a_sign_in_to_repeat_and_keeps_a_stray_key_out() {
    let sandbox = Sandbox::new("claude");
    std::fs::write(
        sandbox.path("home/.claude/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"a","refreshToken":"r","expiresAt":1,"subscriptionType":"max"}}"#,
    )
    .unwrap();
    let report = sandbox
        .migrate(Source::Claude, &Options::new(vec![Kind::Keys], false, false))
        .await;
    assert_eq!(
        report.of(Source::Claude, Kind::Keys, Status::Login),
        ["anthropic (d***@example.com): sign-ins are not copied; run `azazel login anthropic`"]
    );
    // Nothing is stored: not the sign-in, and not the key that would be billed in its place.
    assert!(sandbox.keys().is_empty());
    assert_eq!(report.count(Status::Imported), 0, "{}", report.render());
}

#[test]
fn a_claude_transcript_is_read_through_its_compaction_with_replies_put_back_together() {
    let found = scan(
        &Env::at(&fixture("claude").join("home")),
        Path::new("/nowhere"),
        &[Source::Claude],
    )
    .remove(0);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: the navbar overlaps the logo on phones",
            // Three lines of the file, one reply.
            "assistant: <thinking signed> | Let me look at the styles. | <call Read>",
            "result toolu_01: .nav { position: fixed }",
            "assistant: The navbar needs a top margin below 600px.",
            "user: apply that | <image/png>",
            "assistant: Applied.",
            "compaction keeping 0: This session is being continued. The navbar was fixed with a top margin.",
            "user: now the footer",
            "assistant: The footer is fine.",
        ]
    );
    assert_eq!(chat.title.as_deref(), Some("Navbar and footer"));
    assert_eq!(chat.id, "11111111-2222-4333-8444-555555555555");
    assert_eq!(chat.cwd.as_deref(), Some(Path::new("/work/site")));
    assert_eq!(
        chat.dropped,
        ["1 messages on branches that were left are not imported"]
    );
    let TurnKind::Assistant { usage, model, .. } = &chat.turns[1].kind else {
        panic!("a reply");
    };
    // Every line of a reply repeats its usage; it counts once.
    assert_eq!((usage.output, usage.cache_write), (30, 100));
    assert_eq!(model.clone().unwrap().1, "claude-test-2");

    let (name, agent) = &chat.agents[0];
    assert_eq!(name, "agent-a1");
    assert_eq!(
        spoken(&agent.turns),
        [
            "user: find every fixed-position rule",
            "assistant: Only .nav is fixed."
        ]
    );
}

// ---------------------------------------------------------------- Codex

#[test]
fn codex_config_becomes_a_role_a_provider_and_servers() {
    let home = fixture("codex").join("home");
    let found = scan(&Env::at(&home), Path::new("/nowhere"), &[Source::Codex]).remove(0);

    // Signed in with ChatGPT: the model is the subscription's.
    assert_eq!(found.roles[0].chain, ["openai-codex/gpt-test-1:high"]);
    assert_eq!(found.logins[0].provider, "openai-codex");
    assert!(found.keys.is_empty());

    let corp = &found.providers[0];
    assert_eq!(
        (corp.id.as_str(), corp.settings.api),
        ("corp", Some(WireApi::OpenAiResponses))
    );
    assert_eq!(corp.settings.api_key_env.as_deref(), Some("CORP_API_KEY"));
    assert_eq!(corp.settings.headers["X-Org"], "eng");
    assert_eq!(corp.settings.headers["X-Trace"], "${TRACE_ID}");
    assert!(lossy(&found, "provider corp: `query_params`"));

    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    assert!(lossy(&found, "danger-full-access becomes `auto`"));
    assert!(lossy(&found, "profiles"));

    let docs = &found.servers[0];
    assert_eq!(docs.entry["headers"]["Authorization"], "Bearer ${DOCS_TOKEN}");
    assert_eq!(docs.timeout, Some(45));
    let files = &found.servers[1];
    assert_eq!(
        files.entry["env"],
        serde_json::json!({ "ROOT": "/data", "HOME_TOKEN": "${HOME_TOKEN}" })
    );
    assert_eq!(files.entry["includeTools"], serde_json::json!(["read_file"]));

    let prompt = text_of(&found, "commands/draftpr.md");
    assert!(prompt.contains("for $1. It costs $0."), "{prompt}");
    // Codex's own example of a hint is not YAML; it is read all the same, and written as YAML.
    let (yaml, _) = frontmatter::split(&prompt).unwrap();
    assert_eq!(
        frontmatter::parse(yaml).unwrap()["argument-hint"],
        "[FILES=<paths>] [PR_TITLE=\"<title>\"]"
    );
    let noted = &file_to(&found, "commands/draftpr.md").notes;
    assert_eq!(noted.len(), 1, "{noted:?}");
    assert!(
        noted[0].starts_with("$FILES, $PR_TITLE left as written"),
        "{noted:?}"
    );
    assert_eq!(file_to(&found, "skills/changelog").kind, Kind::Skills);
    assert!(text_of(&found, "rules/codex-agents.md").contains("Run the tests"));

    assert_eq!(found.chats[0].title.as_deref(), Some("Fix the parser"));
    assert_eq!(found.chats[0].cwd.as_deref(), Some(Path::new("/work/api")));
}

#[test]
fn a_codex_rollout_is_read_from_its_response_items() {
    let found = scan(
        &Env::at(&fixture("codex").join("home")),
        Path::new("/nowhere"),
        &[Source::Codex],
    )
    .remove(0);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            // What Codex told the model about the environment is no prompt.
            "user: Fix the parser",
            "assistant: <thinking> | <call shell>",
            "result call_a: fn parse() {}\n",
            "assistant: <call apply_patch>",
            "result call_b: Done",
            "assistant: The parser handles empty input now.",
            "compaction keeping 0: The parser was fixed for empty input.",
            "user: and add a test | <image/png>",
            "assistant: Added tests/empty.rs.",
        ]
    );
    let TurnKind::Assistant {
        blocks,
        model,
        usage,
        api,
        ..
    } = &chat.turns[1].kind
    else {
        panic!("a reply");
    };
    let Block::ToolCall { input, .. } = &blocks[1] else {
        panic!("a call");
    };
    assert_eq!(input["command"], serde_json::json!(["cat", "src/parse.rs"]));
    assert_eq!(
        model.clone().unwrap(),
        ("openai".to_string(), "gpt-test-1".to_string())
    );
    assert_eq!(*api, Some(WireApi::OpenAiResponses));
    assert_eq!(
        usage.output, 0,
        "the count belongs to the reply it was reported after"
    );
    let TurnKind::Assistant { usage, .. } = &chat.turns[5].kind else {
        panic!("a reply");
    };
    assert_eq!(
        (usage.input, usage.cache_read, usage.output, usage.reasoning),
        (500, 1000, 80, 20)
    );
    assert_eq!(chat.created, Some("2026-04-05T19:00:00Z".parse().unwrap()));
}

// ---------------------------------------------------------------- whole migrations

#[tokio::test]
async fn a_migration_brings_everything_over_once() {
    let sandbox = Sandbox::new("pi");
    let report = sandbox.migrate(Source::Pi, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());

    // Roles and settings are in the configuration, which loads.
    let config = sandbox.config();
    assert_eq!(
        config.roles["default"][0].to_string(),
        "team-gateway/big-model:high"
    );
    assert_eq!(config.tui.theme, "light");
    assert_eq!(config.compaction.reserve_tokens, 20_000);
    let gateway = &config.providers["team-gateway"];
    assert_eq!(gateway.base_url.as_deref(), Some("https://llm.example.com/v1"));
    assert_eq!(gateway.api_key, None);
    assert_eq!(
        config.models["team-gateway/big-model"].context_window,
        Some(200_000)
    );
    assert_eq!(config.models["ollama/local-coder"].context_window, Some(32_768));

    // Keys are in auth.json; the sign-in is not, and no key is in the report.
    let keys = sandbox.keys();
    assert_eq!(keys.keys().collect::<Vec<_>>(), ["openrouter", "team-gateway"]);
    assert_eq!(
        report.of(Source::Pi, Kind::Keys, Status::Login),
        ["anthropic: sign-ins are not copied; run `azazel login anthropic`"]
    );
    assert!(!report.render().contains("test-key-"), "{}", report.render());

    // Resources of the user are in the home, those of the project in the project.
    assert!(
        sandbox
            .path("azazel/skills/release-notes/references/format.md")
            .is_file()
    );
    // `review` is the name of a built-in slash command (`/review`), so the user's own is not
    // copied over it and the report says why.
    assert!(!sandbox.path("azazel/commands/review.md").exists());
    assert!(
        report
            .render()
            .contains("review.md: built-in, azazel has its own"),
        "{}",
        report.render()
    );
    assert!(sandbox.path("azazel/rules/pi-agents.md").is_file());
    assert!(sandbox.path("project/.azazel/skills/deploy/SKILL.md").is_file());
    assert!(sandbox.path("project/.azazel/commands/ship.md").is_file());
    #[cfg(feature = "mcp")]
    {
        let servers = sandbox.json("azazel/mcp.json");
        assert_eq!(servers["mcpServers"]["notes"]["timeout"], 30);
        assert_eq!(
            servers["mcpServers"]["docs"]["url"],
            "https://docs.example.com/mcp"
        );
        let ours = sandbox.json("project/.azazel/mcp.json");
        assert_eq!(ours["mcpServers"]["tickets"]["command"], "tickets-mcp");
    }

    // The conversations are sessions of the project they were held in, under their names and
    // in the order they were last used.
    let sessions = sandbox.sessions("/work/app");
    let names: Vec<&str> = sessions
        .iter()
        .filter_map(|session| session.name.as_deref())
        .collect();
    assert_eq!(
        names,
        ["imported from pi: count to two", "imported from pi: Notes review"]
    );
    assert_eq!(sessions[1].messages, 6);
    // Ids begin with the time of the conversation, not of the import: the short form that
    // lists show and `--session` takes tells one from the other.
    assert_ne!(sessions[0].id[..8], sessions[1].id[..8]);
    assert_eq!(sessions[1].timestamp, "2026-02-16T10:20:30Z");
    assert_eq!(sessions[1].models["team-gateway/big-model"].input, 360);
    let reopened = SessionStore::open(&sessions[0].path).unwrap();
    let context: Vec<String> = reopened
        .build_context(None)
        .iter()
        .map(|entry| entry.message.text())
        .collect();
    // The compaction holds: its summary, the turns it kept, and what came after.
    assert!(context[0].contains("They counted to two."));
    assert_eq!(context[1..], ["go on", "two", "and three?", "three"]);
    assert!(
        report
            .of(Source::Pi, Kind::Chats, Status::Lossy)
            .iter()
            .any(|line| line.contains("2 messages on branches that were left"))
    );
    // The originals are as they were.
    let original = fixture("pi").join("home/.pi/agent/auth.json");
    assert_eq!(
        std::fs::read(sandbox.path("home/.pi/agent/auth.json")).unwrap(),
        std::fs::read(original).unwrap()
    );

    // A second run brings nothing: everything is there.
    let again = sandbox.migrate(Source::Pi, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
    assert_eq!(again.count(Status::Failed), 0, "{}", again.render());
    assert_eq!(
        again.of(Source::Pi, Kind::Chats, Status::Skipped),
        [
            "0f0f0f0f-0000-4000-8000-000000000001 (/work/app): already imported",
            "0f0f0f0f-0000-4000-8000-000000000002 (/work/app): already imported",
        ]
    );
    assert_eq!(sandbox.sessions("/work/app").len(), 2);
    assert_eq!(sandbox.keys(), keys);
}

#[tokio::test]
async fn every_source_ends_in_a_home_azazel_loads_with_its_conversations_as_sessions() {
    for (source, name, cwd, session) in [
        (Source::Pi, "pi", "/work/app", "imported from pi: count to two"),
        (
            Source::Omp,
            "omp",
            "/work/shop",
            "imported from omp: Fix the cart total",
        ),
        (
            Source::Jcode,
            "jcode",
            "/work/tool",
            "imported from jcode: fix the parser",
        ),
        (
            Source::Claude,
            "claude",
            "/work/site",
            "imported from Claude Code: Navbar and footer",
        ),
        (
            Source::Codex,
            "codex",
            "/work/api",
            "imported from Codex CLI: Fix the parser",
        ),
        (
            Source::Gemini,
            "gemini",
            "/work/app",
            "imported from Gemini CLI: Typo fix",
        ),
        (
            Source::Qwen,
            "qwen",
            "/work/qapp",
            "imported from Qwen Code: Flag rename",
        ),
    ] {
        let sandbox = Sandbox::new(name);
        let report = sandbox.migrate(source, &everything()).await;
        assert_eq!(report.count(Status::Failed), 0, "{name}: {}", report.render());
        // The configuration it wrote loads, with a default model that names a provider there is.
        let config = sandbox.config();
        let lead = config.roles["default"][0].to_string();
        let provider = lead.split('/').next().unwrap().to_string();
        assert!(
            azazel_ai::providers::presets::is_builtin(&provider) || config.providers.contains_key(&provider),
            "{name}: {lead}"
        );
        let sessions = sandbox.sessions(cwd);
        assert_eq!(sessions[0].name.as_deref(), Some(session), "{name}");
        assert!(sessions[0].messages >= 4, "{name}: {}", sessions[0].messages);
        // What the model would be sent when the session is resumed is a conversation: it
        // starts with the user (or the summary that stands for what came before).
        let store = SessionStore::open(&sessions[0].path).unwrap();
        let context = store.build_context(None);
        assert_eq!(context[0].message.role, azazel_ai::Role::User, "{name}");
        // Its tool calls name azazel's tools wherever azazel has one for them.
        for entry in &context {
            for block in &entry.message.content {
                if let Block::ToolCall { name: tool, .. } = block {
                    assert_eq!(super::convert::tool_name(source, tool), None, "{name}: {tool}");
                }
            }
        }
        // And nothing of it is brought a second time.
        let again = sandbox.migrate(source, &everything()).await;
        assert_eq!(again.count(Status::Imported), 0, "{name}: {}", again.render());
    }
}

#[tokio::test]
async fn what_is_there_is_kept_unless_overwriting_is_asked_for() {
    let sandbox = Sandbox::new("pi");
    let home = sandbox.path("azazel");
    std::fs::create_dir_all(home.join("skills/release-notes")).unwrap();
    std::fs::write(home.join("skills/release-notes/SKILL.md"), "mine").unwrap();
    std::fs::write(
        home.join("config.toml"),
        "# my settings\n[roles]\ndefault = [\"ollama/mine\"]\n\n[tui]\ntheme = \"dark\"\nqueue_mode = \"all\"\n",
    )
    .unwrap();
    std::fs::write(
        home.join("models.yml"),
        "providers:\n  team-gateway:   # mine\n    api: openai-chat\n    base_url: https://mine.example/v1\n",
    )
    .unwrap();
    std::fs::write(
        home.join("auth.json"),
        r#"{"openrouter":{"type":"api_key","key":"test-key-mine"},"team-gateway":{"type":"oauth","access":"a","refresh":"r","expires":1}}"#,
    )
    .unwrap();
    #[cfg(feature = "mcp")]
    std::fs::write(
        home.join("mcp.json"),
        r#"{"mcpServers":{"notes":{"command":"mine"}}}"#,
    )
    .unwrap();

    let report = sandbox.migrate(Source::Pi, &everything()).await;
    let skipped = |kind: Kind| report.of(Source::Pi, kind, Status::Skipped).join("\n");
    assert!(
        skipped(Kind::Models).contains("roles.default is already [\"ollama/mine\"]"),
        "{}",
        report.render()
    );
    assert!(skipped(Kind::Models).contains("`team-gateway` is already in models.yml"));
    assert!(skipped(Kind::Settings).contains("tui.theme is already dark"));
    // The same value is no conflict.
    assert!(skipped(Kind::Settings).contains("tui.queue_mode = all: already so"));
    assert!(skipped(Kind::Keys).contains("openrouter: another key is stored"));
    assert!(skipped(Kind::Keys).contains("team-gateway: a sign-in is stored for it and is kept"));
    assert!(skipped(Kind::Skills).contains("already there"));
    let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(
        config.starts_with("# my settings\n[roles]\ndefault = [\"ollama/mine\"]"),
        "{config}"
    );
    assert!(
        config.contains("theme = \"dark\"") && config.contains("show_thinking = true"),
        "{config}"
    );
    assert!(
        std::fs::read_to_string(home.join("models.yml"))
            .unwrap()
            .contains("# mine")
    );
    assert_eq!(
        std::fs::read_to_string(home.join("skills/release-notes/SKILL.md")).unwrap(),
        "mine"
    );
    assert!(matches!(&sandbox.keys()["openrouter"], Credential::ApiKey { key } if key == "test-key-mine"));
    #[cfg(feature = "mcp")]
    assert_eq!(
        sandbox.json("azazel/mcp.json")["mcpServers"]["notes"]["command"],
        "mine"
    );

    let options = Options::new(Kind::ALL.to_vec(), false, true);
    let replaced = sandbox.migrate(Source::Pi, &options).await;
    assert_eq!(replaced.count(Status::Failed), 0, "{}", replaced.render());
    let config = sandbox.config();
    assert_eq!(
        config.roles["default"][0].to_string(),
        "team-gateway/big-model:high"
    );
    assert_eq!(config.tui.theme, "light");
    assert_eq!(
        config.providers["team-gateway"].base_url.as_deref(),
        Some("https://llm.example.com/v1")
    );
    assert!(
        std::fs::read_to_string(home.join("skills/release-notes/SKILL.md"))
            .unwrap()
            .contains("name: release-notes")
    );
    assert!(
        matches!(&sandbox.keys()["openrouter"], Credential::ApiKey { key } if key == "test-key-openrouter")
    );
    // A sign-in is never traded for a key, whatever was asked.
    assert!(matches!(
        &sandbox.keys()["team-gateway"],
        Credential::OAuth { .. }
    ));
    #[cfg(feature = "mcp")]
    assert_eq!(
        sandbox.json("azazel/mcp.json")["mcpServers"]["notes"]["command"],
        "npx"
    );
}

#[tokio::test]
async fn a_dry_run_says_what_a_run_would_do_and_writes_nothing() {
    let sandbox = Sandbox::new("pi");
    let dry = sandbox
        .migrate(Source::Pi, &Options::new(Kind::ALL.to_vec(), true, false))
        .await;
    assert!(!sandbox.path("azazel").exists(), "a dry run made the home");
    assert!(!sandbox.path("project/.azazel").exists());
    assert!(dry.render().contains("would import"), "{}", dry.render());
    assert!(
        dry.summary().ends_with("nothing was written"),
        "{}",
        dry.summary()
    );

    let real = sandbox.migrate(Source::Pi, &everything()).await;
    // But for the conversations, which a dry run does not read, the two say the same.
    for kind in Kind::ALL.into_iter().filter(|kind| *kind != Kind::Chats) {
        for status in [Status::Imported, Status::Skipped, Status::Login, Status::Failed] {
            assert_eq!(
                dry.of(Source::Pi, kind, status),
                real.of(Source::Pi, kind, status),
                "{kind:?} {status:?}"
            );
        }
    }
    assert_eq!(
        dry.of(Source::Pi, Kind::Chats, Status::Imported),
        [
            "0f0f0f0f-0000-4000-8000-000000000001 (/work/app)",
            "0f0f0f0f-0000-4000-8000-000000000002 (/work/app)",
        ]
    );
}

#[tokio::test]
async fn skills_agents_and_commands_with_the_name_of_a_built_in_are_left_out() {
    let sandbox = Sandbox::new("omp");
    let agent = sandbox.path("home/.omp/agent");
    std::fs::create_dir_all(agent.join("skills/code-review")).unwrap();
    std::fs::write(
        agent.join("skills/code-review/SKILL.md"),
        "---\nname: code-review\ndescription: Reviews code\n---\nReview it.\n",
    )
    .unwrap();
    // An agent is known by the name its definition gives, whatever its file is called.
    std::fs::write(
        agent.join("agents/explorer.md"),
        "---\nname: scout\ndescription: Looks around\n---\nLook around.\n",
    )
    .unwrap();
    std::fs::write(agent.join("commands/model.md"), "Pick a model.\n").unwrap();

    let report = sandbox.migrate(Source::Omp, &everything()).await;
    let skipped = |kind| report.of(Source::Omp, kind, Status::Skipped);
    let built_in = |kind| {
        skipped(kind)
            .into_iter()
            .filter(|line| line.ends_with("built-in, azazel has its own"))
            .count()
    };
    assert_eq!(built_in(Kind::Skills), 1, "{}", report.render());
    assert_eq!(built_in(Kind::Agents), 1, "{}", report.render());
    assert_eq!(built_in(Kind::Commands), 1, "{}", report.render());
    let home = sandbox.path("azazel");
    assert!(!home.join("skills/code-review").exists());
    assert!(!home.join("agents/explorer.md").exists());
    assert!(!home.join("commands/model.md").exists());
    // The others come over as before.
    assert!(home.join("agents/auditor.md").is_file());
    assert!(home.join("commands/standup.md").is_file());
}

#[tokio::test]
async fn a_value_azazel_would_refuse_never_reaches_its_configuration() {
    let sandbox = Sandbox::new("pi");
    let home = sandbox.path("azazel");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), "[tui]\ntheme = \"dark\"\n").unwrap();
    let mut found = Found::new(Source::Pi, Path::new("/source"));
    found.settings.push(Setting {
        key: vec!["permissions".to_string(), "mode".to_string()],
        value: toml::Value::String("reckless".to_string()),
        from: "a setting".to_string(),
    });
    found.settings.push(Setting {
        key: vec!["team".to_string(), "max_parallel".to_string()],
        value: toml::Value::Integer(7),
        from: "another".to_string(),
    });
    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    let failed = report.of(Source::Pi, Kind::Settings, Status::Failed);
    assert!(failed[0].contains("unknown mode `reckless`"), "{failed:?}");
    // The file is as it was but for the value that is fine.
    let config = sandbox.config();
    assert_eq!(config.permissions.mode, azazel_core::PermissionMode::Manual);
    assert_eq!(config.team.max_parallel, 7);
    assert_eq!(config.tui.theme, "dark");
}

#[tokio::test]
async fn claude_rules_join_those_that_are_there_and_project_servers_go_to_the_project() {
    let sandbox = Sandbox::new("claude");
    // Claude Code keeps a project's servers under the project's path in its state file.
    let state = sandbox.path("home/.claude.json");
    let text = std::fs::read_to_string(&state).unwrap();
    let project = serde_json::to_string(&sandbox.project()).unwrap();
    std::fs::write(&state, text.replace("\"/work/site\"", &project)).unwrap();
    let home = sandbox.path("azazel");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        "[permissions]\nallow = [\"shell(cargo test:*)\", \"edit(src/**)\"]\n",
    )
    .unwrap();

    let report = sandbox.migrate(Source::Claude, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    let config = sandbox.config();
    let allowed: Vec<String> = config.permissions.allow.iter().map(ToString::to_string).collect();
    assert_eq!(
        allowed[..3],
        ["shell(cargo test:*)", "edit(src/**)", "shell(npm run test:*)"]
    );
    assert_eq!(allowed.iter().filter(|rule| *rule == "edit(src/**)").count(), 1);
    assert_eq!(config.permissions.mode, azazel_core::PermissionMode::AcceptEdits);
    assert_eq!(config.session.retention_days, 45);
    assert_eq!(
        config.providers["anthropic"].api_key_command.as_deref(),
        Some("pass show anthropic")
    );
    #[cfg(feature = "mcp")]
    {
        // `${env:NAME}` is written the way azazel fills it in.
        let servers = sandbox.json("azazel/mcp.json");
        assert_eq!(
            servers["mcpServers"]["search"]["headers"]["X-Key"],
            "${SEARCH_KEY}"
        );
        let ours = sandbox.json("project/.azazel/mcp.json");
        assert_eq!(ours["mcpServers"]["db"]["command"], "npx");
    }
    // Agent definitions azazel can load, in its own words.
    let reviewer = std::fs::read_to_string(home.join("agents/reviewer.md")).unwrap();
    let parsed = azazel_core::agents::parse_def(
        Path::new("reviewer.md"),
        &reviewer,
        azazel_core::agents::DefSource::Home,
    )
    .unwrap();
    assert_eq!(parsed.name, "change-reviewer");
    assert!(parsed.plan_mode);
    assert_eq!(parsed.max_turns, Some(20));
    assert!(
        report
            .of(Source::Claude, Kind::Skills, Status::InPlace)
            .iter()
            .any(|line| line.contains("azazel reads it where it is"))
    );

    // The sub-agent's conversation is the session's agent transcript.
    let sessions = sandbox.sessions("/work/site");
    assert_eq!(
        sessions[0].name.as_deref(),
        Some("imported from Claude Code: Navbar and footer")
    );
    let store = SessionStore::open(&sessions[0].path).unwrap();
    let agents = store.facts().agents;
    assert_eq!(agents.len(), 1);
    assert_eq!(SessionStore::branch_of(&agents[0].transcript).unwrap().len(), 2);
    assert!(
        store
            .entries()
            .iter()
            .any(|entry| matches!(entry.kind, EntryKind::Compaction { .. }))
    );
}

/// The fixture's Hermes home, wherever this system would look for it by default.
fn hermes_env(sandbox: &Sandbox) -> Env {
    let root = sandbox.path("home/.hermes");
    sandbox.env().with_var("HERMES_HOME", &root.to_string_lossy())
}

fn hermes_found(sandbox: &Sandbox) -> Found {
    scan(&hermes_env(sandbox), &sandbox.project(), &[Source::Hermes]).remove(0)
}

/// A `state.db` with a conversation that compaction moved into a second session, a sub-agent
/// of it, and a row that was taken back.
#[cfg(feature = "memory")]
fn hermes_database(root: &Path) {
    let conn = rusqlite::Connection::open(root.join("state.db")).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE sessions (
            id TEXT PRIMARY KEY, source TEXT NOT NULL, model TEXT, model_config TEXT,
            parent_session_id TEXT, started_at REAL NOT NULL, ended_at REAL, end_reason TEXT,
            cwd TEXT, billing_provider TEXT, title TEXT);
        CREATE TABLE messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL,
            content TEXT, tool_call_id TEXT, tool_calls TEXT, tool_name TEXT, timestamp REAL NOT NULL,
            token_count INTEGER, reasoning TEXT, reasoning_content TEXT,
            _compressed_summary INTEGER NOT NULL DEFAULT 0, active INTEGER NOT NULL DEFAULT 1,
            compacted INTEGER NOT NULL DEFAULT 0, message_uid TEXT);

        INSERT INTO sessions VALUES ('first', 'cli', 'example/model', NULL, NULL, 1767225600, 1767225700,
            'compression', '/work/app', 'openrouter', 'Count the files');
        INSERT INTO sessions VALUES ('second', 'cli', 'example/model', NULL, 'first', 1767225700, NULL,
            NULL, '/work/app', 'openrouter', 'Count the files #2');
        INSERT INTO sessions VALUES ('helper', 'subagent', 'example/model', '{"_delegate_from":"second"}',
            'second', 1767225800, NULL, NULL, NULL, NULL, 'look around');
        INSERT INTO sessions VALUES ('empty', 'cli', NULL, NULL, NULL, 1767225900, NULL, NULL, NULL, NULL, NULL);

        INSERT INTO messages (session_id, role, content, timestamp, message_uid, active, compacted)
            VALUES ('first', 'user', 'how many files are there', 1767225601, 'u1', 0, 1);
        INSERT INTO messages (session_id, role, content, tool_calls, timestamp, reasoning, message_uid, active, compacted)
            VALUES ('first', 'assistant', '',
            '[{"id":"call_1","type":"function","function":{"name":"terminal","arguments":"{\"command\":\"ls\"}"}}]',
            1767225602, 'I should list them.', 'a1', 0, 1);
        INSERT INTO messages (session_id, role, content, tool_call_id, timestamp, message_uid, active, compacted)
            VALUES ('first', 'tool', '{"output":"a.txt","exit_code":0,"error":null}', 'call_1', 1767225603, 't1', 0, 1);
        INSERT INTO messages (session_id, role, content, timestamp, active, compacted)
            VALUES ('first', 'user', 'taken back', 1767225604, 0, 0);
        INSERT INTO messages (session_id, role, content, timestamp, _compressed_summary)
            VALUES ('second', 'user', '[CONTEXT COMPACTION — REFERENCE ONLY] One file was listed.', 1767225701, 1);
        INSERT INTO messages (session_id, role, content, timestamp, message_uid)
            VALUES ('second', 'tool', '{"output":"a.txt"}', 1767225702, 't1');
        INSERT INTO messages (session_id, role, content, timestamp)
            VALUES ('second', 'assistant', char(0) || 'json:[{"type":"text","text":"There is one file."}]', 1767225703);
        INSERT INTO messages (session_id, role, content, timestamp)
            VALUES ('helper', 'user', 'look in src', 1767225801);"#,
    )
    .unwrap();
}

#[test]
fn hermes_is_found_in_its_home_and_converted() {
    let sandbox = Sandbox::new("hermes");
    let found = hermes_found(&sandbox);
    assert!(found.problems.is_empty(), "{:?}", found.problems);

    let providers: Vec<&str> = found.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(providers, ["team-gateway", "local-box"]);
    assert_eq!(
        found.roles[0].chain,
        ["team-gateway/big-model:high", "openrouter/example/fallback"]
    );
    let mut keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["deepseek", "local-box", "openrouter", "team-gateway"]);
    let logins: Vec<&str> = found.logins.iter().map(|l| l.provider.as_str()).collect();
    assert_eq!(logins.len(), 2, "{logins:?}");

    let mut files: Vec<String> = found
        .files
        .iter()
        .map(|file| file.to.to_string_lossy().replace('\\', "/"))
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "rules/hermes-project.md",
            "rules/hermes-soul.md",
            "skills/deploy",
            "skills/release-notes"
        ]
    );
    let memories: Vec<&str> = found.memories.iter().map(|m| m.kind).collect();
    assert_eq!(memories, ["fact", "fact", "preference"]);
    assert_eq!(
        setting(&found, "permissions.mode").and_then(toml::Value::as_str),
        Some("auto")
    );
    assert_eq!(found.servers.len(), 2);
    for needle in [
        "quick_commands",
        "approvals.deny",
        "ship with Hermes",
        "scheduled jobs",
        "session files under sessions/",
    ] {
        assert!(lossy(&found, needle), "{needle}: {:?}", found.lossy);
    }
}

#[test]
fn hermes_has_its_home_where_each_system_puts_it() {
    let env = Env::at(Path::new("/h"));
    let default = match cfg!(windows) {
        true => Path::new("/h").join("AppData/Local/hermes"),
        false => Path::new("/h").join(".hermes"),
    };
    assert_eq!(super::hermes::root(&env), default);
    let moved = env.with_var("HERMES_HOME", "~/elsewhere");
    assert_eq!(super::hermes::root(&moved), Path::new("/h").join("elsewhere"));
}

#[cfg(feature = "memory")]
#[tokio::test]
async fn a_hermes_conversation_comes_back_once_with_its_tools_renamed() {
    let sandbox = Sandbox::new("hermes");
    hermes_database(&sandbox.path("home/.hermes"));
    let found = hermes_found(&sandbox);
    assert_eq!(found.chats.len(), 1, "{:?}", found.chats);
    assert_eq!(found.chats[0].id, "second");
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    let spoken = spoken(&chat.turns);
    assert_eq!(spoken.len(), 5, "{spoken:?}");
    assert!(spoken[1].contains("<call terminal>"), "{spoken:?}");
    assert!(spoken[3].starts_with("compaction keeping 1:"), "{spoken:?}");
    assert_eq!(chat.agents.len(), 1);
    assert!(!sandbox.path("home/.hermes/state.db-wal").exists());

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let sessions = sandbox.sessions("/work/app");
    assert_eq!(sessions.len(), 1);
    let text = std::fs::read_to_string(&sessions[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");
    assert!(!text.contains("taken back"), "{text}");

    let again = migrate(&sandbox.paths(), &[hermes_found(&sandbox)], &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[test]
fn a_broken_hermes_config_does_not_stop_the_rest() {
    let sandbox = Sandbox::new("hermes");
    std::fs::write(sandbox.path("home/.hermes/config.yaml"), "model: [unclosed").unwrap();
    let found = hermes_found(&sandbox);
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
    assert!(!found.keys.is_empty() && !found.memories.is_empty());
}

fn opencode_found(sandbox: &Sandbox) -> Found {
    scan(&sandbox.env(), &sandbox.project(), &[Source::Opencode]).remove(0)
}

#[test]
fn opencode_is_found_in_its_two_directories_and_converted() {
    let sandbox = Sandbox::new("opencode");
    let found = opencode_found(&sandbox);
    assert!(found.problems.is_empty(), "{:?}", found.problems);

    assert_eq!(found.providers.len(), 1, "{:?}", found.providers);
    assert_eq!(found.providers[0].models[0].0, "big-model");
    assert_eq!(found.roles[0].chain, ["team-gateway/big-model:high"]);
    assert_eq!(found.roles[1].name, "smol");
    let mut keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["anthropic", "openrouter"]);
    assert_eq!(found.logins.len(), 1);

    let mut files: Vec<String> = found
        .files
        .iter()
        .map(|file| file.to.to_string_lossy().replace('\\', "/"))
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "agents/reviewer.md",
            "commands/changes.md",
            "commands/deploy.md",
            "commands/explain.md",
            "rules/opencode-agents.md",
            "rules/opencode-style.md",
            "skills/release-notes"
        ]
    );
    // Everything is allowed but `rm`, which `auto` would not keep.
    assert!(setting(&found, "permissions.mode").is_none());
    let notes = &found.servers[..];
    assert_eq!(notes.len(), 3, "{notes:?}");
    let local = notes.iter().find(|s| s.name == "notes").unwrap();
    assert_eq!(local.entry["env"]["TOKEN"], "${NOTES_TOKEN}");
    assert_eq!(local.timeout, Some(30));
    for needle in [
        "built-in agent",
        "permission rules",
        "theme",
        "docs/*.md",
        "the project's model",
    ] {
        assert!(lossy(&found, needle), "{needle}: {:?}", found.lossy);
    }
}

#[tokio::test]
async fn opencode_json_files_become_a_session_once() {
    let sandbox = Sandbox::new("opencode");
    let found = opencode_found(&sandbox);
    assert_eq!(found.chats.len(), 1, "{:?}", found.chats);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(spoken(&chat.turns).len(), 3, "{:?}", spoken(&chat.turns));

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let sessions = sandbox.sessions("/work/old");
    let text = std::fs::read_to_string(&sessions[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");

    let again = migrate(&sandbox.paths(), &[opencode_found(&sandbox)], &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

/// A database holding one session in the older tables, with a sub-agent, and one in the newer
/// ones, beside the table of credentials.
#[cfg(feature = "memory")]
fn opencode_database(data: &Path) {
    let conn = rusqlite::Connection::open(data.join("opencode.db")).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
            revert TEXT, time_created INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);
        CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
            revert TEXT, time_created INTEGER);
        CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, data TEXT);
        CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, data TEXT);
        CREATE TABLE credential (id TEXT, integration_id TEXT, value TEXT);

        INSERT INTO credential VALUES ('c1', 'deepseek', '{"type":"key","key":"test-key-deepseek"}');

        INSERT INTO session VALUES ('ses_a', NULL, '/work/a', 'New session - 2026-01-01T00:00:00.000Z',
            '{"messageID":"msg_9"}', 1767225600000);
        INSERT INTO session VALUES ('ses_sub', 'ses_a', '/work/a', 'look around (@general subagent)', NULL, 1767225601000);
        INSERT INTO message VALUES ('msg_1', 'ses_a', 1, '{"role":"user","time":{"created":1767225601000}}');
        INSERT INTO part VALUES ('prt_1', 'msg_1', 'ses_a', '{"type":"text","text":"count the files"}');
        INSERT INTO message VALUES ('msg_2', 'ses_a', 2, '{"role":"assistant","providerID":"anthropic","modelID":"m"}');
        INSERT INTO part VALUES ('prt_2', 'msg_2', 'ses_a',
            '{"type":"tool","callID":"call_1","tool":"task","state":{"status":"error","input":{},"error":"no"}}');
        INSERT INTO message VALUES ('msg_3', 'ses_a', 3, '{"role":"user"}');
        INSERT INTO part VALUES ('prt_3', 'msg_3', 'ses_a', '{"type":"compaction","auto":true,"tail_start_id":"msg_2"}');
        INSERT INTO message VALUES ('msg_4', 'ses_a', 4, '{"role":"assistant","summary":true}');
        INSERT INTO part VALUES ('prt_4', 'msg_4', 'ses_a', '{"type":"text","text":"Counting was asked for."}');
        INSERT INTO message VALUES ('msg_9', 'ses_a', 9, '{"role":"user"}');
        INSERT INTO part VALUES ('prt_9', 'msg_9', 'ses_a', '{"type":"text","text":"taken back"}');
        INSERT INTO message VALUES ('msg_s', 'ses_sub', 1, '{"role":"user"}');
        INSERT INTO part VALUES ('prt_s', 'msg_s', 'ses_sub', '{"type":"text","text":"look in src"}');

        INSERT INTO session_v2 VALUES ('ses_b', NULL, '/work/b', 'Read it', NULL, 1767225700000);
        INSERT INTO session_message VALUES ('m1', 'ses_b', 'user', 1, '{"text":"read a.txt","time":{"created":1767225701000}}');
        INSERT INTO session_message VALUES ('m2', 'ses_b', 'assistant', 2,
            '{"model":{"providerID":"anthropic","id":"m"},"content":[],"time":{"created":1767225702000}}');
        INSERT INTO session_part VALUES ('m2', 'ses_b', 0,
            '{"type":"tool","id":"call_2","name":"bash","state":{"status":"completed","input":{"command":"cat a.txt"},"content":[{"type":"text","text":"hello"}]}}');
        INSERT INTO session_part VALUES ('m2', 'ses_b', 1, '{"type":"text","text":"It says hello."}');"#,
    )
    .unwrap();
}

#[cfg(feature = "memory")]
#[tokio::test]
async fn opencode_database_sessions_of_both_generations_come_back() {
    let sandbox = Sandbox::new("opencode");
    let data = sandbox.path("home/.local/share/opencode");
    opencode_database(&data);
    let found = opencode_found(&sandbox);
    let ids: Vec<&str> = found.chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["ses_b", "ses_a"], "the database replaces the JSON files");
    assert!(found.keys.iter().any(|k| k.provider == "deepseek"));
    assert!(!data.join("opencode.db-wal").exists());

    let newer = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(spoken(&newer.turns).len(), 3, "{:?}", spoken(&newer.turns));
    let older = read_chat(&found, &found.chats[1]).unwrap();
    assert_eq!(older.title.as_deref(), Some("count the files"));
    let said = spoken(&older.turns);
    assert!(
        said.last().unwrap().starts_with("compaction keeping 2:"),
        "{said:?}"
    );
    assert_eq!(older.agents.len(), 1);

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let text = std::fs::read_to_string(&sandbox.sessions("/work/b")[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");
}

#[test]
fn a_broken_opencode_file_does_not_stop_the_rest() {
    let sandbox = Sandbox::new("opencode");
    std::fs::write(sandbox.path("home/.config/opencode/opencode.jsonc"), "{ unclosed").unwrap();
    let found = opencode_found(&sandbox);
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
    assert!(!found.keys.is_empty() && !found.files.is_empty() && !found.chats.is_empty());
}

#[test]
fn continue_is_found_in_its_directory_and_converted() {
    let sandbox = Sandbox::new("continue");
    let found = sandbox.found(Source::Continue);
    // The one session id that would lead out of the directory.
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);

    assert_eq!(found.roles[0].chain, ["anthropic/claude-example"]);
    let providers: Vec<&str> = found.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(providers, ["continue-openai"]);
    assert_eq!(
        found.providers[0].settings.base_url.as_deref(),
        Some("https://gateway.example/v1")
    );
    let mut keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["anthropic", "continue-openai", "openrouter"]);
    let mut servers: Vec<&str> = found.servers.iter().map(|s| s.name.as_str()).collect();
    servers.sort_unstable();
    assert_eq!(servers, ["docs", "files", "tickets"]);
    let files = found.servers.iter().find(|s| s.name == "files").unwrap();
    assert_eq!(files.entry["args"][1], "${FILES_ROOT}");

    assert!(text_of(&found, "commands/commit.md").contains("$ARGUMENTS"));
    assert!(text_of(&found, "commands/explain-code.md").contains("Explain $ARGUMENTS"));
    file_to(&found, "commands/review.md");
    file_to(&found, "commands/fix.md");
    assert!(text_of(&found, "rules/continue/rule-1.md").contains("always: true"));
    assert!(text_of(&found, "rules/continue/rust-style.md").contains("**/*.rs"));
    file_to(&found, "rules/continue/tone.md");
    file_to(&found, "rules/continue/api.md");
    file_to(&found, "rules/continuerules.md");
    file_to(&found, "skills/deploy");
    assert!(lossy(&found, "not agents"));
    assert!(lossy(&found, "from Continue's hub"));
    assert!(lossy(&found, "permissions.yaml"));
    assert!(lossy(&found, "FILES_ROOT"));
    assert_eq!(found.chats.len(), 1, "{:?}", found.chats);
    assert_eq!(found.chats[0].cwd.as_deref(), Some(Path::new("/work/my app")));
}

#[tokio::test]
async fn a_continue_conversation_comes_back_once_through_its_compaction() {
    let sandbox = Sandbox::new("continue");
    let found = sandbox.found(Source::Continue);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    let spoken = spoken(&chat.turns);
    assert_eq!(spoken.len(), 9, "{spoken:?}");
    assert!(spoken[1].contains("<call run_terminal_command>"), "{spoken:?}");
    assert!(spoken[4].starts_with("compaction keeping 0:"), "{spoken:?}");
    assert!(spoken[7].contains("hello"), "{spoken:?}");

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    // The session id that leads out of the directory.
    assert_eq!(report.count(Status::Failed), 1, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let sessions = sandbox.sessions("/work/my app");
    assert_eq!(sessions.len(), 1);
    let text = std::fs::read_to_string(&sessions[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");
    assert!(text.contains(r#""name":"read""#), "{text}");

    let again = sandbox.migrate(Source::Continue, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[test]
fn continue_reads_the_older_json_and_a_broken_file_does_not_stop_the_rest() {
    let sandbox = Sandbox::new("continue");
    let home = sandbox.path("home/.continue");
    std::fs::remove_file(home.join("config.yaml")).unwrap();
    std::fs::write(
        home.join("config.json"),
        r#"{ // comments are allowed
            "models": [{ "title": "Local", "provider": "ollama", "model": "qwen" }],
            "customCommands": [{ "name": "tidy", "prompt": "Tidy up" }], }"#,
    )
    .unwrap();
    std::fs::write(home.join("sessions/sessions.json"), "[{").unwrap();
    let found = sandbox.found(Source::Continue);
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
    assert_eq!(found.roles[0].chain, ["ollama/qwen"]);
    file_to(&found, "commands/tidy.md");
    file_to(&found, "rules/continue/tone.md");
}

/// Crush's fixture with its data directory where this system keeps it.
fn crush_sandbox() -> Sandbox {
    let sandbox = Sandbox::new("crush");
    if cfg!(windows) {
        std::fs::create_dir_all(sandbox.path("home/AppData/Local")).unwrap();
        std::fs::rename(
            sandbox.path("home/.local/share/crush"),
            sandbox.path("home/AppData/Local/crush"),
        )
        .unwrap();
    }
    sandbox
}

fn crush_data(sandbox: &Sandbox) -> PathBuf {
    sandbox.path(match cfg!(windows) {
        true => "home/AppData/Local/crush",
        false => "home/.local/share/crush",
    })
}

/// A project Crush lists, with a database in its default data directory. A first summary is
/// written over by a second that kept the answer before it, and one sub-agent ran.
fn crush_database(sandbox: &Sandbox) {
    let project = sandbox.project();
    std::fs::create_dir_all(project.join(".crush")).unwrap();
    std::fs::write(
        crush_data(sandbox).join("projects.json"),
        serde_json::json!({ "projects": [{ "path": project, "data_dir": project.join(".crush") }] })
            .to_string(),
    )
    .unwrap();
    let conn = rusqlite::Connection::open(project.join(".crush/crush.db")).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL,
            created_at INTEGER NOT NULL, summary_message_id TEXT, summary_cut_message_id TEXT);
        CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL,
            parts TEXT NOT NULL, model TEXT, provider TEXT, created_at INTEGER NOT NULL,
            is_summary_message INTEGER NOT NULL DEFAULT 0);

        INSERT INTO sessions VALUES ('main', NULL, 'Count the files', 1767225600, 's2', 'm2');
        INSERT INTO sessions VALUES ('title-main', 'main', 'Generate a title', 1767225600, NULL, NULL);
        INSERT INTO sessions VALUES ('m1$$c1', 'main', 'look around', 1767225601, NULL, NULL);

        INSERT INTO messages VALUES ('m1', 'main', 'user',
            '[{"type":"text","data":{"text":"how many files"}}]', NULL, NULL, 1767225601, 0);
        INSERT INTO messages VALUES ('s1', 'main', 'assistant',
            '[{"type":"text","data":{"text":"an old summary"}}]', NULL, NULL, 1767225601, 1);
        INSERT INTO messages VALUES ('m2', 'main', 'assistant',
            '[{"type":"reasoning","data":{"thinking":"List them."}},
              {"type":"tool_call","data":{"id":"c1","name":"bash","input":"{\"command\":\"ls\"}"}},
              {"type":"finish","data":{"reason":"tool_use"}}]', 'claude-example', 'anthropic', 1767225602, 0);
        INSERT INTO messages VALUES ('m3', 'main', 'tool',
            '[{"type":"tool_result","data":{"tool_call_id":"c1","content":"a.txt"}}]', NULL, NULL, 1767225603, 0);
        INSERT INTO messages VALUES ('s2', 'main', 'assistant',
            '[{"type":"text","data":{"text":"There is one file."}}]', NULL, NULL, 1767225604, 1);
        INSERT INTO messages VALUES ('m4', 'main', 'user',
            '[{"type":"text","data":{"text":"read it"}}]', NULL, NULL, 1767225605, 0);
        INSERT INTO messages VALUES ('m5', 'main', 'assistant',
            '[{"type":"tool_call","data":{"id":"c2","name":"view","input":"{\"file_path\":\"a.txt\"}"}}]',
            'claude-example', 'anthropic', 1767225606, 0);
        INSERT INTO messages VALUES ('broken', 'main', 'user', '[{', NULL, NULL, 1767225607, 0);

        INSERT INTO messages VALUES ('h1', 'm1$$c1', 'user',
            '[{"type":"text","data":{"text":"look around"}}]', NULL, NULL, 1767225602, 0);
        "#,
    )
    .unwrap();
}

#[test]
fn crush_is_found_in_its_directories_and_converted() {
    let sandbox = crush_sandbox();
    crush_database(&sandbox);
    let found = sandbox.found(Source::Crush);
    assert!(found.problems.is_empty(), "{:?}", found.problems);

    let roles: Vec<(&str, &str)> = found
        .roles
        .iter()
        .map(|role| (role.name.as_str(), role.chain[0].as_str()))
        .collect();
    assert_eq!(
        roles,
        [
            ("default", "anthropic/claude-example:high"),
            ("smol", "team/small-model")
        ]
    );
    let team = found.providers.iter().find(|p| p.id == "team").unwrap();
    assert_eq!(
        team.settings.base_url.as_deref(),
        Some("https://gateway.example/v1")
    );
    let openrouter = found.providers.iter().find(|p| p.id == "openrouter").unwrap();
    assert_eq!(
        openrouter.settings.api_key_env.as_deref(),
        Some("OPENROUTER_API_KEY")
    );
    // The access token of a sign-in is not taken for a key.
    let keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    assert_eq!(keys, ["team"]);
    assert_eq!(found.logins[0].provider, "anthropic");

    let files = found.servers.iter().find(|s| s.name == "files").unwrap();
    assert_eq!(files.entry["args"][1], "${FILES_ROOT}");
    assert_eq!(files.timeout, Some(30));
    let docs = found.servers.iter().find(|s| s.name == "docs").unwrap();
    assert!(docs.entry.get("headers").is_none());
    assert!(found.servers.iter().any(|s| s.name == "tickets"));

    assert_eq!(
        strings(setting(&found, "permissions.allow").unwrap()),
        ["read", "glob", "edit"]
    );
    // A crushrc can block commands, so the mode that asks nothing is not carried over.
    assert!(setting(&found, "permissions.mode").is_none());
    assert!(lossy(&found, "crushrc"));
    assert!(lossy(&found, "mcp_docs_search"));
    assert!(lossy(&found, "options.debug"));

    assert!(text_of(&found, "commands/triage.md").contains("Triage issue $1 in $2 ($1)."));
    assert!(text_of(&found, "commands/git/commit.md").contains("message $ARGUMENTS"));
    file_to(&found, "commands/check.md");
    file_to(&found, "skills/release");
    file_to(&found, "rules/crush-crush.md");
    file_to(&found, "rules/crush-agents.md");
    file_to(&found, "rules/crush-conventions.md");
    assert!(found.in_place.iter().any(|item| item.path.ends_with("AGENTS.md")));
    assert_eq!(found.chats.len(), 1, "{:?}", found.chats);
    assert_eq!(found.chats[0].cwd.as_deref(), Some(sandbox.project().as_path()));
}

#[tokio::test]
async fn a_crush_conversation_comes_back_once_with_its_last_compaction() {
    let sandbox = crush_sandbox();
    crush_database(&sandbox);
    let found = sandbox.found(Source::Crush);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    let spoken = spoken(&chat.turns);
    assert!(
        spoken.iter().all(|line| !line.contains("an old summary")),
        "{spoken:?}"
    );
    // The answer and its result were kept in front of the summary.
    assert!(
        spoken[3].starts_with("compaction keeping 2: There is one file."),
        "{spoken:?}"
    );
    assert_eq!(chat.agents.len(), 1);
    assert_eq!(chat.dropped.len(), 1, "{:?}", chat.dropped);

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let project = sandbox.project();
    let sessions = sandbox.sessions(&project.to_string_lossy());
    assert_eq!(sessions.len(), 1);
    let text = std::fs::read_to_string(&sessions[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");
    assert!(text.contains(r#""name":"read""#), "{text}");

    let again = sandbox.migrate(Source::Crush, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[test]
fn a_broken_crush_file_or_database_does_not_stop_the_rest() {
    let sandbox = crush_sandbox();
    std::fs::write(sandbox.path("home/.config/crush/crush.json"), "{").unwrap();
    std::fs::create_dir_all(sandbox.path("project/.crush")).unwrap();
    std::fs::write(sandbox.path("project/.crush/crush.db"), "not a database").unwrap();
    let found = sandbox.found(Source::Crush);
    assert_eq!(found.problems.len(), 2, "{:?}", found.problems);
    file_to(&found, "commands/check.md");
    assert!(found.servers.iter().any(|s| s.name == "tickets"));
}

/// Goose's fixture with its configuration directory where this system keeps it.
fn goose_sandbox() -> Sandbox {
    let sandbox = Sandbox::new("goose");
    if cfg!(windows) {
        std::fs::create_dir_all(sandbox.path("home/AppData/Roaming/Block/goose")).unwrap();
        std::fs::rename(
            sandbox.path("home/.config/goose"),
            sandbox.path("home/AppData/Roaming/Block/goose/config"),
        )
        .unwrap();
    }
    sandbox
}

fn goose_dir(sandbox: &Sandbox, which: &str) -> PathBuf {
    sandbox.path(&match (cfg!(windows), which) {
        (true, _) => format!("home/AppData/Roaming/Block/goose/{which}"),
        (false, "config") => "home/.config/goose".to_string(),
        (false, _) => "home/.local/share/goose".to_string(),
    })
}

/// One compacted conversation with a sub-agent, beside a hidden and a scheduled session.
fn goose_database(sandbox: &Sandbox) {
    let dir = goose_dir(sandbox, "data").join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let conn = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT, description TEXT,
            session_type TEXT, working_dir TEXT, created_at TIMESTAMP, provider_name TEXT,
            model_config_json TEXT, parent_session_id TEXT);
        CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT,
            content_json TEXT, created_timestamp INTEGER, metadata_json TEXT);

        INSERT INTO sessions VALUES ('main', 'Count the files', '', 'user', '/work/app',
            '2026-01-01 10:00:00', 'custom_team', '{"model_name":"big-model"}', NULL);
        INSERT INTO sessions VALUES ('sub', 'look around', '', 'sub_agent', '/work/app',
            '2026-01-01 10:00:01', NULL, NULL, 'main');
        INSERT INTO sessions VALUES ('quiet', 'title', '', 'hidden', '/work/app',
            '2026-01-01 10:00:00', NULL, NULL, NULL);
        INSERT INTO sessions VALUES ('cron', 'nightly', '', 'scheduled', '/work/app',
            '2026-01-01 10:00:00', NULL, NULL, NULL);

        INSERT INTO messages (session_id, role, content_json, created_timestamp, metadata_json) VALUES
        ('main', 'user', '[{"type":"text","text":"how many files"}]', 1767225601,
            '{"userVisible":true,"agentVisible":false}'),
        ('main', 'assistant', '[{"type":"thinking","thinking":"List them.","signature":""},
            {"type":"toolRequest","id":"c1","toolCall":{"status":"success",
             "value":{"name":"developer__shell","arguments":{"command":"ls"}}}}]', 1767225602,
            '{"userVisible":true,"agentVisible":false}'),
        ('main', 'user', '[{"type":"toolResponse","id":"c1","toolResult":{"status":"success",
             "value":{"content":[{"type":"text","text":"a.txt"}],"isError":false}}}]', 1767225603,
            '{"userVisible":true,"agentVisible":false}'),
        ('main', 'user', '[{"type":"text","text":"There is one file."}]', 1767225604,
            '{"userVisible":false,"agentVisible":true,"compactionSummary":true}'),
        ('main', 'assistant', '[{"type":"text","text":"Your context was compacted. Go on."}]',
            1767225604, '{"userVisible":false,"agentVisible":true}'),
        ('main', 'user', '[{"type":"text","text":"read it"}]', 1767225605,
            '{"userVisible":true,"agentVisible":true}'),
        ('main', 'assistant', '[{"type":"toolRequest","id":"c2","toolCall":{"status":"success",
             "value":{"name":"tree","arguments":{"path":"."}}}}]', 1767225606,
            '{"userVisible":true,"agentVisible":true}'),
        ('main', 'user', '[{"type":"toolResponse","id":"c2","toolResult":{"status":"error",
             "error":"no such directory"}}]', 1767225607, '{"userVisible":true,"agentVisible":true}'),
        ('main', 'user', '[{', 1767225608, NULL),
        ('sub', 'user', '[{"type":"text","text":"look around"}]', 1767225602, NULL);
        "#,
    )
    .unwrap();
}

#[test]
fn goose_is_found_in_its_directories_and_converted() {
    let sandbox = goose_sandbox();
    goose_database(&sandbox);
    let found = sandbox.found(Source::Goose);
    assert!(found.problems.is_empty(), "{:?}", found.problems);

    assert_eq!(found.roles[0].chain, ["custom_team/big-model"]);
    let team = found.providers.iter().find(|p| p.id == "custom_team").unwrap();
    assert_eq!(
        team.settings.base_url.as_deref(),
        Some("https://gateway.example/v1")
    );
    let ollama = found.providers.iter().find(|p| p.id == "ollama").unwrap();
    assert_eq!(
        ollama.settings.base_url.as_deref(),
        Some("http://localhost:11434/v1")
    );
    let mut keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["anthropic", "custom_team"]);

    let mut servers: Vec<&str> = found.servers.iter().map(|s| s.name.as_str()).collect();
    servers.sort_unstable();
    assert_eq!(servers, ["docs", "files"]);
    let files = found.servers.iter().find(|s| s.name == "files").unwrap();
    assert_eq!(files.entry["env"]["FILES_SECRET"], "${FILES_SECRET}");
    assert_eq!(files.timeout, Some(120));
    let docs = found.servers.iter().find(|s| s.name == "docs").unwrap();
    assert_eq!(docs.entry["disabled"], true);

    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    assert!(text_of(&found, "commands/explain.md").contains("Explain $ARGUMENTS simply."));
    assert!(lossy(&found, "sub_recipes"));
    assert!(lossy(&found, "scheduled"));
    file_to(&found, "skills/release");
    file_to(&found, "agents/reviewer.md");
    file_to(&found, "rules/goose-hints.md");
    let memories: Vec<&str> = found.memories.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        memories,
        [
            "workflow: Build with cargo.",
            "workflow: Tests run on Linux.",
            "layout: Handlers are in src/handlers.",
        ]
    );
    assert_eq!(found.chats.len(), 1, "{:?}", found.chats);
}

#[tokio::test]
async fn a_goose_conversation_comes_back_once_through_its_compaction() {
    let sandbox = goose_sandbox();
    goose_database(&sandbox);
    let found = sandbox.found(Source::Goose);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    let spoken = spoken(&chat.turns);
    // What was compacted away stays in front; what only the model saw does not show.
    assert_eq!(spoken.len(), 7, "{spoken:?}");
    assert!(
        spoken[3].starts_with("compaction keeping 0: There is one file."),
        "{spoken:?}"
    );
    assert!(spoken[6].contains("no such directory"), "{spoken:?}");
    assert_eq!(chat.agents.len(), 1);
    assert_eq!(chat.dropped.len(), 1, "{:?}", chat.dropped);

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let sessions = sandbox.sessions("/work/app");
    assert_eq!(sessions.len(), 1);
    let text = std::fs::read_to_string(&sessions[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");
    assert!(text.contains(r#""name":"glob""#), "{text}");

    let again = sandbox.migrate(Source::Goose, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[test]
fn older_goose_sessions_are_read_and_broken_files_do_not_stop_the_rest() {
    let sandbox = goose_sandbox();
    let secrets = goose_dir(&sandbox, "config").join("secrets.yaml");
    std::fs::write(secrets, "A: [test-key-goose-broken").unwrap();
    let dir = goose_dir(&sandbox, "data").join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("20240101_120000.jsonl"),
        concat!(
            r#"{"description":"Old one","working_dir":"/work/app"}"#,
            "\n",
            r#"{"role":"user","created":1704110400,"content":[{"type":"text","text":"hello"}]}"#,
            "\n{\n",
        ),
    )
    .unwrap();
    std::fs::write(dir.join("bad.jsonl"), "nonsense\n").unwrap();
    let found = sandbox.found(Source::Goose);
    assert_eq!(found.problems.len(), 2, "{:?}", found.problems);
    let shown = format!("{:?}", found.problems);
    assert!(!shown.contains("test-key-"), "{shown}");
    file_to(&found, "rules/goose-hints.md");
    assert_eq!(found.chats.len(), 1);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(spoken(&chat.turns).len(), 1);
    assert_eq!(chat.dropped.len(), 1);
}

/// Writes `config` as the user's own OpenCode configuration and reads it all again.
fn opencode_with(sandbox: &Sandbox, config: &str) -> Found {
    std::fs::write(sandbox.path("home/.config/opencode/opencode.jsonc"), config).unwrap();
    opencode_found(sandbox)
}

fn imported_agent<'a>(found: &'a Found, name: &str) -> Option<&'a str> {
    let file = format!("{name}.md");
    let item = found.files.iter().find(|item| item.to.ends_with(&file))?;
    match &item.body {
        Body::Text(text) => Some(text),
        _ => None,
    }
}

#[test]
fn an_opencode_agent_never_gets_more_tools_than_it_had() {
    let sandbox = Sandbox::new("opencode");
    let found = opencode_with(
        &sandbox,
        r#"{ "agent": {
            "reader": { "prompt": "Read.", "tools": { "*": false, "read": true } },
            "searcher": { "prompt": "Search.", "permission": { "*": "deny", "grep": "allow", "read": { "*": "allow", "*.env": "deny" } } },
            "mute": { "prompt": "Nothing.", "permission": "deny" },
            "careful": { "prompt": "Look.", "permission": { "bash": "deny" } },
            "picky": { "prompt": "No trackers.", "tools": { "tracker_*": false } }
        } }"#,
    );
    let reader = imported_agent(&found, "reader").unwrap();
    assert!(reader.contains("tools:") && reader.contains("read"), "{reader}");
    assert!(!reader.contains("shell") && !reader.contains("edit"), "{reader}");
    let searcher = imported_agent(&found, "searcher").unwrap();
    assert!(
        searcher.contains("grep") && !searcher.contains("read\n"),
        "{searcher}"
    );
    let careful = imported_agent(&found, "careful").unwrap();
    for tool in ["disallowed-tools", "shell", "eval", "pty"] {
        assert!(careful.contains(tool), "{tool}: {careful}");
    }
    for left_out in ["mute", "picky"] {
        assert!(imported_agent(&found, left_out).is_none(), "{left_out}");
        assert!(
            lossy(&found, &format!("agent {left_out}: left out")),
            "{:?}",
            found.lossy
        );
    }
}

#[test]
fn a_rule_that_denies_keeps_opencodes_allow_from_becoming_auto() {
    let sandbox = Sandbox::new("opencode");
    for config in [
        r#"{ "permission": { "*": "allow", "bash": "deny" } }"#,
        r#"{ "permission": { "*": "allow", "bash": { "rm *": "ask" } } }"#,
    ] {
        let found = opencode_with(&sandbox, config);
        assert!(setting(&found, "permissions.mode").is_none(), "{config}");
    }
    let found = opencode_with(&sandbox, r#"{ "permission": "allow" }"#);
    assert_eq!(
        setting(&found, "permissions.mode").and_then(toml::Value::as_str),
        Some("auto")
    );
}

#[test]
fn opencode_names_and_paths_stay_where_they_belong() {
    let sandbox = Sandbox::new("opencode");
    std::fs::write(sandbox.path("outside.md"), "Not the project's.\n").unwrap();
    std::fs::write(
        sandbox.project().join("opencode.json"),
        r#"{ "command": { "../x": { "template": "t" }, "mine": { "template": "t" } },
             "agent": { "../x": { "prompt": "p" } },
             "instructions": ["../outside.md"], "theme": "dark", "unheard_of": 1 }"#,
    )
    .unwrap();
    let found = opencode_found(&sandbox);
    assert!(
        found.files.iter().all(|f| !f.to.to_string_lossy().contains("..")),
        "{:?}",
        found.files
    );
    assert!(imported_agent(&found, "outside").is_none());
    assert!(!found.files.iter().any(|f| f.from.ends_with("outside.md")));
    let mine = found.files.iter().find(|f| f.to.ends_with("mine.md")).unwrap();
    assert_eq!(mine.from, sandbox.project().join("opencode.json"));
    for needle in [
        "command `../x`",
        "agent `../x`",
        "../outside.md",
        "theme, unheard_of",
    ] {
        assert!(lossy(&found, needle), "{needle}: {:?}", found.lossy);
    }
}

#[cfg(feature = "memory")]
#[test]
fn opencode_sessions_that_go_wrong_do_not_hide_the_others() {
    let sandbox = Sandbox::new("opencode");
    let data = sandbox.path("home/.local/share/opencode");
    let conn = rusqlite::Connection::open(data.join("opencode.db")).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
            revert TEXT, time_created INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);
        INSERT INTO session VALUES ('top', NULL, NULL, 'Top', '{"messageID":"m2","partID":"p"}', 1);
        INSERT INTO session VALUES ('one', 'two', NULL, 'One', NULL, 2);
        INSERT INTO session VALUES ('two', 'one', NULL, 'Two', NULL, 3);
        INSERT INTO session VALUES ('child', 'top', NULL, 'Child', NULL, 4);
        INSERT INTO session VALUES ('back', 'child', NULL, 'Back', NULL, 5);
        INSERT INTO session VALUES ('bad', NULL, NULL, x'ff00', NULL, 'soon');
        INSERT INTO message VALUES ('m1', 'top', 1, '{"role":"user"}');
        INSERT INTO part VALUES ('p1', 'm1', 'top', '{"type":"text","text":"kept"}');
        INSERT INTO message VALUES ('m2', 'top', 2, '{"role":"user"}');
        INSERT INTO part VALUES ('p2', 'm2', 'top', '{"type":"text","text":"reverted"}');"#,
    )
    .unwrap();
    drop(conn);
    let found = opencode_found(&sandbox);
    let ids: Vec<&str> = found.chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["top"]);
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(spoken(&chat.turns), ["user: kept"]);
    assert!(
        chat.dropped.iter().any(|d| d.contains("partly reverted")),
        "{:?}",
        chat.dropped
    );
}

#[cfg(feature = "memory")]
#[test]
fn a_hermes_branch_or_delegation_that_was_compacted_stays_one_conversation() {
    let sandbox = Sandbox::new("hermes");
    hermes_database(&sandbox.path("home/.hermes"));
    let conn = rusqlite::Connection::open(sandbox.path("home/.hermes/state.db")).unwrap();
    // A continuation inherits the marker of the session it continues.
    conn.execute_batch(
        r#"UPDATE sessions SET end_reason = 'compression' WHERE id IN ('second', 'helper');
        INSERT INTO sessions VALUES ('branch', 'cli', NULL, '{"_branched_from":"second"}', 'second',
            1767226000, NULL, 'compression', NULL, NULL, 'Branch');
        INSERT INTO sessions VALUES ('branch2', 'cli', NULL, '{"_branched_from":"second"}', 'branch',
            1767226100, NULL, NULL, NULL, NULL, 'Branch #2');
        INSERT INTO sessions VALUES ('helper2', 'subagent', NULL, '{"_delegate_from":"second"}', 'helper',
            1767226200, NULL, NULL, NULL, NULL, 'look around #2');
        INSERT INTO messages (session_id, role, content, timestamp) VALUES ('branch', 'user', 'another way', 1767226001);
        INSERT INTO messages (session_id, role, content, timestamp) VALUES ('branch2', 'user', 'and on', 1767226101);
        INSERT INTO messages (session_id, role, content, timestamp) VALUES ('helper2', 'user', 'and more', 1767226201);"#,
    )
    .unwrap();
    drop(conn);
    let found = hermes_found(&sandbox);
    let ids: Vec<&str> = found.chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["second", "branch2"]);
    let branch = read_chat(&found, &found.chats[1]).unwrap();
    assert_eq!(spoken(&branch.turns), ["user: another way", "user: and on"]);
    let main = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(main.agents.len(), 1);
    assert_eq!(
        spoken(&main.agents[0].1.turns),
        ["user: look in src", "user: and more"]
    );
}

#[test]
fn each_hermes_endpoint_keeps_its_own_provider_and_the_rest_is_named() {
    let sandbox = Sandbox::new("hermes");
    std::fs::write(
        sandbox.path("home/.hermes/config.yaml"),
        r#"model: { provider: custom, base_url: "http://one.example/v1", default: a }
fallback_providers:
  - { provider: custom, base_url: "http://two.example/v1", model: b }
  - { provider: custom, base_url: "http://one.example/v1", model: c }
skills: { external_dirs: ["relative/skills"] }
mcp_servers:
  odd: just-a-string
  auth: { url: "https://x.example/mcp", auth: oauth, sampling: { enabled: true } }
terminal: { backend: local }
"#,
    )
    .unwrap();
    let found = hermes_found(&sandbox);
    let providers: Vec<&str> = found.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(providers, ["hermes-custom", "hermes-custom-2"]);
    assert_eq!(
        found.roles[0].chain,
        ["hermes-custom/a", "hermes-custom-2/b", "hermes-custom/c"]
    );
    assert_eq!(found.servers.len(), 1);
    let entry = &found.servers[0].entry;
    assert!(
        entry.get("auth").is_none() && entry.get("sampling").is_none(),
        "{entry}"
    );
    for needle in ["server odd", "relative/skills", "not carried over: terminal"] {
        assert!(lossy(&found, needle), "{needle}: {:?}", found.lossy);
    }
}

/// The chat in `lines`, read by `source` from a file of the sandbox.
fn chat_of(source: Source, sandbox: &Sandbox, file: &str, lines: &[String]) -> Chat {
    let file = sandbox.path(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, lines.join("\n")).unwrap();
    let found = sandbox.found(source);
    let reference = ChatRef {
        id: "made".to_string(),
        cwd: None,
        title: None,
        file,
    };
    read_chat(&found, &reference).unwrap()
}

/// Qwen Code records, each the child of the one before it.
fn qwen_records(records: &[serde_json::Value]) -> Vec<String> {
    let mut parent = serde_json::Value::Null;
    records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let mut record = record.clone();
            record["uuid"] = serde_json::json!(index.to_string());
            record["parentUuid"] = std::mem::replace(&mut parent, record["uuid"].clone());
            record.to_string()
        })
        .collect()
}

#[test]
fn a_qwen_compaction_is_read_in_each_of_its_shapes() {
    use serde_json::json;
    let sandbox = Sandbox::new("qwen");
    let said = |kind: &str, parts: serde_json::Value| json!({"type": kind, "message": {"parts": parts}});
    let text = |kind: &str, text: &str| said(kind, json!([{ "text": text }]));
    let entry = |role: &str, text: &str| json!({"role": role, "parts": [{ "text": text }]});
    let compression = |history: serde_json::Value| {
        json!({"type": "system", "subtype": "chat_compression",
               "systemPayload": {"compressedHistory": history, "contextPrefixLength": 2}})
    };
    let call = json!({"functionCall": {"id": "k", "name": "edit", "args": {}}});
    let result = json!({"functionResponse": {"id": "k", "response": {"output": "ok"}}});
    let summary = entry("user", "Summed up.");
    let ack = entry("model", "Got it. Thanks for the additional context!");
    let read = |records: &[serde_json::Value]| {
        let chat = chat_of(Source::Qwen, &sandbox, "chats/made.jsonl", &qwen_records(records));
        (spoken(&chat.turns), chat.dropped)
    };
    let before = [text("user", "one"), text("assistant", "two")];

    // The summary and its acknowledgement alone, after the startup context.
    let history = json!([
        entry("user", "<system-reminder>env</system-reminder>"),
        summary.clone(),
        ack.clone(),
    ]);
    let (turns, _) = read(&[before[0].clone(), before[1].clone(), compression(history)]);
    assert_eq!(turns[2], "compaction keeping 0: Summed up.");

    // The last call and its result are kept as they were.
    let history = json!([
        summary.clone(),
        ack.clone(),
        entry("user", "These happened later."),
        {"role": "model", "parts": [call.clone()]},
        {"role": "user", "parts": [result.clone()]},
    ]);
    let (turns, _) = read(&[
        before[0].clone(),
        before[1].clone(),
        said("assistant", json!([call])),
        said("tool_result", json!([result])),
        compression(history),
    ]);
    assert_eq!(turns[4], "compaction keeping 2: Summed up.");

    // A prompt is recorded before the compaction it sets off, and follows the summary.
    let history = json!([summary.clone(), ack.clone()]);
    let (turns, _) = read(&[
        before[0].clone(),
        before[1].clone(),
        text("user", "three"),
        compression(history),
    ]);
    assert_eq!(turns[3], "compaction keeping 1: Summed up.");

    // Old results were cleared and nothing was summed up.
    let history = json!([entry("user", "one"), entry("model", "two")]);
    let (turns, dropped) = read(&[before[0].clone(), before[1].clone(), compression(history)]);
    assert_eq!(turns, ["user: one", "assistant: two"]);
    assert!(dropped[0].contains("no summary"), "{dropped:?}");
}

#[test]
fn a_gemini_summary_may_follow_a_scratchpad_and_lost_messages_are_counted() {
    use serde_json::json;
    let sandbox = Sandbox::new("gemini");
    let message =
        |id: &str, kind: &str, text: &str| json!({"id": id, "type": kind, "content": text}).to_string();
    let start = [message("a", "user", "one"), message("b", "gemini", "two")];
    let removed = json!({"$patch": {"removeIds": ["a", "b"]}}).to_string();
    let read = |lines: &[String]| chat_of(Source::Gemini, &sandbox, "made.jsonl", lines);

    let summary = "<scratchpad>hm</scratchpad>\n<state_snapshot>Counted.</state_snapshot>";
    let mut lines = start.to_vec();
    lines.extend([message("s", "user", summary), removed.clone()]);
    let turns = spoken(&read(&lines).turns);
    assert_eq!(turns[..2], ["user: one", "assistant: two"]);
    assert!(turns[2].starts_with("compaction keeping 0"), "{turns:?}");

    let mut lines = start.to_vec();
    lines.extend([removed, message("c", "user", "three")]);
    let chat = read(&lines);
    assert_eq!(spoken(&chat.turns), ["user: three"]);
    assert!(chat.dropped[0].starts_with("2 messages"), "{:?}", chat.dropped);
}

#[test]
fn malformed_records_and_an_empty_session_id_do_not_break_a_chat() {
    use serde_json::json;
    let sandbox = Sandbox::new("gemini");
    std::fs::create_dir_all(sandbox.path("odd")).unwrap();
    std::fs::write(
        sandbox.path("odd/session-other.jsonl"),
        json!({"id": "x", "type": "user", "content": "someone else's"}).to_string(),
    )
    .unwrap();
    let lines = [
        json!({"sessionId": ""}).to_string(),
        json!({"id": "a", "type": "gemini", "content": "hi", "toolCalls": ["odd"]}).to_string(),
        json!({"$patch": {"id": "a", "toolCalls": [{"result": "r"}]}}).to_string(),
    ];
    let chat = chat_of(Source::Gemini, &sandbox, "odd/made.jsonl", &lines);
    assert_eq!(spoken(&chat.turns), ["assistant: hi"]);
    assert!(chat.agents.is_empty());

    let sandbox = Sandbox::new("qwen");
    let file = sandbox.path("made.jsonl");
    let mut bytes = b"\xff\xfe not text\n".to_vec();
    bytes.extend_from_slice(
        [
            json!({"uuid": "a", "type": "user", "message": "odd"}).to_string(),
            json!({"uuid": "a", "type": "user", "message": {"parts": [{"text": "hello"}]}}).to_string(),
        ]
        .join("\n")
        .as_bytes(),
    );
    std::fs::write(&file, bytes).unwrap();
    let found = sandbox.found(Source::Qwen);
    let reference = ChatRef {
        id: "made".to_string(),
        cwd: None,
        title: None,
        file,
    };
    let chat = read_chat(&found, &reference).unwrap();
    assert_eq!(spoken(&chat.turns), ["user: hello"]);
}

#[test]
fn a_renamed_provider_keeps_its_key_and_only_allowed_servers_are_enabled() {
    let settings = |base: Option<&str>| {
        let mut model = serde_json::json!({"id": "g1", "apiKey": "test-key-g",
            "generationConfig": {"customHeaders": {"X-Secret": "test-key-header"}}});
        if let Some(url) = base {
            model["baseUrl"] = serde_json::json!(url);
        }
        serde_json::json!({
            "modelProviders": {"gemini": [model]},
            "mcp": {"allowed": ["a"]},
            "mcpServers": {"a": {"command": "a"}, "b": {"command": "b"}},
        })
        .to_string()
    };
    let sandbox = Sandbox::new("qwen");
    for (base, id) in [
        (None, "google"),
        (Some("https://gate.example.com"), "qwen-google"),
    ] {
        std::fs::write(sandbox.path("home/.qwen/settings.json"), settings(base)).unwrap();
        let found = sandbox.found(Source::Qwen);
        assert_eq!(found.keys[0].provider, id);
        // The built-in provider is never sent to another address.
        assert!(
            found
                .providers
                .iter()
                .all(|p| p.id != "google" || p.settings.base_url.is_none())
        );
        assert!(found.providers.iter().all(|p| p.settings.headers.is_empty()));
        assert!(lossy(&found, "X-Secret"), "{:?}", found.lossy);
        assert!(!format!("{:?}", found.lossy).contains("test-key"));
        let enabled = |name: &str| {
            found
                .servers
                .iter()
                .find(|server| server.name == name)
                .unwrap()
                .entry
                .get("enabled")
                != Some(&serde_json::json!(false))
        };
        assert!(enabled("a") && !enabled("b"));
    }
}

#[test]
fn memories_of_an_unidentified_project_are_left_out() {
    let sandbox = Sandbox::new("gemini");
    let dir = sandbox.path(&format!("home/.gemini/tmp/{}/memory", "1".repeat(64)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("MEMORY.md"), "- from nowhere\n").unwrap();
    let qwen = Sandbox::new("qwen");
    let dir = qwen.path("home/.qwen/projects/-nowhere-0000/memory");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.md"), "from nowhere\n").unwrap();

    for (sandbox, source) in [(&sandbox, Source::Gemini), (&qwen, Source::Qwen)] {
        let found = sandbox.found(source);
        assert!(
            found.memories.iter().all(|m| !m.text.contains("nowhere")),
            "{source:?}"
        );
        assert!(lossy(&found, "left out"), "{:?}", found.lossy);
    }
}

/// A sandbox with this as the whole of Crush's configuration.
fn crush_with(config: &str) -> Sandbox {
    let sandbox = crush_sandbox();
    let root = sandbox.path("home/.config/crush");
    std::fs::write(root.join("crush.json"), config).unwrap();
    std::fs::remove_file(root.join("crushrc")).unwrap();
    std::fs::remove_file(crush_data(&sandbox).join("crush.json")).unwrap();
    sandbox
}

#[test]
fn crush_does_not_ask_for_nothing_when_something_limits_it() {
    let yolo = r#"{"options":{"default_mode":"yolo"}}"#;
    let free = crush_with(yolo).found(Source::Crush);
    assert_eq!(setting(&free, "permissions.mode").unwrap().as_str(), Some("auto"));

    for (limit, named) in [
        (
            r#""permissions":{"blocked_commands":["curl"]},"#,
            "blocked_commands",
        ),
        (r#""hooks":{"PreToolUse":[{"command":"check"}]},"#, "hooks"),
        (
            r#""options":{"default_mode":"yolo","disabled_tools":["bash"]},"z":{"#,
            "disabled_tools",
        ),
    ] {
        let config = match named {
            "disabled_tools" => format!("{{{}}}}}", limit),
            _ => format!(r#"{{{limit}"options":{{"default_mode":"yolo"}}}}"#),
        };
        let found = crush_with(&config).found(Source::Crush);
        assert!(setting(&found, "permissions.mode").is_none(), "{named}");
        assert!(lossy(&found, "keeps asking"), "{named}: {:?}", found.lossy);
        assert!(lossy(&found, named), "{:?}", found.lossy);
    }

    // The mode would hold in every project, so a project's limit counts.
    let sandbox = crush_with(yolo);
    std::fs::write(
        sandbox.path("project/crush.json"),
        r#"{"permissions":{"blocked_commands":["curl"]}}"#,
    )
    .unwrap();
    let found = sandbox.found(Source::Crush);
    assert!(setting(&found, "permissions.mode").is_none());
}

#[test]
fn crush_models_follow_their_provider_and_a_computed_server_is_left_out() {
    let sandbox = crush_with(
        r#"{
        "models": {"large": {"provider": "openai", "model": "m", "reasoning_effort": "xhigh"},
                   "small": {"provider": "off", "model": "m"}},
        "providers": {
            "openai": {"type": "openai-compat", "base_url": "https://gateway.example/v1"},
            "off": {"disable": true, "base_url": "https://off.example/v1"}},
        "mcp": {
            "computed": {"command": "server", "args": ["--token", "$(pass token)", "--port", "1"]},
            "filtered": {"command": "server", "enabled_tools": ["read"], "disabled_tools": ["drop"]}},
        "lsp": {"go": {"command": "test-key-not-shown"}},
        "surprise": "test-key-not-shown"
        }"#,
    );
    let found = sandbox.found(Source::Crush);
    assert_eq!(found.providers.len(), 1);
    assert_eq!(found.providers[0].id, "crush-openai");
    assert_eq!(found.providers[0].settings.api, Some(WireApi::OpenAiChat));
    assert_eq!(found.roles.len(), 1);
    assert_eq!(found.roles[0].chain, ["crush-openai/m:xhigh"]);
    assert!(lossy(&found, "models.small"));
    let servers: Vec<&str> = found
        .servers
        .iter()
        .filter(|s| s.scope == Scope::Home)
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(servers, ["filtered"]);
    let filtered = &found.servers[0].entry;
    assert_eq!(filtered["includeTools"][0], "read");
    assert_eq!(filtered["excludeTools"][0], "drop");
    assert!(
        lossy(&found, "lsp") && lossy(&found, "surprise"),
        "{:?}",
        found.lossy
    );
    assert!(!format!("{:?}", found.lossy).contains("test-key-"));

    let odd =
        crush_with(r#"{"models":{"large":{"provider":"openai","model":"m","reasoning_effort":"huge"}}}"#);
    let found = odd.found(Source::Crush);
    assert_eq!(found.roles[0].chain, ["openai/m"]);
    assert!(lossy(&found, "reasoning_effort"));
}

#[test]
fn crush_sessions_in_a_loop_or_with_a_lost_cut_are_not_lost() {
    let sandbox = crush_sandbox();
    crush_database(&sandbox);
    let conn = rusqlite::Connection::open(sandbox.path("project/.crush/crush.db")).unwrap();
    conn.execute_batch(
        "UPDATE sessions SET summary_cut_message_id = 'nowhere' WHERE id = 'main';
         INSERT INTO sessions VALUES ('own', 'own', 'Own parent', 1, NULL, NULL);
         INSERT INTO sessions VALUES ('a', 'b', 'Loop a', 1, NULL, NULL);
         INSERT INTO sessions VALUES ('b', 'a', 'Loop b', 1, NULL, NULL);
         INSERT INTO sessions VALUES ('bad', NULL, x'00', 1, NULL, NULL);",
    )
    .unwrap();
    drop(conn);
    let found = sandbox.found(Source::Crush);
    let mut ids: Vec<&str> = found.chats.iter().map(|chat| chat.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["a", "main", "own"]);
    assert!(
        found.problems.iter().any(|p| p.contains("1 sessions")),
        "{:?}",
        found.problems
    );

    let main = found.chats.iter().find(|chat| chat.id == "main").unwrap();
    let spoken = spoken(&read_chat(&found, main).unwrap().turns);
    // Nothing is compacted away: the summary is one answer among the rest.
    assert!(
        spoken.iter().all(|line| !line.starts_with("compaction")),
        "{spoken:?}"
    );
    assert!(
        spoken.iter().any(|line| line.contains("There is one file.")),
        "{spoken:?}"
    );
}

#[test]
fn a_tool_result_stored_with_its_call_comes_after_it() {
    let sandbox = crush_sandbox();
    crush_database(&sandbox);
    let conn = rusqlite::Connection::open(sandbox.path("project/.crush/crush.db")).unwrap();
    conn.execute_batch(
        r#"UPDATE messages SET parts = '[
             {"type":"tool_call","data":{"id":"p1","name":"web_search","input":"{}","provider_executed":true}},
             {"type":"tool_result","data":{"tool_call_id":"p1","content":"found it"}}]' WHERE id = 'm5';"#,
    )
    .unwrap();
    drop(conn);
    let found = sandbox.found(Source::Crush);
    let spoken = spoken(&read_chat(&found, &found.chats[0]).unwrap().turns);
    let call = spoken
        .iter()
        .position(|line| line.contains("<call web_search>"))
        .unwrap();
    let result = spoken.iter().position(|line| line.contains("found it")).unwrap();
    assert!(call < result, "{spoken:?}");
}

#[test]
fn goose_tool_filters_unread_keys_and_bad_rows_are_reported() {
    let sandbox = goose_sandbox();
    goose_database(&sandbox);
    let config = goose_dir(&sandbox, "config").join("config.yaml");
    std::fs::write(
        config,
        "GOOSE_TEMPERATURE: test-key-not-shown\nextensions:\n  files:\n    type: stdio\n    cmd: files-server\n    available_tools: [read]\n",
    )
    .unwrap();
    let conn = rusqlite::Connection::open(goose_dir(&sandbox, "data").join("sessions/sessions.db")).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, name, session_type) VALUES ('bad', x'00', 'user');
         INSERT INTO sessions (id, name, session_type, parent_session_id) VALUES ('s1', 'x', 'sub_agent', 's2');
         INSERT INTO sessions (id, name, session_type, parent_session_id) VALUES ('s2', 'x', 'sub_agent', 's1');",
    )
    .unwrap();
    drop(conn);
    let found = sandbox.found(Source::Goose);
    assert_eq!(found.servers[0].entry["includeTools"][0], "read");
    assert!(lossy(&found, "GOOSE_TEMPERATURE"));
    assert!(!format!("{:?}", found.lossy).contains("test-key-"));
    assert!(
        found.problems.iter().any(|p| p.contains("1 sessions")),
        "{:?}",
        found.problems
    );
    assert!(lossy(&found, "2 sub-agent sessions"), "{:?}", found.lossy);
    assert_eq!(read_chat(&found, &found.chats[0]).unwrap().agents.len(), 1);
}

#[test]
fn continue_keeps_two_servers_of_one_program_and_names_what_it_does_not_read() {
    let sandbox = Sandbox::new("continue");
    let home = sandbox.path("home/.continue");
    std::fs::remove_file(home.join("config.yaml")).unwrap();
    std::fs::write(
        home.join("config.json"),
        r#"{ "tabAutocompleteOptions": "test-key-not-shown",
            "experimental": { "onboarding": true, "modelContextProtocolServers": [
              { "transport": { "command": "npx", "args": ["one"] } },
              { "transport": { "command": "npx", "args": ["two"] } } ] } }"#,
    )
    .unwrap();
    // The command line's compaction replaces the history with the summary.
    std::fs::write(
        home.join("sessions/s-one.json"),
        r#"{ "history": [
            { "message": { "role": "assistant", "content": "All so far." }, "conversationSummary": "All so far." },
            { "message": { "role": "user", "content": "" }, "contextItems": [] },
            { "message": { "role": "user", "content": "go on" } } ] }"#,
    )
    .unwrap();
    let found = sandbox.found(Source::Continue);
    let mut servers: Vec<&str> = found
        .servers
        .iter()
        .filter(|s| s.scope == Scope::Home)
        .map(|s| s.name.as_str())
        .collect();
    servers.sort_unstable();
    assert_eq!(servers, ["npx", "npx-2"]);
    assert!(lossy(&found, "tabAutocompleteOptions"));
    assert!(lossy(&found, "experimental.onboarding"));
    assert!(!format!("{:?}", found.lossy).contains("test-key-"));
    let spoken = spoken(&read_chat(&found, &found.chats[0]).unwrap().turns);
    assert_eq!(spoken.len(), 2, "{spoken:?}");
    assert!(spoken[0].starts_with("compaction"), "{spoken:?}");
}

#[test]
fn a_broken_file_is_reported_without_what_it_holds() {
    let dir = tempfile::tempdir().unwrap();
    let mut found = Found::new(Source::Codex, dir.path());
    for (name, text) in [
        ("a.toml", "model = \"m\"\napi_key = \"test-key-unclosed\n"),
        ("b.yaml", "a: *test-key-alias\n"),
        ("c.yaml", "a: [test-key-open\n"),
        ("d.json", "{\"api_key\": \"test-key-open"),
    ] {
        let file = dir.path().join(name);
        std::fs::write(&file, text).unwrap();
        match file.extension().unwrap().to_str().unwrap() {
            "toml" => assert!(super::convert::read_toml(&mut found, &file).is_none()),
            "yaml" => assert!(super::convert::read_yaml(&mut found, &file).is_none()),
            _ => assert!(super::convert::read_json(&mut found, &file).is_none()),
        }
    }
    assert_eq!(found.problems.len(), 4);
    let shown = found.problems.join("\n");
    assert!(!shown.contains("test-key-"), "{shown}");
    assert!(shown.contains("a.toml: not valid TOML at line 2"), "{shown}");
}

#[tokio::test]
async fn a_broken_config_of_azazels_own_is_reported_without_its_line() {
    let sandbox = Sandbox::new("continue");
    let found = sandbox.found(Source::Continue);
    let config = sandbox.paths().home.join("config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "api_key = \"test-key-unclosed\n").unwrap();
    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert!(report.count(Status::Failed) > 1, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
}

#[test]
fn an_agent_whose_tool_limit_cannot_be_kept_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    for (name, limit) in [
        ("listed", "tools: read"),
        ("table", "disallowedTools:\n  write: true"),
        ("hooked", "hooks:\n  PreToolUse:\n    - matcher: Bash"),
        ("allowed", "allowedTools: [read]"),
    ] {
        std::fs::write(
            dir.path().join(format!("{name}.md")),
            format!("---\nname: {name}\ndescription: d\n{limit}\n---\nBody.\n"),
        )
        .unwrap();
    }
    let mut found = Found::new(Source::Claude, dir.path());
    super::convert::add_agents(&mut found, dir.path(), &Scope::Home, &Default::default());
    assert_eq!(found.files.len(), 1, "{:?}", found.files);
    file_to(&found, "agents/listed.md");
    assert_eq!(found.lossy.len(), 3, "{:?}", found.lossy);
}

// ---------------------------------------------------------------- limits and stores of three readers

fn put(sandbox: &Sandbox, path: &str, body: &str) {
    let path = sandbox.path(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

#[test]
fn a_limited_vibe_agent_never_gets_more_tools() {
    let sandbox = Sandbox::new("vibe");
    for (name, body) in [
        ("old-names", r#"disabled_tools = ["search_replace"]"#),
        ("pattern", r#"disabled_tools = ["re:(bash|powershell)"]"#),
        ("unknown", r#"disabled_tools = ["serena_edit"]"#),
        ("only", "enabled_tools = [\"read\", \"grep\"]"),
        ("asks", "[tools.bash]\npermission = \"never\""),
    ] {
        put(&sandbox, &format!("home/.vibe/agents/{name}.toml"), body);
    }
    let found = sandbox.found(Source::Vibe);
    // The configuration has MCP servers: a pattern might have covered their tools.
    assert!(lossy(&found, "may also cover tools of MCP servers"));
    assert!(lossy(&found, "`disabled_tools` names `serena_edit`"));
    assert!(
        !found
            .files
            .iter()
            .any(|f| f.to.ends_with("unknown.md") || f.to.ends_with("pattern.md"))
    );
    let old = text_of(&found, "agents/old-names.md");
    assert!(
        old.contains("disallowed-tools") && old.contains("- edit") && old.contains("- eval"),
        "{old}"
    );
    let asks = text_of(&found, "agents/asks.md");
    assert!(asks.contains("- shell") && asks.contains("- pty"), "{asks}");
    let only = text_of(&found, "agents/only.md");
    assert!(only.contains("tools:\n- read\n- grep\n"), "{only}");
}

#[test]
fn a_limited_deepseek_profile_keeps_its_limits() {
    let sandbox = Sandbox::new("deepseek");
    let dir = "home/.codewhale/agents";
    put(
        &sandbox,
        &format!("{dir}/looks.toml"),
        "id = \"looks\"\n[tools]\nposture = \"read-only\"\n",
    );
    put(
        &sandbox,
        &format!("{dir}/quiet.toml"),
        "id = \"quiet\"\n[permissions]\nallow_shell = false\n",
    );
    put(
        &sandbox,
        &format!("{dir}/odd.toml"),
        "id = \"odd\"\n[tools]\nposture = \"sideways\"\n",
    );
    let found = sandbox.found(Source::Deepseek);
    let looks = text_of(&found, "agents/looks.md");
    assert!(looks.contains("- edit") && looks.contains("- shell"), "{looks}");
    let quiet = text_of(&found, "agents/quiet.md");
    assert!(quiet.contains("- shell") && !quiet.contains("- edit"), "{quiet}");
    // A role that only reads, by its name.
    assert!(text_of(&found, "agents/scout.md").contains("- edit"));
    assert!(lossy(&found, "`sideways`"));
}

/// A Vibe session kept as a log, with `header` in its first record.
fn vibe_log(
    sandbox: &Sandbox,
    id: &str,
    session: serde_json::Value,
    header: serde_json::Value,
    checkpoint: bool,
) {
    let dir = format!("home/.vibe/logs/session/unified/{id}");
    put(
        sandbox,
        &format!("{dir}/CURRENT"),
        &serde_json::json!({ "session_id": id, "layout": "log" }).to_string(),
    );
    let runtime = serde_json::json!({ "session_metadata": session });
    put(
        sandbox,
        &format!("{dir}/documents/runtime.json"),
        &runtime.to_string(),
    );
    // Longer than the first block read from the end of the log.
    let filler = "x".repeat(100_000);
    let entry = serde_json::json!({ "type": "message", "id": "m1", "role": "user",
                                    "content": [{ "type": "text", "text": id }] });
    let history = serde_json::json!({ "snapshot": { "history": { "entries": [entry] } } });
    put(
        sandbox,
        &format!("{dir}/documents/projection.json"),
        &history.to_string(),
    );
    let mut log = format!(
        "{}\n",
        serde_json::json!({ "type": "log_header", "payload": header })
    );
    if checkpoint {
        let record = serde_json::json!({ "type": "checkpoint", "payload": { "filler": filler,
            "runtime_state": { "path": "runtime.json" }, "projection_state": { "path": "projection.json" } } });
        log.push_str(&format!("{record}\nnot json\n{{\"torn"));
    }
    put(
        sandbox,
        &format!("{dir}/logs/0000000000000007-{}.jsonl", "a".repeat(32)),
        &log,
    );
}

#[test]
fn vibe_forks_are_chats_and_a_log_stands_for_itself() {
    let sandbox = Sandbox::new("vibe");
    let parent = serde_json::json!({ "parent": { "session_id": "gone", "log_id": "b", "end_sequence": 3,
                                                 "end_offset": 10, "kind": "fork" } });
    vibe_log(
        &sandbox,
        "s-fork",
        serde_json::json!({ "root_session_id": "s-unified" }),
        parent.clone(),
        true,
    );
    vibe_log(&sandbox, "s-bare", serde_json::json!({}), parent, false);
    let found = sandbox.found(Source::Vibe);
    let fork = found
        .chats
        .iter()
        .find(|chat| chat.id == "s-fork")
        .expect("a fork is a chat");
    let chat = read_chat(&found, fork).unwrap();
    assert_eq!(spoken(&chat.turns), ["user: s-fork"]);
    assert_eq!(chat.dropped, ["1 lines of the journal that are not JSON"]);
    assert!(!found.chats.iter().any(|chat| chat.id == "s-child"));
    let problems = format!("{:?}", found.problems);
    assert!(
        problems.contains("s-bare") && problems.contains("no checkpoint"),
        "{problems}"
    );
}

#[test]
fn listing_vibe_sessions_leaves_their_journals_alone() {
    let sandbox = Sandbox::new("vibe");
    let journal = sandbox.path("home/.vibe/logs/session/unified/s-unified/journal/0000000000000001.jsonl");
    std::fs::remove_file(&journal).unwrap();
    std::fs::create_dir(&journal).unwrap();
    let found = sandbox.found(Source::Vibe);
    assert_eq!(found.chats[0].id, "s-unified");
    assert!(read_chat(&found, &found.chats[0]).is_err());
}

#[test]
fn deepseek_branches_that_are_left_behind_are_named() {
    let sandbox = Sandbox::new("deepseek");
    let path = sandbox.path("home/.codewhale/sessions/s1.json");
    let mut session: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    session["journal"] = serde_json::json!({ "leaf_id": "b", "entries": [
        { "id": "a", "kind": "message" },
        { "id": "b", "parent_id": "a", "kind": "message" },
        { "id": "c", "parent_id": "a", "kind": "message" },
    ] });
    std::fs::write(&path, session.to_string()).unwrap();
    let found = sandbox.found(Source::Deepseek);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(chat.dropped, ["1 messages of other branches"]);
}

#[test]
fn the_home_directory_as_a_project_finds_the_users_things_once() {
    for (name, source) in [
        ("kimi", Source::Kimi),
        ("vibe", Source::Vibe),
        ("deepseek", Source::Deepseek),
    ] {
        let sandbox = Sandbox::new(name);
        let found = scan(&sandbox.env(), &sandbox.path("home"), &[source]).remove(0);
        let skills = found.files.iter().filter(|f| f.to.ends_with("changelog")).count();
        assert_eq!(skills, 1, "{name}");
        assert!(found.files.iter().all(|f| f.scope == Scope::Home), "{name}");
    }
}
// ---------------------------------------------------------------- Cline

/// Cline's fixture with the older extension storage where this system keeps it, and one rule
/// file turned off.
fn cline_sandbox() -> Sandbox {
    let sandbox = Sandbox::new("cline");
    let state = sandbox.path("home/.cline/data/globalState.json");
    let off = sandbox.path("home/Documents/Cline/Rules/off.md");
    let off = off.to_string_lossy().replace('\\', "/");
    let text = std::fs::read_to_string(&state).unwrap();
    std::fs::write(state, text.replace("__OFF__", &off)).unwrap();
    sandbox
}

#[test]
fn cline_is_found_in_both_of_its_places_and_converted() {
    let sandbox = cline_sandbox();
    let found = sandbox.found(Source::Cline);
    let shown = format!("{:?}", found.problems);
    // The bad task id and the broken agent; nothing else.
    assert_eq!(found.problems.len(), 2, "{shown}");

    let role = |name: &str| found.roles.iter().find(|r| r.name == name).unwrap().chain.clone();
    assert_eq!(role("default"), ["deepseek/deepseek-chat"]);
    assert_eq!(role("plan"), ["openai-compatible/big-model"]);
    let mut keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["anthropic", "deepseek", "openrouter"]);
    let mut logins: Vec<&str> = found.logins.iter().map(|l| l.provider.as_str()).collect();
    logins.sort_unstable();
    assert_eq!(logins, ["cline", "openai-codex"]);

    let docs = found.servers.iter().find(|s| s.name == "docs").unwrap();
    assert_eq!(docs.entry["type"], "sse");
    assert_eq!(docs.entry["disabled"], true);
    let files = found.servers.iter().find(|s| s.name == "files").unwrap();
    assert_eq!(files.timeout, Some(120));

    file_to(&found, "rules/cline/style.md");
    file_to(&found, "commands/ship.md");
    file_to(&found, "commands/deploy.md");
    file_to(&found, "rules/cline/more.md");
    file_to(&found, "rules/cline/web/forms.md");
    file_to(&found, "skills/release-notes");
    let reviewer = text_of(&found, "agents/checker.md");
    assert!(reviewer.contains("- read\n- grep\n- glob\n"), "{reviewer}");
    assert!(!found.files.iter().any(|f| f.to.ends_with("odd.md")));
    assert!(!found.files.iter().any(|f| f.to.ends_with("off.md")));
    assert!(found.in_place.iter().any(|p| p.path.ends_with(".clinerules")));
    for named in [
        "turned off",
        "autoApprovalSettings",
        "telemetrySetting",
        "autoApprove",
        "difyApiKey",
    ] {
        assert!(lossy(&found, named), "{named}: {:?}", found.lossy);
    }
    assert!(found.settings.is_empty());

    let mut ids: Vec<&str> = found.chats.iter().map(|c| c.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["1700000000000", "1767225600000"]);
    let new = found.chats.iter().find(|c| c.id == "1767225600000").unwrap();
    assert_eq!(new.title.as_deref(), Some("how many files"));
}

#[tokio::test]
async fn a_cline_migration_names_no_secret_and_brings_a_task_over_once() {
    let sandbox = cline_sandbox();
    let found = sandbox.found(Source::Cline);
    let chat = read_chat(
        &found,
        found.chats.iter().find(|c| c.id == "1767225600000").unwrap(),
    )
    .unwrap();
    let said = spoken(&chat.turns);
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(!said.concat().contains("environment_details"), "{said:?}");
    // A call written as XML in the text stays text.
    let older = read_chat(
        &found,
        found.chats.iter().find(|c| c.id == "1700000000000").unwrap(),
    )
    .unwrap();
    assert!(spoken(&older.turns).concat().contains("<read_file>"));

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    // The two problems of the scan.
    assert_eq!(report.count(Status::Failed), 2, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let sessions = sandbox.sessions("/work/app");
    assert_eq!(sessions.len(), 2);
    let text: String = sessions
        .iter()
        .map(|s| std::fs::read_to_string(&s.path).unwrap())
        .collect();
    assert!(text.contains(r#""name":"shell""#), "{text}");

    let again = sandbox.migrate(Source::Cline, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[cfg(feature = "memory")]
#[test]
fn cline_sessions_are_read_from_the_database_with_their_sub_agents() {
    let sandbox = cline_sandbox();
    let data = sandbox.path("home/.cline/data");
    std::fs::create_dir_all(data.join("db")).unwrap();
    let transcript = |id: &str, text: &str| {
        let file = data.join(format!("sessions/{id}/{id}.messages.json"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    transcript(
        "main",
        r#"{"version":1,"messages":[
            {"role":"user","content":"<user_input mode=\"act\">count them</user_input>"},
            {"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"run_commands","input":{}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"3"}]}]}"#,
    );
    transcript(
        "sub",
        r#"{"version":1,"messages":[{"role":"user","content":"look"}]}"#,
    );
    transcript("broken", "{");
    transcript("below", r#"[{"role":"user","content":"deeper"}]"#);
    let conn = rusqlite::Connection::open(data.join("db/sessions.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (session_id TEXT PRIMARY KEY, started_at TEXT, cwd TEXT,
            parent_session_id TEXT, prompt TEXT, metadata_json TEXT, messages_path TEXT);
        INSERT INTO sessions VALUES ('main', '1', '/work/app', 'sub', 'count', '{\"title\":\"Counting\"}', NULL);
        INSERT INTO sessions VALUES ('sub', '2', '/work/app', 'main', 'look', NULL, NULL);
        INSERT INTO sessions VALUES ('broken', '3', '/work/app', NULL, 'x', 'not json', NULL);
        INSERT INTO sessions VALUES ('../up', '4', '/work/app', NULL, 'x', NULL, NULL);
        INSERT INTO sessions VALUES ('gone', '5', '/work/app', 'main', 'x', NULL, NULL);
        INSERT INTO sessions VALUES ('below', '6', '/work/app', 'gone', 'x', NULL, NULL);",
    )
    .unwrap();
    drop(conn);
    // Both directories are moved away from the data directory.
    let (db, sessions) = (sandbox.path("moved-db"), sandbox.path("moved-sessions"));
    std::fs::rename(data.join("db"), &db).unwrap();
    std::fs::rename(data.join("sessions"), &sessions).unwrap();
    let env = sandbox
        .env()
        .with_var("CLINE_DB_DATA_DIR", &db.to_string_lossy())
        .with_var("CLINE_SESSION_DATA_DIR", &sessions.to_string_lossy());
    let found = scan(&env, &sandbox.project(), &[Source::Cline]).remove(0);
    // A session whose parent has no transcript is a chat of its own, once.
    assert!(found.chats.iter().any(|c| c.id == "below"));
    assert!(lossy(&found, "1 listed chats have no transcript"));
    // The parent links form a circle: one of the two leads, the other is its sub-agent.
    let main = found.chats.iter().find(|c| c.id == "main").unwrap();
    assert_eq!(main.title.as_deref(), Some("Counting"));
    assert!(!found.chats.iter().any(|c| c.id == "sub"));
    let chat = read_chat(&found, main).unwrap();
    assert_eq!(spoken(&chat.turns)[0], "user: count them");
    assert_eq!(chat.agents.len(), 1);
    let broken = found.chats.iter().find(|c| c.id == "broken").unwrap();
    assert!(read_chat(&found, broken).is_err());
    assert!(found.problems.iter().any(|p| p.contains("no usable id")));
}

// ---------------------------------------------------------------- Roo Code

#[test]
fn roo_is_found_and_a_restricted_mode_gains_no_tools() {
    let sandbox = Sandbox::new("roo");
    let global = sandbox.path("home/.roo/rules-runner");
    std::fs::create_dir_all(&global).unwrap();
    std::fs::write(global.join("own.md"), "My own habit.\n").unwrap();
    std::fs::write(sandbox.path("home/.roo/rules-auditor/list.txt"), "x").unwrap();
    let found = sandbox.found(Source::Roo);
    let shown = format!("{:?}", found.problems);
    assert!(!text_of(&found, "agents/runner.md").contains("My own habit."));
    assert!(
        lossy(&found, "not written into the project's agent"),
        "{:?}",
        found.lossy
    );
    assert!(lossy(&found, "list.txt"), "{:?}", found.lossy);
    // The broken history item and the mode without groups.
    assert_eq!(found.problems.len(), 2, "{shown}");
    assert!(found.keys.is_empty() && found.settings.is_empty());
    for named in [
        "secret storage",
        "roo-cline.allowedCommands",
        "alwaysAllow",
        "rules-code",
        "browser",
    ] {
        assert!(lossy(&found, named), "{named}: {:?}", found.lossy);
    }

    let tools = |name: &str| {
        let text = text_of(&found, &format!("agents/{name}.md"));
        let def =
            azazel_core::agents::parse_def(Path::new(name), &text, azazel_core::agents::DefSource::Home)
                .unwrap();
        let grants = def.tools.unwrap();
        ["read", "write", "edit", "patch", "shell", "mcp__docs__search"]
            .into_iter()
            .filter(|tool| grants.iter().any(|grant| grant.lists_tool(tool)))
            .collect::<Vec<_>>()
    };
    assert_eq!(tools("auditor"), ["read"]);
    // Editing only Markdown cannot be expressed, so there is no editing.
    assert_eq!(tools("writer"), ["read"]);
    assert_eq!(tools("runner"), ["shell", "mcp__docs__search"]);
    assert!(text_of(&found, "agents/auditor.md").contains("Check error handling."));
    assert!(text_of(&found, "agents/runner.md").contains("Run one thing at a time."));

    file_to(&found, "rules/roo/style.md");
    file_to(&found, "rules/roo/tabs.md");
    assert!(!found.files.iter().any(|f| f.to.ends_with("roorules.md")));
    file_to(&found, "commands/ship.md");
    file_to(&found, "commands/deploy.md");
    file_to(&found, "skills/release-notes");
    let mut servers: Vec<&str> = found.servers.iter().map(|s| s.name.as_str()).collect();
    servers.sort_unstable();
    assert_eq!(servers, ["docs", "files", "here"]);

    // The parent links form a circle; one of the two leads.
    let mut ids: Vec<&str> = found.chats.iter().map(|c| c.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["child-1", "older-1"]);
}

#[tokio::test]
async fn a_roo_migration_names_no_secret_and_brings_a_task_over_once() {
    let sandbox = Sandbox::new("roo");
    let found = sandbox.found(Source::Roo);
    let chat = read_chat(&found, found.chats.iter().find(|c| c.id == "child-1").unwrap()).unwrap();
    assert_eq!(chat.agents.len(), 1);
    let said = spoken(&chat.agents[0].1.turns);
    assert!(!said.concat().contains("environment_details"), "{said:?}");

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    // The two problems of the scan.
    assert_eq!(report.count(Status::Failed), 2, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let sessions = sandbox.sessions("/work/app");
    assert_eq!(sessions.len(), 2);
    let again = sandbox.migrate(Source::Roo, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[test]
fn roo_storage_that_was_moved_is_found() {
    let sandbox = Sandbox::new("roo");
    let moved = sandbox.path("elsewhere");
    std::fs::rename(
        sandbox.path("home/.config/Code/User/globalStorage/rooveterinaryinc.roo-cline"),
        &moved,
    )
    .unwrap();
    let settings = serde_json::json!({ "roo-cline.customStoragePath": moved });
    std::fs::write(
        sandbox.path("home/.config/Code/User/settings.json"),
        settings.to_string(),
    )
    .unwrap();
    let found = sandbox.found(Source::Roo);
    let chat = found.chats.iter().find(|c| c.id == "child-1").unwrap();
    assert_eq!(read_chat(&found, chat).unwrap().agents.len(), 1);
}

#[test]
fn cline_and_roo_files_of_the_wrong_shape_are_reported() {
    let sandbox = Sandbox::new("roo");
    let tasks = "home/.config/Code/User/globalStorage/rooveterinaryinc.roo-cline/tasks";
    std::fs::write(sandbox.path(&format!("{tasks}/_index.json")), "[1]").unwrap();
    std::fs::write(
        sandbox.path(&format!("{tasks}/child-1/api_conversation_history.json")),
        "\"text\"",
    )
    .unwrap();
    let found = sandbox.found(Source::Roo);
    assert!(
        found.problems.iter().any(|p| p.contains("no `entries` list")),
        "{:?}",
        found.problems
    );
    let child = found.chats.iter().find(|c| c.id == "child-1").unwrap();
    assert!(read_chat(&found, child).is_err());

    let sandbox = cline_sandbox();
    std::fs::write(
        sandbox.path("home/.cline/agents/nulled.yml"),
        "---\nname: nulled\ndescription: No list\ntools:\n---\nDo things.\n",
    )
    .unwrap();
    std::fs::remove_file(sandbox.path("home/.cline/data/tasks/1767225600000/api_conversation_history.json"))
        .unwrap();
    std::fs::remove_dir_all(sandbox.path("home/.config")).unwrap();
    let found = sandbox.found(Source::Cline);
    assert!(!found.files.iter().any(|f| f.to.ends_with("nulled.md")));
    assert!(
        found.problems.iter().any(|p| p.contains("`tools` is empty")),
        "{:?}",
        found.problems
    );
    assert!(
        lossy(&found, "1 listed chats have no transcript"),
        "{:?}",
        found.lossy
    );
    assert!(!lossy(&found, "secret storage"));
}

#[test]
fn what_cline_wrote_around_a_message_is_taken_off() {
    let spoken = super::cline::spoken;
    assert_eq!(
        spoken(r#"<user_input mode="act">[TASK RESUMPTION] Interrupted.</user_input>"#),
        None
    );
    assert_eq!(
        spoken("[TASK RESUMPTION] Interrupted.\n<user_message>\ngo on\n</user_message>").as_deref(),
        Some("go on")
    );
    assert_eq!(
        spoken(concat!(
            r#"<user_input mode="act"><mode_notice>Switched.</mode_notice>"#,
            "The user approved switching to act mode. Continue with the approved plan now.</user_input>",
        )),
        None
    );
    assert_eq!(spoken(r#"<hook_context source="x">y</hook_context>"#), None);
}

#[test]
fn reasoning_stays_with_its_own_reply() {
    let messages = serde_json::json!([
        {"type": "reasoning", "text": "lost"},
        {"role": "user", "content": "again"},
        {"role": "assistant", "content": [{"type": "reasoning", "text": "kept"}, {"type": "text", "text": "done"}]},
    ]);
    let mut chat = super::model::Chat::default();
    super::cline::read_messages(messages.as_array().unwrap(), &mut chat);
    let read = format!("{:?}", chat.turns);
    assert!(read.contains("kept") && !read.contains("lost"), "{read}");
}

// ---------------------------------------------------------------- editors

#[cfg(feature = "mcp")]
#[tokio::test]
async fn the_servers_of_editors_go_to_the_home_or_the_project_they_were_set_for() {
    let sandbox = Sandbox::new("editors");
    let found = sandbox.found(Source::Editors);
    // The entry without a command or an address.
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
    assert!(found.in_place.iter().any(|p| p.path.ends_with(".cursorrules")));

    let report = sandbox.migrate(Source::Editors, &everything()).await.render();
    assert!(!report.contains("test-key"), "{report}");
    assert!(report.contains("${workspaceFolder}"), "{report}");

    let home = sandbox.json("azazel/mcp.json");
    let servers = home["mcpServers"].as_object().unwrap();
    let mut names: Vec<&str> = servers.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["files", "gh", "off", "wind"]);
    assert_eq!(servers["files"]["env"]["TOKEN"], "test-key-desktop");
    assert_eq!(servers["gh"]["env"]["KEY"], "${GH_KEY}");
    assert_eq!(servers["off"]["enabled"], false);
    assert_eq!(servers["wind"]["url"], "https://wind.example/mcp");
    let project = sandbox.json("project/.azazel/mcp.json");
    assert_eq!(project["mcpServers"]["here"]["command"], "here-server");
    assert_eq!(project["mcpServers"].as_object().unwrap().len(), 1);
}

#[cfg(feature = "mcp")]
#[test]
fn an_editors_servers_are_read_once_in_the_home_directory_and_not_at_all_without_one() {
    let sandbox = Sandbox::new("editors");
    let home = azazel_core::paths::canonical(&sandbox.path("home"));
    let found = scan(&Env::at(&home), &home, &[Source::Editors]).remove(0);
    assert_eq!(found.servers.iter().filter(|s| s.name == "off").count(), 1);
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);

    let empty = tempfile::tempdir().unwrap();
    assert!(scan(&Env::at(empty.path()), empty.path(), &[Source::Editors]).is_empty());
}

// ---------------------------------------------------------------- Kilo Code

fn targets(found: &Found) -> Vec<String> {
    let mut files: Vec<String> = found
        .files
        .iter()
        .map(|file| file.to.to_string_lossy().replace('\\', "/"))
        .collect();
    files.sort();
    files
}

#[test]
fn kilo_is_found_in_its_directories_and_converted() {
    let sandbox = Sandbox::new("kilo");
    let found = sandbox.found(Source::Kilo);
    // The one mode without a slug.
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);

    assert_eq!(found.roles[0].chain, ["kilo/anthropic/claude-example"]);
    assert_eq!(found.keys.len(), 1, "{:?}", found.keys);
    assert_eq!(found.keys[0].provider, "openrouter");
    let mut logins: Vec<&str> = found.logins.iter().map(|l| l.provider.as_str()).collect();
    logins.sort_unstable();
    assert_eq!(logins, ["https://sso.example", "kilo"]);
    assert_eq!(
        targets(&found),
        [
            "agents/auditor.md",
            "agents/docs-writer.md",
            "agents/reviewer.md",
            "commands/changes.md",
            "commands/check.md",
            "commands/deploy.md",
            "commands/release.md",
            "rules/kilo-agents.md",
            "rules/kilo/api.md",
            "rules/kilo/tone.md",
            "rules/kilocoderules.md",
            "rules/opencode-style.md",
            "skills/release-notes"
        ]
    );
    let mut servers: Vec<&str> = found.servers.iter().map(|s| s.name.as_str()).collect();
    servers.sort_unstable();
    assert_eq!(servers, ["legacy", "notes", "tickets"]);
    // The user's settings ask nothing, but the project's .kilocodeignore denies paths.
    assert!(setting(&found, "permissions.mode").is_none());
    assert!(lossy(&found, "the project allows less"), "{:?}", found.lossy);

    // A mode never gets what was limited to some files, nor what it did not have.
    let writer = text_of(&found, "agents/docs-writer.md");
    assert!(
        writer.contains("read") && !writer.contains("edit") && !writer.contains("shell"),
        "{writer}"
    );
    assert!(
        writer.contains("You write documentation.\n\nKeep it short."),
        "{writer}"
    );
    let auditor = text_of(&found, "agents/auditor.md");
    assert!(
        auditor.contains("shell") && !auditor.contains("write"),
        "{auditor}"
    );
    let notes = &found
        .files
        .iter()
        .find(|f| f.to.ends_with("docs-writer.md"))
        .unwrap()
        .notes;
    assert!(
        notes.iter().any(|n| n.contains("only on some files")),
        "{notes:?}"
    );
    assert!(notes.iter().any(|n| n.contains("browser")), "{notes:?}");

    for needle in [
        "mode architect",
        "agent code: changes to a built-in agent of Kilo Code",
        "theme",
        "the project's model",
        "mcp-auth.json",
        "kilocode.kilo-code",
        ".kilocode/rules-code",
        ".kilocodeignore",
        "`alwaysAllow`",
    ] {
        assert!(lossy(&found, needle), "{needle}: {:?}", found.lossy);
    }
}

#[test]
fn kilo_takes_no_mode_that_keeps_less_than_it_had() {
    let sandbox = Sandbox::new("kilo");
    std::fs::remove_file(sandbox.path("project/.kilocodeignore")).unwrap();
    assert_eq!(
        setting(&sandbox.found(Source::Kilo), "permissions.mode").and_then(toml::Value::as_str),
        Some("auto")
    );
    std::fs::write(sandbox.path("home/.kilocode/.kilocodeignore"), "private/\n").unwrap();
    let found = sandbox.found(Source::Kilo);
    assert!(setting(&found, "permissions.mode").is_none());
}

#[test]
fn a_kilo_group_with_options_it_cannot_tell_gives_no_tool() {
    let sandbox = Sandbox::new("kilo");
    for groups in [
        "[read, command, {description: git only}]",
        "[read, command, {}]",
        "[read, [command, git only]]",
        "[read, [command, {other: 1}]]",
    ] {
        std::fs::write(
            sandbox.path("project/.kilocodemodes"),
            format!("customModes:\n  - {{slug: auditor, roleDefinition: You audit., groups: {groups}}}\n"),
        )
        .unwrap();
        let auditor = text_of(&sandbox.found(Source::Kilo), "agents/auditor.md");
        assert!(
            auditor.contains("read") && !auditor.contains("shell"),
            "{groups}: {auditor}"
        );
    }
}

#[test]
fn a_projects_rule_file_brings_only_the_projects_own_files() {
    let sandbox = Sandbox::new("kilo");
    let absolute = sandbox.path("home/.local/share/kilo/auth.json");
    std::fs::write(
        sandbox.path("project/.kilocoderules"),
        format!(
            "@docs/style.md\n@~/.local/share/kilo/auth.json\n@../home/.local/share/kilo/auth.json\n@{}\n",
            absolute.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let style = std::fs::read_to_string(sandbox.path("project/docs/style.md")).unwrap();
    let found = sandbox.found(Source::Kilo);
    let text = text_of(&found, "rules/kilocoderules.md");
    assert!(text.contains(style.trim()), "{text}");
    assert!(!text.contains("test-key") && !text.contains("\"type\""), "{text}");
    let notes = &file_to(&found, "rules/kilocoderules.md").notes;
    assert!(notes.iter().any(|note| note.contains("3 `@path`")), "{notes:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_a_project_brings_nothing_from_outside_it() {
    let sandbox = Sandbox::new("kilo");
    let outside = sandbox.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("private.md"), "Private.\n").unwrap();
    let rules = sandbox.path("project/.kilocode/rules");
    std::os::unix::fs::symlink(outside.join("private.md"), rules.join("linked.md")).unwrap();
    // A whole directory that is a link, whose files are none themselves.
    std::os::unix::fs::symlink(&outside, sandbox.path("project/.kilo/rules")).unwrap();
    let report = sandbox.migrate(Source::Kilo, &everything()).await.render();
    assert!(report.contains("a link out of the project"), "{report}");
    let rules = sandbox.path("project/.azazel/rules/kilo");
    assert!(rules.join("api.md").is_file());
    assert!(!rules.join("linked.md").exists());
    assert!(!rules.join("private.md").exists());
}

#[test]
fn kilo_variables_add_a_directory_and_a_file() {
    let sandbox = Sandbox::new("kilo");
    let extra = sandbox.path("extra");
    std::fs::create_dir_all(extra.join("command")).unwrap();
    std::fs::write(extra.join("command/extra.md"), "Extra.\n").unwrap();
    let file = sandbox.path("one.json");
    std::fs::write(
        &file,
        r#"{ "mcp": { "more": { "type": "local", "command": ["more"] } } }"#,
    )
    .unwrap();
    let env = sandbox
        .env()
        .with_var("KILO_CONFIG_DIR", &extra.to_string_lossy())
        .with_var("KILO_CONFIG", &file.to_string_lossy());
    let found = scan(&env, &sandbox.project(), &[Source::Kilo]).remove(0);
    let files = targets(&found);
    for name in ["commands/extra.md", "commands/changes.md"] {
        assert!(files.iter().any(|file| file == name), "{name}: {files:?}");
    }
    assert!(found.servers.iter().any(|server| server.name == "more"));
}

#[cfg(feature = "memory")]
#[tokio::test]
async fn kilo_conversations_and_setup_come_over_once() {
    let sandbox = Sandbox::new("kilo");
    let data = sandbox.path("home/.local/share/kilo");
    let conn = rusqlite::Connection::open(data.join("kilo.db")).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
            revert TEXT, time_created INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);
        CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, data TEXT);
        INSERT INTO session VALUES ('ses_k', NULL, '/work/k', 'New session - 2026-01-01T00:00:00.000Z',
            NULL, 1767225600000);
        INSERT INTO message VALUES ('msg_1', 'ses_k', 1, '{"role":"user"}');
        INSERT INTO part VALUES ('prt_1', 'msg_1', 'ses_k', '{"type":"text","text":"read a.txt"}');
        INSERT INTO message VALUES ('msg_2', 'ses_k', 2, '{"role":"assistant","providerID":"kilo","modelID":"m"}');
        INSERT INTO part VALUES ('prt_2', 'msg_2', 'ses_k',
            '{"type":"tool","callID":"call_1","tool":"bash","state":{"status":"completed","input":{"command":"cat a.txt"},"output":"hello"}}');
        INSERT INTO session VALUES ('ses_new', NULL, '/work/new', 'Newer', NULL, 1767225600000);
        INSERT INTO session_message VALUES ('msg_n1', 'ses_new', 'user', NULL, '{"text":"only here"}');"#,
    )
    .unwrap();
    drop(conn);

    let mut found = sandbox.found(Source::Kilo);
    let newer = found.chats.iter().position(|chat| chat.id == "ses_new").unwrap();
    let newer = found.chats.remove(newer);
    assert_eq!(
        spoken(&read_chat(&found, &newer).unwrap().turns),
        ["user: only here"]
    );
    assert_eq!(found.chats.len(), 1, "{:?}", found.chats);
    assert_eq!(found.chats[0].title.as_deref(), Some("read a.txt"));
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(spoken(&chat.turns).len(), 3, "{:?}", spoken(&chat.turns));

    let report = migrate(&sandbox.paths(), &[found], &everything()).await;
    assert_eq!(report.count(Status::Failed), 1, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    let text = std::fs::read_to_string(&sandbox.sessions("/work/k")[0].path).unwrap();
    assert!(text.contains(r#""name":"shell""#), "{text}");

    let again = sandbox.migrate(Source::Kilo, &everything()).await;
    // The session taken out above.
    assert_eq!(again.count(Status::Imported), 1, "{}", again.render());
    assert_eq!(again.count(Status::Failed), 1, "{}", again.render());
}

#[tokio::test]
async fn kilo_and_opencode_bring_over_what_both_read_once() {
    let sandbox = Sandbox::new("kilo");
    std::fs::create_dir_all(sandbox.path("home/.config/opencode")).unwrap();
    let found = scan(
        &sandbox.env(),
        &sandbox.project(),
        &[Source::Opencode, Source::Kilo],
    );
    assert_eq!(found.len(), 2);
    for name in ["commands/deploy.md", "rules/opencode-style.md"] {
        for one in &found {
            assert!(
                targets(one).iter().any(|file| file == name),
                "{:?}: {name}",
                one.source
            );
        }
    }
    let report = migrate(&sandbox.paths(), &found, &everything()).await;
    assert_eq!(report.count(Status::Failed), 1, "{}", report.render());
    let rules = sandbox.path("project/.azazel/rules");
    assert!(rules.join("opencode-style.md").is_file());
    assert!(!rules.join("kilo-style.md").exists());
}

// ---------------------------------------------------------------- Aider

#[test]
fn aider_is_found_in_the_home_and_the_project() {
    let sandbox = Sandbox::new("aider");
    let found = sandbox.found(Source::Aider);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    assert_eq!(found.roles[0].chain, ["anthropic/claude-sonnet-4-5"]);
    let mut keys: Vec<&str> = found.keys.iter().map(|k| k.provider.as_str()).collect();
    keys.sort_unstable();
    // A project's keys would be stored for every project: none is taken.
    assert_eq!(keys, ["deepseek", "openai"]);
    assert!(
        found
            .keys
            .iter()
            .all(|k| k.key.expose() != "test-key-the-projects-own")
    );
    assert_eq!(found.logins[0].provider, "openrouter");
    assert!(text_of(&found, "rules/aider-style.md").contains("Use short names."));
    // Aider follows no includes.
    assert!(text_of(&found, "rules/aider-CONVENTIONS.md").contains("@~/notes/style.md"));
    for named in [
        "dark-mode",
        "auto-commits",
        "the project's `model`",
        "the project's .env",
        "outside the project",
        ".aider.model.settings.yml",
    ] {
        assert!(lossy(&found, named), "{named}: {:?}", found.lossy);
    }
}

#[tokio::test]
async fn aider_sessions_come_over_once_also_after_the_history_has_grown() {
    let sandbox = Sandbox::new("aider");
    let found = sandbox.found(Source::Aider);
    // The session nobody typed in is no conversation.
    assert_eq!(found.chats.len(), 2);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            // What Aider printed is kept, apart from what was said.
            "note: aider_output",
            "user: add a greeting\nto the readme",
            "assistant: Done.\n\n#### A heading of the reply\n\nIt says hello.",
            "note: aider_output"
        ]
    );
    let second = read_chat(&found, &found.chats[1]).unwrap();
    assert_eq!(
        spoken(&second.turns),
        ["user: what changed?", "assistant: Only the readme."]
    );

    let first = sandbox.migrate(Source::Aider, &everything()).await;
    assert_eq!(
        first.of(Source::Aider, Kind::Chats, Status::Imported).len(),
        2,
        "{}",
        first.render()
    );
    assert!(!first.render().contains("test-key-"), "{}", first.render());

    let history = sandbox.path("project/.aider.chat.history.md");
    let mut text = std::fs::read_to_string(&history).unwrap();
    text.push_str("\n# aider chat started at 2024-05-03 08:00:00\n\n#### again  \n\nYes.\n");
    std::fs::write(&history, text).unwrap();
    let again = sandbox.migrate(Source::Aider, &everything()).await;
    let imported = again.of(Source::Aider, Kind::Chats, Status::Imported);
    assert_eq!(imported.len(), 1, "{}", again.render());
    assert!(imported[0].starts_with("again"), "{imported:?}");
}

#[test]
fn a_chosen_project_brings_its_aider_chats_and_one_left_out_takes_them_along() {
    let sandbox = Sandbox::new("aider");
    let other = sandbox.path("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join(".aider.chat.history.md"),
        "# aider chat started at 2024-06-01 08:00:00\n\n#### there  \n\nHere.\n",
    )
    .unwrap();
    let env = sandbox.env();
    let mut found = vec![sandbox.found(Source::Aider)];
    let here = Project::read(&env, &sandbox.project(), &found);
    let there = Project::read(&env, &other, &found);
    assert_eq!(there.count(Kind::Chats), 1);
    choose(&mut found, &here, false, &[&there]);
    let titles: Vec<_> = found[0].chats.iter().filter_map(|c| c.title.as_deref()).collect();
    assert_eq!(titles, ["there"]);
    // The file the user's settings name by its full path stays theirs.
    file_to(&found[0], "rules/aider-style.md");
}

// ---------------------------------------------------------------- OpenClaw

#[tokio::test]
async fn openclaw_brings_its_setup_and_workspace_without_printing_a_secret() {
    let sandbox = Sandbox::new("openclaw");
    let found = sandbox.found(Source::Openclaw);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    assert_eq!(
        found.roles[0].chain,
        ["anthropic/claude-sonnet-4-5", "local/small"]
    );
    let keys: Vec<(&str, &str)> = found
        .keys
        .iter()
        .map(|k| (k.provider.as_str(), k.key.expose()))
        .collect();
    assert_eq!(
        keys,
        [("anthropic", "test-key-anthropic"), ("local", "test-key-local")]
    );
    // A `!` value is no command to run.
    assert!(
        found
            .providers
            .iter()
            .all(|p| p.settings.api_key_command.is_none())
    );
    for rule in ["rules/openclaw-agents.md", "rules/openclaw-soul.md"] {
        file_to(&found, rule);
    }
    file_to(&found, "skills/brew");
    let memories: Vec<&str> = found.memories.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        memories,
        ["Writes Rust.", "The server is called tern.", "Moved the docs."]
    );
    let docs = found.servers.iter().find(|s| s.name == "docs").unwrap();
    assert_eq!(docs.timeout, Some(2));
    assert_eq!(docs.entry["includeTools"][0], "search_*");
    // An exclusion azazel could not keep leaves the server out.
    assert!(!found.servers.iter().any(|s| s.name == "guarded"));
    assert!(lossy(&found, "server__tool"), "{:?}", found.lossy);
    assert_eq!(found.logins[0].provider, "openai-codex");
    assert!(found.chats.is_empty());
    for named in [
        "channels",
        "thinkingDefault",
        "helper",
        "sslVerify",
        "auth_profile_store",
        "chats",
    ] {
        assert!(lossy(&found, named), "{named}: {:?}", found.lossy);
    }
    let report = sandbox.migrate(Source::Openclaw, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
}

// ---------------------------------------------------------------- Antigravity CLI

#[tokio::test]
async fn antigravity_brings_its_own_files_without_printing_a_secret() {
    let sandbox = Sandbox::new("antigravity");
    let found = sandbox.found(Source::Antigravity);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    for to in [
        "rules/antigravity-agents.md",
        "rules/antigravity/style.md",
        "rules/antigravity-agent/old.md",
        "skills/tidy",
        "skills/ship",
        "skills/old",
    ] {
        file_to(&found, to);
    }
    // Its copy of the file Gemini CLI reads is not taken again.
    assert!(
        !found
            .files
            .iter()
            .any(|f| f.to.ends_with("antigravity-gemini.md"))
    );
    // `trigger` would be a regular expression to azazel.
    assert!(!text_of(&found, "rules/antigravity/tests.md").contains("trigger"));
    let docs = &found.servers[0];
    assert_eq!(docs.timeout, Some(30));
    assert_eq!(docs.entry["includeTools"][0], "search");
    assert_eq!(docs.entry["excludeTools"][0], "delete");
    for named in ["keyring", "conversations", "hooks", "permissions", "tools"] {
        assert!(lossy(&found, named), "{named}: {:?}", found.lossy);
    }
    let report = sandbox.migrate(Source::Antigravity, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
}

#[test]
fn a_tool_limit_that_cannot_be_read_leaves_the_server_out() {
    let sandbox = Sandbox::new("antigravity");
    for limit in [
        r#""enabledTools": []"#,
        r#""enabledTools": null"#,
        r#""enabledTools": "search""#,
        r#""enabledTools": [1]"#,
        r#""disabledTools": "delete""#,
    ] {
        std::fs::write(
            sandbox.path("home/.gemini/config/mcp_config.json"),
            format!(r#"{{ "mcpServers": {{ "docs": {{ "command": "docs-server", {limit} }} }} }}"#),
        )
        .unwrap();
        let found = sandbox.found(Source::Antigravity);
        assert!(found.servers.is_empty(), "{limit}");
        assert!(lossy(&found, "server docs"), "{limit}: {:?}", found.lossy);
    }

    let sandbox = Sandbox::new("openclaw");
    let server = |filter: &str| {
        std::fs::write(
            sandbox.path("home/.openclaw/openclaw.json"),
            format!(
                r#"{{ "mcp": {{ "servers": {{ "docs": {{ "command": "d", "toolFilter": {filter} }} }} }} }}"#
            ),
        )
        .unwrap();
        sandbox.found(Source::Openclaw).servers.pop()
    };
    let docs = server(r#"{ "exclude": [" delete "] }"#).unwrap();
    assert_eq!(docs.entry["excludeTools"], serde_json::json!(["delete"]));
    assert!(server(r#"{ "exclude": ["delete?"] }"#).is_none());
}

#[test]
fn antigravity_and_gemini_cli_share_a_directory_and_nothing_else() {
    let sandbox = Sandbox::new("antigravity");
    let gemini = sandbox.found(Source::Gemini);
    let ours = sandbox.found(Source::Antigravity);
    for file in &gemini.files {
        assert!(
            !ours.files.iter().any(|other| other.from == file.from),
            "{file:?}"
        );
    }
    assert!(
        ours.servers
            .iter()
            .all(|s| !gemini.servers.iter().any(|g| g.name == s.name))
    );

    std::fs::remove_dir_all(sandbox.path("home/.gemini/config")).unwrap();
    std::fs::remove_dir_all(sandbox.path("home/.gemini/antigravity-cli")).unwrap();
    assert!(antigravity::scan(&sandbox.env(), &sandbox.project()).is_none());
}

// ---------------------------------------------------------------- GitHub Copilot CLI

#[tokio::test]
async fn copilot_brings_its_setup_without_printing_a_secret() {
    let sandbox = Sandbox::new("copilot");
    let found = sandbox.found(Source::Copilot);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    assert_eq!(Source::parse("copilot-cli"), Some(Source::Copilot));
    for to in [
        "skills/tidy",
        "skills/ship",
        "rules/copilot-instructions.md",
        "rules/copilot/lang/rust.md",
    ] {
        file_to(&found, to);
    }
    // Named after its file, and no more tools than it had.
    let reviewer = text_of(&found, "agents/reviewer.md");
    assert!(
        reviewer.contains("name: reviewer") && reviewer.contains("grep"),
        "{reviewer}"
    );
    assert!(!text_of(&found, "agents/planner.md").contains("tools"));
    let server = |name: &str| found.servers.iter().find(|s| s.name == name);
    let docs = server("docs").unwrap();
    assert_eq!(docs.entry["includeTools"][0], "search");
    assert_eq!(docs.entry["env"]["OTHER"], "${OTHER_TOKEN}");
    assert!(server("open").unwrap().entry.get("includeTools").is_none());
    assert!(server("shut").is_none());
    assert!(matches!(server("local").unwrap().scope, Scope::Project(_)));
    assert!(
        found
            .in_place
            .iter()
            .any(|i| i.path.ends_with("copilot-instructions.md"))
    );
    for named in [
        "extra",
        "shut",
        "logged_in_users",
        "model",
        "chats",
        "azazel login",
    ] {
        assert!(lossy(&found, named), "{named}: {:?}", found.lossy);
    }
    let report = sandbox.migrate(Source::Copilot, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
}

// ---------------------------------------------------------------- Cloudroom

#[tokio::test]
async fn cloudroom_brings_its_skills_once_and_names_where_chats_come_from() {
    let sandbox = Sandbox::new("cloudroom");
    let found = sandbox.found(Source::Cloudroom);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    assert_eq!(found.count(Kind::Skills), 2);
    let deploy = found.files.iter().find(|f| f.to.ends_with("deploy")).unwrap();
    assert!(
        deploy.from.starts_with(sandbox.path("home/.cloudroom")),
        "{deploy:?}"
    );
    assert!(lossy(&found, "OpenCode"), "{:?}", found.lossy);
    let report = sandbox.migrate(Source::Cloudroom, &everything()).await;
    assert_eq!(
        report.of(Source::Cloudroom, Kind::Skills, Status::Imported).len(),
        2
    );
}

// ---------------------------------------------------------------- several projects

/// A project with a command of its own for pi.
fn project_with_command(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join(".pi/prompts")).unwrap();
    std::fs::write(dir.join(".pi/prompts").join(format!("{name}.md")), "Do it.\n").unwrap();
}

/// A conversation of Codex held in `cwd`, which is all that makes it a project Codex knows.
fn codex_knows(home: &Path, cwds: &[&Path]) {
    let sessions = home.join(".codex/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    for (n, cwd) in cwds.iter().enumerate() {
        let meta = serde_json::json!({"type": "session_meta", "payload": {"id": n.to_string(), "cwd": cwd}});
        std::fs::write(sessions.join(format!("rollout-{n}.jsonl")), format!("{meta}\n")).unwrap();
    }
}

/// The same directory under another name: in other case on Windows, through a link elsewhere.
fn other_name(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(dir.to_string_lossy().to_uppercase());
    #[cfg(not(windows))]
    {
        let link = dir.with_extension("link");
        std::os::unix::fs::symlink(dir, &link).unwrap();
        link
    }
}

#[test]
fn known_projects_are_the_roots_that_exist_and_have_something() {
    let sandbox = Sandbox::new("pi");
    let mut env = sandbox.env();
    env.temp.push(sandbox.path("systemp"));
    let listed = sandbox.path("listed");
    let held = sandbox.path("held");
    let temporary = env.temp[0].join("scratch");
    let system = env.temp[1].join("scratch");
    // A worktree azazel made is its project.
    let worktree = held.join(".azazel/worktrees/w");
    for (dir, name) in [
        (&listed, "a"),
        (&held, "b"),
        (&temporary, "c"),
        (&env.home, "d"),
        (&system, "e"),
        (&worktree, "f"),
    ] {
        project_with_command(dir, name);
    }
    let bare = sandbox.path("bare");
    std::fs::create_dir_all(bare.join(".git")).unwrap();
    std::fs::create_dir_all(held.join("src")).unwrap();
    // Twice in one project, once below its root; then what is not to be taken.
    codex_knows(
        &env.home,
        &[
            &held,
            &held.join("src"),
            &worktree,
            &other_name(&held),
            &temporary,
            &system,
            &env.home,
            &other_name(&env.home),
            &bare,
            &sandbox.path("gone"),
        ],
    );
    let state = serde_json::json!({"projects": {listed.to_string_lossy(): {}}});
    std::fs::write(env.home.join(".claude.json"), state.to_string()).unwrap();

    let found = scan(&env, &sandbox.project(), &Source::ALL);
    let dirs: Vec<PathBuf> = known_projects(&env, &sandbox.paths(), &found)
        .into_iter()
        .map(|project| project.dir)
        .collect();
    let canonical = azazel_core::paths::canonical;
    assert_eq!(dirs, [canonical(&held), canonical(&listed)]);
}

#[tokio::test]
async fn several_projects_are_brought_over_and_one_that_fails_stops_nothing() {
    let sandbox = Sandbox::new("pi");
    let env = sandbox.env();
    let broken = sandbox.path("broken");
    let fine = sandbox.path("fine");
    project_with_command(&broken, "one");
    project_with_command(&fine, "two");
    // A file where its `.azazel` directory would go.
    std::fs::write(broken.join(".azazel"), "").unwrap();

    let mut found = scan(&env, &sandbox.project(), &[Source::Pi]);
    let here = Project::read(&env, &sandbox.project(), &found);
    let others = [
        Project::read(&env, &broken, &found),
        Project::read(&env, &fine, &found),
    ];
    choose(&mut found, &here, false, &[&others[0], &others[1]]);
    let report = migrate(&sandbox.paths(), &found, &everything()).await;

    assert_eq!(report.count(Status::Failed), 1, "{}", report.render());
    let failed = report.of(Source::Pi, Kind::Commands, Status::Failed)[0];
    assert!(failed.contains("broken"), "{failed}");
    assert!(fine.join(".azazel/commands/two.md").is_file());
    // The project that was left out gets nothing.
    assert!(!sandbox.path("project/.azazel/commands").exists());
}

#[test]
fn a_note_about_the_user_stays_when_the_same_note_about_a_project_goes() {
    let sandbox = Sandbox::new("pi");
    let env = sandbox.env();
    let server = r#"{"mcpServers": {"same": {"command": "x", "auth": "oauth"}}}"#;
    for dir in [env.home.join(".pi/agent"), sandbox.path("project/.pi")] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mcp.json"), server).unwrap();
    }
    let about = |found: &[Found]| -> Vec<Option<PathBuf>> {
        let notes = found[0]
            .lossy
            .iter()
            .filter(|note| note.text.contains("server same"));
        notes.map(|note| note.project.clone()).collect()
    };
    let mut found = scan(&env, &sandbox.project(), &[Source::Pi]);
    assert_eq!(about(&found), [None, Some(sandbox.project())]);
    let here = Project::read(&env, &sandbox.project(), &found);
    choose(&mut found, &here, false, &[]);
    assert_eq!(about(&found), [None]);
}

#[test]
fn claude_servers_kept_for_a_project_are_found_under_its_other_name() {
    let sandbox = Sandbox::new("claude");
    let env = sandbox.env();
    let project = sandbox.path("linked");
    std::fs::create_dir_all(&project).unwrap();
    let state = serde_json::json!({"projects": {
        other_name(&project).to_string_lossy(): {"mcpServers": {"linked-one": {"command": "x"}}}
    }});
    std::fs::write(env.home.join(".claude.json"), state.to_string()).unwrap();
    let found = scan(&env, &project, &[Source::Claude]);
    assert!(found[0].servers.iter().any(|server| server.name == "linked-one"));
}

#[test]
fn gemini_settings_and_resources_are_found() {
    let sandbox = Sandbox::new("gemini");
    std::fs::write(
        sandbox.path("home/.gemini/commands/broken.toml"),
        "prompt = \"unterminated\n",
    )
    .unwrap();
    let found = sandbox.found(Source::Gemini);

    assert_eq!(found.roles[0].chain, ["google/gemini-2.5-pro"]);
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("accept-edits")
    );
    assert_eq!(
        found
            .keys
            .iter()
            .map(|key| key.provider.as_str())
            .collect::<Vec<_>>(),
        ["google"]
    );
    assert_eq!(found.logins[0].provider, "google-gemini-cli");
    let notes = found
        .servers
        .iter()
        .find(|server| server.name == "notes")
        .unwrap();
    assert_eq!(notes.timeout, Some(30));
    assert_eq!(notes.entry["env"]["NOTES_DIR"], "${HOME}/notes");
    assert!(found.servers.iter().any(|server| server.name == "tickets"));

    let commit = text_of(&found, "commands/git/commit.md");
    assert!(commit.contains("Commit this: $ARGUMENTS"), "{commit}");
    assert!(text_of(&found, "commands/ship.md").contains("Ship $ARGUMENTS"));
    let agent = text_of(&found, "agents/flaky-finder.md");
    assert!(
        agent.contains("shell") && !agent.contains("run_shell_command"),
        "{agent}"
    );
    assert!(text_of(&found, "rules/gemini-gemini.md").contains("short sentences"));
    file_to(&found, "skills/release-notes");
    file_to(&found, "skills/deploy");
    assert!(found.in_place.iter().any(|item| item.path.ends_with("GEMINI.md")));
    assert!(
        found
            .memories
            .iter()
            .any(|memory| memory.text.contains("make test"))
    );

    assert!(
        found
            .problems
            .iter()
            .any(|problem| problem.contains("broken.toml"))
    );
    for needle in [
        "trust",
        "hooks",
        "encrypted",
        "`!{...}`",
        "could not be recovered",
    ] {
        assert!(
            lossy(&found, needle)
                || found
                    .files
                    .iter()
                    .any(|item| item.notes.iter().any(|n| n.contains(needle))),
            "{needle}: {:?}",
            found.lossy
        );
    }
}

#[cfg(windows)]
#[test]
fn a_gemini_hash_directory_is_recovered_from_a_path_listed_in_lower_case() {
    let sandbox = Sandbox::new("gemini");
    let project = azazel_core::paths::canonical(&sandbox.path("project"));
    let text = project.to_string_lossy().into_owned();
    let chats = sandbox
        .path("home/.gemini/tmp")
        .join(super::gemini::sha256_hex(&text))
        .join("chats");
    std::fs::create_dir_all(&chats).unwrap();
    std::fs::write(chats.join("session-old-case.jsonl"), "{\"sessionId\":\"case\"}\n").unwrap();
    std::fs::write(
        sandbox.path("home/.gemini/projects.json"),
        serde_json::json!({ "projects": { (text.to_lowercase()): "gone" } }).to_string(),
    )
    .unwrap();

    let dirs = super::gemini::known_dirs(&sandbox.env());
    assert!(dirs.contains(&project), "{dirs:?}");
}

#[test]
fn a_gemini_chat_is_replayed_through_its_rewind_and_compaction() {
    let sandbox = Sandbox::new("gemini");
    let found = sandbox.found(Source::Gemini);
    let of = |id: &str| found.chats.iter().find(|chat| chat.id.contains(id)).unwrap();

    let chat = read_chat(&found, of("abcd1234")).unwrap();
    // What the compaction took out, the summary, what it kept, and what came after; the
    // rewound exchange is gone.
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: Fix the typo",
            "assistant: <thinking> | Done. | <call replace>",
            "result c1: edited",
            "compaction keeping 0: <state_snapshot>\nThe typo was fixed.\n</state_snapshot>",
            "user: Now the other file",
            "assistant: Done too.",
            "user: Run the tests",
            "assistant: They pass.",
        ]
    );
    assert_eq!(chat.title.as_deref(), Some("Typo fix"));
    assert_eq!(chat.agents[0].0, "tester-sub1");

    // The older layout: one JSON object, under a directory named by the hash of its path.
    let old = of("old00001");
    assert_eq!(old.cwd.as_deref(), Some(Path::new("/work/old")));
    let old = read_chat(&found, old).unwrap();
    assert!(
        old.turns
            .iter()
            .any(|turn| matches!(&turn.kind, TurnKind::ToolResult { is_error: true, .. }))
    );
    assert_eq!(of("lost0001").cwd, None);
}

#[tokio::test]
async fn a_gemini_migration_keeps_keys_out_of_the_report_and_runs_once() {
    let sandbox = Sandbox::new("gemini");
    let report = sandbox.migrate(Source::Gemini, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    assert_eq!(sandbox.keys().keys().collect::<Vec<_>>(), ["google"]);
    let again = sandbox.migrate(Source::Gemini, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}

#[test]
fn qwen_settings_and_resources_are_found() {
    let sandbox = Sandbox::new("qwen");
    std::fs::write(
        sandbox.path("home/.qwen/commands/broken.toml"),
        "prompt = \"unterminated\n",
    )
    .unwrap();
    let found = sandbox.found(Source::Qwen);

    // An address of its own makes a provider of its own, beside the built-in one.
    assert_eq!(found.roles[0].chain, ["qwen-openai/qwen3-coder"]);
    let gate = found.providers.iter().find(|p| p.id == "qwen-openai").unwrap();
    assert_eq!(
        gate.settings.base_url.as_deref(),
        Some("https://gate.example.com/v1")
    );
    assert_eq!(gate.settings.api_key, None);
    let builtin = found.providers.iter().find(|p| p.id == "anthropic").unwrap();
    assert_eq!(builtin.settings.api, None);
    assert_eq!(
        found
            .keys
            .iter()
            .map(|key| key.provider.as_str())
            .collect::<Vec<_>>(),
        ["qwen-openai"]
    );
    assert_eq!(found.logins[0].provider, "qwen-portal");
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    let events = found.servers.iter().find(|s| s.name == "events").unwrap();
    assert_eq!(events.entry["type"], "sse");
    assert!(found.servers.iter().any(|s| s.name == "tickets"));

    assert!(text_of(&found, "commands/explain.md").contains("Explain $ARGUMENTS simply."));
    assert!(text_of(&found, "commands/ship.md").contains("Ship $ARGUMENTS"));
    let agent = text_of(&found, "agents/reader.md");
    assert!(
        agent.contains("shell") && !agent.contains("run_shell_command"),
        "{agent}"
    );
    for to in ["skills/changelog", "rules/qwen-qwen.md", "rules/qwen/style.md"] {
        file_to(&found, to);
    }
    let memories: Vec<&str> = found.memories.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(memories, ["The user likes short replies."]);
    assert!(found.problems.iter().any(|p| p.contains("broken.toml")));
    assert!(lossy(&found, "SOME_FLAG"), "{:?}", found.lossy);
}

#[test]
fn a_qwen_chat_is_read_along_its_branch_and_through_its_compaction() {
    let sandbox = Sandbox::new("qwen");
    let found = sandbox.found(Source::Qwen);
    let chat = read_chat(&found, &found.chats[0]).unwrap();

    assert_eq!(chat.title.as_deref(), Some("Flag rename"));
    // The exchange that was rewound is on a branch that was left.
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: Rename the flag",
            "assistant: <thinking> | <call edit> | <call run_shell_command>",
            "result q1: ok",
            "result q2 (failed): no ls",
            "compaction keeping 0: The flag was renamed.",
            "user: Run the tests",
            "assistant: They pass.",
        ]
    );
    assert_eq!(chat.agents[0].0, "doc-reader-reader1");
}

#[tokio::test]
async fn a_qwen_migration_keeps_keys_out_of_the_report_and_runs_once() {
    let sandbox = Sandbox::new("qwen");
    let report = sandbox.migrate(Source::Qwen, &everything()).await;
    assert_eq!(report.count(Status::Failed), 0, "{}", report.render());
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    assert_eq!(sandbox.keys().keys().collect::<Vec<_>>(), ["qwen-openai"]);
    let again = sandbox.migrate(Source::Qwen, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}
// ---------------------------------------------------------------- Kimi CLI

#[test]
fn kimi_config_resources_and_sign_ins_are_found() {
    let sandbox = Sandbox::new("kimi");
    let found = sandbox.found(Source::Kimi);
    assert!(found.problems.is_empty(), "{:?}", found.problems);

    assert_eq!(found.roles[0].chain, ["corp/big-1"]);
    let corp = &found.providers[0];
    assert_eq!(
        (corp.id.as_str(), corp.settings.api),
        ("corp", Some(WireApi::OpenAiResponses))
    );
    assert_eq!(corp.settings.headers["X-Org"], "eng");
    assert_eq!(corp.models[0].1.context_window, Some(200_000));
    assert_eq!(found.providers.len(), 1, "the sign-in's provider is azazel's own");
    assert_eq!(found.keys[0].provider, "corp");
    assert_eq!(found.logins[0].provider, "kimi-code");
    assert!(lossy(&found, "provider corp: `env`"));
    assert!(lossy(&found, "provider odd"));
    assert!(lossy(&found, "default_thinking, theme"));
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    assert_eq!(found.servers.len(), 2);
    assert_eq!(file_to(&found, "skills/changelog").kind, Kind::Skills);
    assert!(lossy(&found, "a skill in one file"));
    assert_eq!(file_to(&found, "skills/shared").scope, Scope::Home);
    assert!(text_of(&found, "rules/kimi-agents.md").contains("Run the tests"));
    assert_eq!(
        file_to(&found, "skills/release").scope,
        Scope::Project(sandbox.project())
    );

    let chats: Vec<(&str, Option<&str>)> = found
        .chats
        .iter()
        .map(|chat| (chat.id.as_str(), chat.title.as_deref()))
        .collect();
    assert_eq!(chats, [("s0", Some("first")), ("s1", Some("Parser fix"))]);
    assert_eq!(found.chats[1].cwd.as_deref(), Some(Path::new("/work/api")));
}

#[test]
fn a_kimi_session_is_read_across_compactions_and_checkpoints() {
    let sandbox = Sandbox::new("kimi");
    let found = sandbox.found(Source::Kimi);
    let chat = read_chat(&found, &found.chats[1]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: Fix the parser",
            "assistant: <thinking> | <call ReadFile>",
            "result c1: <system>1 lines read.</system> | fn parse() {}",
            "assistant: The parser handles empty input now.",
            "compaction keeping 1: The parser was fixed for empty input.",
            "user: and add a test | <image/png>",
            "assistant: <call Shell>",
            "result c2 (failed): <system>ERROR: Command failed with exit code: 1.</system>",
        ]
    );
    assert_eq!(chat.created, Some("2026-01-01T00:00:00Z".parse().unwrap()));
    assert_eq!(chat.turns[0].at, chat.created);
    assert_eq!(spoken(&chat.agents[0].1.turns)[1], "assistant: tests/empty.rs");

    // The older layout, where the session went back and took another way.
    let old = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&old.turns),
        ["user: first", "assistant: one", "user: third"]
    );
    assert_eq!(old.dropped, ["2 turns that were undone"]);
}

#[tokio::test]
async fn a_kimi_migration_renames_the_tools_keeps_secrets_and_runs_once() {
    let sandbox = Sandbox::new("kimi");
    std::fs::write(sandbox.path("home/.kimi/mcp.json"), "{ not json").unwrap();
    let report = sandbox.migrate(Source::Kimi, &everything()).await;
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    assert!(
        report.render().contains("mcp.json: not valid JSON"),
        "{}",
        report.render()
    );
    assert_eq!(sandbox.keys().keys().collect::<Vec<_>>(), ["corp"]);

    let cwd = "/work/api";
    let sessions = sandbox.sessions(cwd);
    assert_eq!(sessions.len(), 2);
    let text: String = sessions
        .iter()
        .map(|session| std::fs::read_to_string(&session.path).unwrap())
        .collect();
    assert!(text.contains("\"name\":\"read\"") && text.contains("\"name\":\"shell\""));
    assert!(!text.contains("ReadFile"));

    let again = sandbox.migrate(Source::Kimi, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}
// ---------------------------------------------------------------- Mistral Vibe

#[test]
fn vibe_config_resources_and_sign_ins_are_found() {
    let sandbox = Sandbox::new("vibe");
    let found = sandbox.found(Source::Vibe);
    // Only the damaged session store.
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);

    assert_eq!(found.roles[0].chain, ["corp/big-1"]);
    let corp = &found.providers[0];
    assert_eq!(corp.settings.api, Some(WireApi::OpenAiResponses));
    assert_eq!(corp.settings.headers["X-Org"], "eng");
    assert_eq!(corp.models[0].1.context_window, Some(200_000));
    assert_eq!(found.providers.len(), 1, "Mistral is azazel's own");
    assert_eq!(found.keys[0].provider, "corp");
    assert!(lossy(&found, "OTHER_SECRET"));
    assert!(lossy(&found, "MISTRAL_API_KEY not in .env"));
    assert_eq!(found.logins[0].provider, "mistral");
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    let names: Vec<&str> = found.servers.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(names, ["docs", "files", "local"]);
    assert_eq!(
        found.servers[0].entry["headers"]["Authorization"],
        "Bearer ${DOCS_TOKEN}"
    );
    assert_eq!(found.servers[1].entry["args"][1], "/data");
    let reviewer = text_of(&found, "agents/reviewer.md");
    assert!(
        reviewer.contains("Review what changed.") && reviewer.contains("shell"),
        "{reviewer}"
    );
    // A prompt id that leaves the prompts directory reads nothing.
    assert!(!text_of(&found, "agents/escape.md").contains("test-key"));
    assert_eq!(
        file_to(&found, "skills/release").scope,
        Scope::Project(sandbox.project())
    );
    assert!(text_of(&found, "rules/vibe-agents.md").contains("Keep answers short"));

    let chats: Vec<(&str, Option<&str>)> = found
        .chats
        .iter()
        .map(|chat| (chat.id.as_str(), chat.title.as_deref()))
        .collect();
    assert_eq!(
        chats,
        [
            ("s-unified", Some("Add paging")),
            ("aaaaaaaa-1", Some("Fix the parser"))
        ]
    );
}

#[test]
fn vibe_sessions_are_read_in_both_layouts() {
    let sandbox = Sandbox::new("vibe");
    let found = sandbox.found(Source::Vibe);
    let unified = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&unified.turns),
        [
            "user: Add paging",
            "assistant: <thinking> | <call read_file>",
            "result t1: fn list() {}",
            "compaction keeping 0: The list endpoint exists.",
            "assistant: Paging is in.",
            "user: delegate the tests",
            "assistant: <call task>",
            "result t2: done",
        ]
    );
    assert!(unified.dropped.is_empty(), "{:?}", unified.dropped);
    assert_eq!(spoken(&unified.agents[0].1.turns)[1], "assistant: Tests pass.");

    let old = read_chat(&found, &found.chats[1]).unwrap();
    assert_eq!(
        spoken(&old.turns),
        [
            "user: Fix the parser",
            "assistant: <thinking> | <call read_file>",
            "result c1: fn parse() {}",
            "compaction keeping 0: The parser was fixed.",
            "user: and test it",
            "assistant: <call bash>",
            "result c2 (failed): <tool_error>failed</tool_error>",
        ]
    );
    assert_eq!(spoken(&old.agents[0].1.turns)[1], "assistant: tests/empty.rs");
    assert!(
        old.dropped.iter().any(|note| note.starts_with("sub-agent out")),
        "{:?}",
        old.dropped
    );
}

#[tokio::test]
async fn a_vibe_migration_renames_the_tools_keeps_secrets_and_runs_once() {
    let sandbox = Sandbox::new("vibe");
    let report = sandbox.migrate(Source::Vibe, &everything()).await;
    assert!(!report.render().contains("test-key-"), "{}", report.render());
    assert_eq!(sandbox.keys().keys().collect::<Vec<_>>(), ["corp"]);

    let text: String = ["/work/web", "/work/api"]
        .iter()
        .flat_map(|cwd| sandbox.sessions(cwd))
        .map(|session| std::fs::read_to_string(&session.path).unwrap())
        .collect();
    assert!(text.contains("\"name\":\"read\"") && text.contains("\"name\":\"shell\""));
    assert!(!text.contains("read_file"));

    let again = sandbox.migrate(Source::Vibe, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}
// ---------------------------------------------------------------- DeepSeek TUI

#[test]
fn deepseek_config_resources_and_sign_ins_are_found() {
    let sandbox = Sandbox::new("deepseek");
    let found = sandbox.found(Source::Deepseek);
    // Only the session that is cut off.
    assert_eq!(found.problems.len(), 1, "{:?}", found.problems);

    assert_eq!(found.roles[0].chain, ["corp/big-1"]);
    let corp = &found.providers[0];
    assert_eq!(corp.settings.api, Some(WireApi::OpenAiChat));
    assert_eq!(corp.settings.headers["X-Org"], "eng");
    assert_eq!(corp.models.len(), 2);
    let mut keys: Vec<&str> = found.keys.iter().map(|key| key.provider.as_str()).collect();
    keys.sort();
    assert_eq!(keys, ["corp", "deepseek"]);
    assert!(lossy(&found, "lost: the key is in the system keyring"));
    assert_eq!(found.logins[0].provider, "openai-codex");
    assert_eq!(
        setting(&found, "permissions.mode").unwrap().as_str(),
        Some("auto")
    );
    assert!(lossy(&found, "sandbox_mode"));
    assert_eq!(found.servers[0].entry["type"], "sse");
    assert_eq!(found.servers[1].entry["excludeTools"][0], "rm");
    assert_eq!(found.servers[1].timeout, Some(90));
    assert_eq!(file_to(&found, "skills/changelog").kind, Kind::Skills);
    assert_eq!(file_to(&found, "commands/review.md").kind, Kind::Commands);
    // Not yet moved out of the older project directory.
    assert_eq!(
        file_to(&found, "commands/ship.md").scope,
        Scope::Project(sandbox.project())
    );
    assert!(text_of(&found, "agents/scout.md").contains("Read, do not edit."));
    assert!(lossy(&found, "cannot be a file name"));
    assert_eq!(found.memories.len(), 2);
    assert!(text_of(&found, "rules/codewhale-agents.md").contains("Keep answers short"));
    assert_eq!(
        file_to(&found, "skills/release").scope,
        Scope::Project(sandbox.project())
    );

    let chats: Vec<(&str, Option<&str>)> = found
        .chats
        .iter()
        .map(|chat| (chat.id.as_str(), chat.title.as_deref()))
        .collect();
    // The session in both directories is the newer directory's, listed once.
    assert_eq!(chats, [("s1", Some("Parser fix")), ("s0", Some("Old one"))]);
}

#[test]
fn a_deepseek_session_is_read_with_its_compaction() {
    let sandbox = Sandbox::new("deepseek");
    let found = sandbox.found(Source::Deepseek);
    let chat = read_chat(&found, &found.chats[0]).unwrap();
    assert_eq!(
        spoken(&chat.turns),
        [
            "user: Fix the parser",
            "compaction keeping 1: Codewhale handoff note. The parser was fixed.",
            "user: and add a test | <image/png>",
            "assistant: <thinking> | <call read_file>",
            "result c1: fn parse() {}",
            "assistant: <call exec_shell>",
            "result c2 (failed): 1 failed",
            "assistant: The test fails bec",
        ]
    );
}

#[tokio::test]
async fn a_deepseek_migration_renames_the_tools_keeps_secrets_and_runs_once() {
    let sandbox = Sandbox::new("deepseek");
    let report = sandbox.migrate(Source::Deepseek, &everything()).await;
    assert!(!report.render().contains("test-key-"), "{}", report.render());

    let text: String = sandbox
        .sessions("/work/api")
        .iter()
        .map(|session| std::fs::read_to_string(&session.path).unwrap())
        .collect();
    assert!(text.contains("\"name\":\"read\"") && text.contains("\"name\":\"shell\""));
    assert!(!text.contains("exec_shell"));

    let again = sandbox.migrate(Source::Deepseek, &everything()).await;
    assert_eq!(again.count(Status::Imported), 0, "{}", again.render());
}
#[test]
fn a_vibe_session_kept_as_a_log_is_read_from_its_newest_checkpoint() {
    let sandbox = Sandbox::new("vibe");
    let dir = "home/.vibe/logs/session/unified/s-log";
    let put = |name: &str, body: String| {
        let path = sandbox.path(&format!("{dir}/{name}"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    let message = |id: &str, role: &str, text: &str| {
        serde_json::json!({ "type": "message", "id": id, "role": role,
                            "content": [{ "type": "text", "text": text }] })
    };
    put("CURRENT", r#"{"session_id":"s-log","layout":"log"}"#.to_string());
    put(
        "documents/runtime.json",
        r#"{"session_metadata":{"session_id":"s-log","root_session_id":"s-log","cwd":"/work/log"}}"#
            .to_string(),
    );
    let history =
        serde_json::json!({ "snapshot": { "history": { "entries": [message("m1", "user", "Ship it")] } } });
    put("documents/projection.json", history.to_string());
    let checkpoint = serde_json::json!({ "type": "checkpoint", "payload": {
        "runtime_state": { "path": "runtime.json" }, "projection_state": { "path": "projection.json" } } });
    let stale = serde_json::json!({ "type": "projection_delta", "payload": { "delta": [
        { "op": "append_entry", "entry": message("m0", "user", "before the checkpoint") } ] } });
    let after = serde_json::json!({ "type": "projection_delta", "payload": { "delta": [
        { "op": "append_entry", "entry": message("m2", "assistant", "Shipped.") } ] } });
    put(
        "logs/0000000000000001-00000000000000000000000000000000.jsonl",
        format!("{stale}\n{checkpoint}\n{after}\n"),
    );

    let found = sandbox.found(Source::Vibe);
    let listed = found.chats.iter().find(|chat| chat.id == "s-log").unwrap();
    assert_eq!(listed.cwd.as_deref(), Some(Path::new("/work/log")));
    let chat = read_chat(&found, listed).unwrap();
    assert_eq!(spoken(&chat.turns), ["user: Ship it", "assistant: Shipped."]);
}
