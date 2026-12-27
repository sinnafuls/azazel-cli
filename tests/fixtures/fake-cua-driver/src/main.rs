//! A stand-in for Cua Driver in `mcp` mode, for the tests of azazel's client of it.
//!
//! It reads `fake.json` in its home, `CUA_DRIVER_RS_HOME`: `version`, `start` (`"hang"`), `linger` (stay
//! after stdin closes) and `calls`, which gives a tool one of `die`, `die_once`, `hang`,
//! `ignore`, `cancellable`, `garbage`, `big`, `huge`, `unsure` (an unconfirmed effect), `once` (the first call works, later ones find the user busy), `raw` (BEL and ESC in the answer's
//! strings are written unescaped), `effect:<effect>:<rung>` (that effect, with that recommended next)
//! or `refuse:<code>`. `state` is what `get_window_state` answers, and `after` what it answers once an action was called. What it was started with goes to
//! `start.json` and every message it gets to `messages.jsonl`.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn main() {
    let cwd = std::env::current_dir().unwrap_or_default();
    // Its files are in its home; where it is started says nothing about that.
    if let Some(home) = std::env::var_os("CUA_DRIVER_RS_HOME") {
        let _ = std::env::set_current_dir(home);
    }
    let script: Value = std::fs::read("fake.json")
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let started = json!({
        "pid": std::process::id(),
        "cwd": cwd,
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "env": std::env::vars().collect::<std::collections::BTreeMap<_, _>>(),
    });
    let _ = std::fs::write("start.json", started.to_string());
    append("starts", &std::process::id().to_string());
    eprintln!("fake driver up");

    // Once a call hangs, nothing further is answered: the driver takes one request at a time.
    let mut stuck = false;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        append("messages.jsonl", &line);
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = &message["id"];
        if message["method"] == "notifications/cancelled" {
            let id = &message["params"]["requestId"];
            if serde_json::from_str::<Value>(&append_of("cancellable"))
                .ok()
                .as_ref()
                == Some(id)
            {
                error(id, "cancelled");
            }
            continue;
        }
        if id.is_null() || stuck || script["start"] == "hang" {
            continue;
        }
        match message["method"].as_str() {
            Some("initialize") => answer(
                id,
                json!({
                    "protocolVersion": message["params"]["protocolVersion"],
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "cua-driver",
                        "version": script["version"].as_str().unwrap_or("0.85.0"),
                    },
                }),
            ),
            Some("tools/list") => answer(id, json!({ "tools": tools() })),
            Some("tools/call") => stuck = call(&script, id, &message["params"]),
            _ => error(id, "unknown method"),
        }
    }
    let _ = std::fs::write("eof", "");
    if script["linger"] == true {
        loop {
            std::thread::park();
        }
    }
}

/// `list_windows` takes no session; `run_script` is a tool azazel must never call.
fn tools() -> Value {
    let tool = |name: &str, properties: Value| json!({ "name": name, "inputSchema": { "type": "object", "properties": properties } });
    let session = json!({ "session": { "type": "string" } });
    json!([
        tool("list_windows", json!({})),
        tool("get_window_state", session.clone()),
        tool("click", session.clone()),
        tool("double_click", session.clone()),
        tool("right_click", session.clone()),
        tool("type_text", session.clone()),
        tool("set_value", session.clone()),
        tool("press_key", session.clone()),
        tool("hotkey", session.clone()),
        tool("scroll", session.clone()),
        tool("drag", session.clone()),
        tool("end_session", session),
        tool("run_script", json!({})),
    ])
}

/// Answers a call as the script says; true when the driver is stuck in it.
fn call(script: &Value, id: &Value, params: &Value) -> bool {
    let name = params["name"].as_str().unwrap_or_default();
    let what = script["calls"][name].as_str().unwrap_or("ok");
    match what {
        "die" => std::process::exit(3),
        "die_once" if !std::path::Path::new("died").exists() => {
            let _ = std::fs::write("died", "");
            std::process::exit(3);
        }
        "hang" => return true,
        // Never answered, while everything further is.
        "ignore" => {}
        // A line longer than rmcp takes by default, and shorter than azazel's limit.
        "big" => answer(
            id,
            json!({ "content": [{ "type": "text", "text": "x".repeat(20 * 1024 * 1024) }] }),
        ),
        "cancellable" => {
            let _ = std::fs::write("cancellable", id.to_string());
        }
        "garbage" => write("this is not JSON"),
        "huge" => {
            // More than the client takes in one line.
            let mut out = std::io::stdout().lock();
            let block = vec![b'x'; 1024 * 1024];
            for _ in 0..40 {
                if out.write_all(&block).is_err() {
                    break;
                }
            }
            let _ = out.flush();
        }
        _ => {
            let mut structured = json!({ "effect": "confirmed" });
            if name == "get_window_state" {
                let acted = std::path::Path::new("acted").exists() && script["after"].is_object();
                let state = &script[if acted { "after" } else { "state" }];
                if state.is_object() {
                    structured = state.clone();
                }
            } else if !["list_windows", "end_session"].contains(&name) {
                let _ = std::fs::write("acted", "");
            }
            let text = "done";
            let mut busy = false;
            if what == "once" {
                busy = std::path::Path::new("once").exists();
                let _ = std::fs::write("once", "");
                if busy {
                    structured = json!({ "code": "user_busy" });
                }
            }
            if what == "unsure" {
                structured = json!({ "effect": "unverifiable" });
            }
            if let Some((effect, rung)) = what.strip_prefix("effect:").and_then(|w| w.split_once(':')) {
                structured = json!({
                    "effect": effect,
                    "escalation": { "recommended": rung, "reason": "not \"here\"\n- e9" },
                });
            }
            if let Some(code) = what.strip_prefix("refuse:") {
                structured = json!({ "code": code });
            }
            let mut content = vec![json!({ "type": "text", "text": text })];
            // The picture of a state that has one, when it was asked for.
            let picture = structured["picture"].as_str().map(str::to_string);
            if let Some(data) = picture.filter(|_| params["arguments"]["include_screenshot"] == true) {
                content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
            }
            let result = json!({
                "content": content,
                "structuredContent": structured,
                "isError": busy || what.starts_with("refuse:"),
            });
            if what == "raw" {
                let line = json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
                write(&line.replace("\\u0007", "\u{7}").replace("\\u001b", "\u{1b}"));
            } else {
                answer(id, result);
            }
        }
    }
    false
}

fn append_of(name: &str) -> String {
    std::fs::read_to_string(name).unwrap_or_default()
}

fn append(name: &str, line: &str) {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(name);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{line}");
    }
}

fn answer(id: &Value, result: Value) {
    write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string());
}

fn error(id: &Value, message: &str) {
    let error = json!({ "code": -32000, "message": message });
    write(&json!({ "jsonrpc": "2.0", "id": id, "error": error }).to_string());
}

fn write(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}
