use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use serde_json::Value;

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

/// A user's home made of the fixture homes of the named harnesses, a project, and an azazel
/// home with nothing in it.
struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new(sources: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/migrate");
        std::fs::create_dir_all(dir.path().join("user")).unwrap();
        for source in sources {
            copy_dir(&fixtures.join(source).join("home"), &dir.path().join("user"));
        }
        std::fs::create_dir_all(dir.path().join("project/.git")).unwrap();
        Sandbox { dir }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// `azazel migrate` as the user whose home the sandbox is.
    fn migrate(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// The same, for a process whose temporary files go to `temp`.
    fn migrate_with_temp(&self, temp: &Path, args: &[&str]) -> Output {
        let mut command = self.command(args);
        for variable in ["TMPDIR", "TMP", "TEMP"] {
            command.env(variable, temp);
        }
        command.output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::cargo_bin("azazel").unwrap();
        command
            .env("AZAZEL_HOME", self.path("azazel"))
            .env("HOME", self.path("user"))
            .env("USERPROFILE", self.path("user"))
            .env_remove("AZAZEL_MOCK_SCRIPT");
        // Nothing of the machine's own harnesses is looked at.
        for variable in [
            "PI_CODING_AGENT_DIR",
            "PI_CODING_AGENT_SESSION_DIR",
            "PI_CONFIG_DIR",
            "OMP_PROFILE",
            "PI_PROFILE",
            "JCODE_HOME",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
        ] {
            command.env_remove(variable);
        }
        command
            .arg("--cwd")
            .arg(self.path("project"))
            .arg("migrate")
            .args(args);
        command
    }

    fn json(&self, relative: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.path(relative)).unwrap()).unwrap()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_dry_run_prints_the_plan_and_a_run_brings_it_over() {
    let sandbox = Sandbox::new(&["pi", "codex"]);

    let plan = sandbox.migrate(&["--dry-run"]);
    assert!(plan.status.success(), "{}", text(&plan.stderr));
    let stdout = text(&plan.stdout);
    assert!(
        stdout.contains("would import  role default = team-gateway/big-model:high"),
        "{stdout}"
    );
    assert!(stdout.contains("Codex CLI ("), "{stdout}");
    assert!(stdout.contains("nothing was written"), "{stdout}");
    // The home holds the log of the run and nothing a migration writes.
    for written in [
        "config.toml",
        "models.yml",
        "auth.json",
        "mcp.json",
        "skills",
        "commands",
        "projects",
    ] {
        assert!(
            !sandbox.path("azazel").join(written).exists(),
            "the dry run wrote {written}"
        );
    }
    // What was found is said before anything is done.
    let stderr = text(&plan.stderr);
    assert!(
        stderr.contains(
            "pi: 3 models and roles, 3 keys and sign-ins, 1 skill, 1 command, 2 MCP servers, 1 rule file"
        ),
        "{stderr}"
    );

    let run = sandbox.migrate(&[]);
    assert!(run.status.success(), "{}", text(&run.stderr));
    let stdout = text(&run.stdout);
    // Keys are stored and never shown; a sign-in is named with what to run.
    let keys = sandbox.json("azazel/auth.json");
    assert_eq!(keys["openrouter"]["key"], "test-key-openrouter");
    assert!(keys.get("anthropic").is_none() && keys.get("openai-codex").is_none());
    assert!(
        !stdout.contains("test-key-") && !text(&run.stderr).contains("test-key-"),
        "{stdout}"
    );
    assert!(stdout.contains("run `azazel login anthropic`"), "{stdout}");
    assert!(stdout.contains("run `azazel login openai-codex`"), "{stdout}");
    // The first source to set a role keeps it.
    assert!(
        stdout.contains("roles.default is already [\"team-gateway/big-model:high\"]"),
        "{stdout}"
    );
    assert!(sandbox.path("azazel/skills/changelog/SKILL.md").is_file());
    assert!(sandbox.path("azazel/commands/draftpr.md").is_file());

    // The configuration it wrote is one azazel starts with, and the conversations are sessions.
    let mut list = Command::cargo_bin("azazel").unwrap();
    let listing = list
        .env("AZAZEL_HOME", sandbox.path("azazel"))
        .arg("--cwd")
        .arg(sandbox.path("project"))
        .args(["sessions", "list", "--all-projects"])
        .output()
        .unwrap();
    let listed = text(&listing.stdout);
    assert!(listing.status.success(), "{}", text(&listing.stderr));
    assert!(listed.contains("imported from pi: Notes review"), "{listed}");
    assert!(
        listed.contains("imported from Codex CLI: Fix the parser"),
        "{listed}"
    );

    let again = sandbox.migrate(&["--only", "chats,keys"]);
    let stdout = text(&again.stdout);
    assert!(stdout.starts_with("pi ("), "{stdout}");
    assert!(stdout.contains("\n0 imported, "), "{stdout}");
    assert!(!stdout.contains("  models\n"), "{stdout}");
}

/// A project directory with a command of its own for pi.
fn project_with_command(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join(".pi/prompts")).unwrap();
    std::fs::write(dir.join(".pi/prompts").join(format!("{name}.md")), "Do it.\n").unwrap();
}

