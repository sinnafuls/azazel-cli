//! `/swarm` through the binary: two parts, one after the other, to uncommitted changes.

use assert_cmd::Command;
use serde_json::{Value, json};

use crate::common::{call, git, stderr, stdout, text};

fn write(id: &str, path: &str) -> Value {
    call(id, "write", json!({ "path": path, "content": "made\n" }))
}

#[test]
fn a_swarm_run_reaches_the_users_tree_as_uncommitted_changes() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let agents = project.join(".azazel/agents");
    std::fs::create_dir_all(&agents).unwrap();
    for name in ["pa", "pb"] {
        let agent = format!(
            "---\nname: {name}\ndescription: Builds a part.\nmodel: mock/{name}\ntools: read, write\n---\nBuild.\n"
        );
        std::fs::write(agents.join(format!("{name}.md")), agent).unwrap();
    }
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["config", "user.name", "t"]);
    git(&project, &["config", "user.email", "t@example.com"]);
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-qm", "start"]);

    let part = |id: &str, agent: &str, after: &[&str], check: &str| {
        json!({ "id": id, "title": id, "brief": format!("write {id}/x.txt"), "owns": [format!("{id}/**")],
                "depends_on": after, "checks": [check], "agent": agent })
    };
    let plan = json!({
        "goal": "two folders",
        "parts": [
            part("a", "pa", &[], "test -f a/x.txt"),
            // Passes only when it starts from a tree that holds the first part.
            part("b", "pb", &["a"], "test -f a/x.txt -a -f b/x.txt"),
        ],
    });
    let script = dir.path().join("script.json");
    let steps = json!({
        "lead": [
            call("s", "swarm", json!({ "action": "start", "plan": plan })),
            text("The swarm runs."),
            call("f", "swarm", json!({ "action": "finish" })),
            text("Applied."),
        ],
        "pa": [write("w1", "a/x.txt"), text("a is built")],
        "pb": [write("w2", "b/x.txt"), text("b is built")],
        "verifier": [text("Both are there.\n```json\n{\"pass\": true, \"failures\": []}\n```")],
    });
    std::fs::write(&script, steps.to_string()).unwrap();

    let output = Command::cargo_bin("azazel")
        .unwrap()
        .env("AZAZEL_HOME", dir.path().join("home"))
        .env("AZAZEL_MOCK_SCRIPT", &script)
        .args(["-p", "--mode", "bypass", "--trust", "--no-memory"])
        .args(["--set", "session.auto_name=false"])
        .args(["--set", "roles.verifier=[\"mock/verifier\"]"])
        .arg("--cwd")
        .arg(&project)
        .arg("/swarm make two folders")
        .timeout(std::time::Duration::from_secs(300))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Applied."), "{}", stdout(&output));

    for file in ["a/x.txt", "b/x.txt"] {
        assert!(project.join(file).is_file(), "{file}: {}", stderr(&output));
    }
    let status = git(&project, &["status", "--porcelain", "-uall"]);
    assert!(
        status.contains("a/x.txt") && status.contains("b/x.txt"),
        "{status}"
    );
    assert_eq!(git(&project, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(git(&project, &["branch", "--list", "azazel/*"]), "");
}