#[test]
fn other_projects_are_named_and_written_into_only_when_asked_for() {
    let sandbox = Sandbox::new(&["pi"]);
    for name in ["project", "one", "two"] {
        project_with_command(&sandbox.path(name), name);
    }
    std::fs::write(
        sandbox.path("two/.pi/mcp.json"),
        r#"{"mcpServers": {"notes": {"command": "notes-server"}}}"#,
    )
    .unwrap();
    // Claude Code lists them, with one that is gone and the home directory.
    let listed: serde_json::Map<String, Value> = ["one", "two", "gone", "user"]
        .iter()
        .map(|name| {
            (
                sandbox.path(name).to_string_lossy().into_owned(),
                Value::Object(Default::default()),
            )
        })
        .collect();
    std::fs::write(
        sandbox.path("user/.claude.json"),
        serde_json::json!({ "projects": listed }).to_string(),
    )
    .unwrap();
    project_with_command(&sandbox.path("user"), "home");
    let written = |name: &str| {
        sandbox
            .path(name)
            .join(".azazel/commands")
            .join(format!("{name}.md"))
    };
    // The sandbox is below the temporary directory, which is never taken for a project: the
    // process is told its temporary files are elsewhere.
    let temp = sandbox.path("temp");
    std::fs::create_dir_all(&temp).unwrap();
    let run = |args: &[&str]| {
        let output = sandbox.migrate_with_temp(&temp, args);
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    };

    let stdout = run(&["--from", "pi,claude"]);
    assert!(written("project").is_file());
    assert!(!sandbox.path("one/.azazel").exists() && !sandbox.path("two/.azazel").exists());
    let named = stdout
        .split("other projects have things of their own")
        .nth(1)
        .expect(&stdout);
    assert!(named.contains("one: 1 command\n"), "{stdout}");
    assert!(named.contains("two: 1 command, 1 MCP server\n"), "{stdout}");
    assert!(named.contains("--all-projects"), "{stdout}");
    assert!(!named.contains("gone") && !named.contains("user"), "{stdout}");

    let stdout = run(&["--from", "pi,claude", "--all-projects"]);
    assert!(written("one").is_file() && written("two").is_file());
    assert!(!sandbox.path("user/.azazel").exists(), "{stdout}");
    assert!(sandbox.path("two/.azazel/mcp.json").is_file());
    // Nothing was trusted on the way.
    assert!(!sandbox.path("azazel/trust.json").exists());
    assert!(!stdout.contains("other projects have"), "{stdout}");

    let stdout = run(&["--from", "pi,claude", "--all-projects"]);
    assert!(stdout.contains("\n0 imported, "), "{stdout}");
}

#[test]
fn two_projects_named_are_brought_over_in_one_run() {
    let sandbox = Sandbox::new(&["pi"]);
    for name in ["project", "one", "two"] {
        project_with_command(&sandbox.path(name), name);
    }
    let (one, two) = (sandbox.path("one"), sandbox.path("two"));
    let run = sandbox.migrate(&[
        "--only",
        "commands",
        "--project",
        one.to_str().unwrap(),
        "--project",
        two.to_str().unwrap(),
    ]);
    let stdout = text(&run.stdout);
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert!(one.join(".azazel/commands/one.md").is_file(), "{stdout}");
    assert!(two.join(".azazel/commands/two.md").is_file(), "{stdout}");
    // The one stood in is not one of those named.
    assert!(!sandbox.path("project/.azazel").exists(), "{stdout}");
}
