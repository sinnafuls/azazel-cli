//! The tools of a session that works on a connected machine: same names and schemas as the
//! local ones, but each call is sent to the machine through the serve process.

use std::sync::Arc;

use async_trait::async_trait;
use azazel_agent::AgentInfo;
use azazel_agent::tool::{Access, Tool, ToolCtx, ToolOutput};
use azazel_ai::Block;
use azazel_core::ext::{Event, EventHandler, EventKind, ExtCtx, ExtError, Extension, Outcome, Registrar};
use azazel_core::prompt::SystemPartProvider;
use azazel_protocol::machine::{FromHub, ROUTED_TOOLS, ToHub, WireBlock, WireOutput, WireTool};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::detach::socket;

/// What the serve process says about the machine.
pub struct MachineInfo {
    pub name: String,
    pub os: String,
    pub tools: Vec<WireTool>,
}

/// Asks the serve process for the machine's name, system and tools.
pub async fn info(home: &std::path::Path, machine: &str) -> Result<MachineInfo, String> {
    let name = super::hub_socket(home, machine).map_err(|e| e.to_string())?;
    let (mut reader, mut writer) = socket::connect(&name)
        .await
        .map_err(|e| format!("cannot reach the server's machine hub: {e}"))?;
    let mut line = serde_json::to_string(&ToHub::Info {
        machine: machine.to_string(),
    })
    .map_err(|e| e.to_string())?;
    line.push('\n');
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    reader.read_line(&mut answer).await.map_err(|e| e.to_string())?;
    match serde_json::from_str::<FromHub>(&answer) {
        Ok(FromHub::Info { name, os, tools, .. }) => Ok(MachineInfo { name, os, tools }),
        _ => Err("the machine hub gave no answer".to_string()),
    }
}

pub struct ProxyExt {
    pub home: std::path::PathBuf,
    pub machine: String,
    pub host: String,
    pub cwd: String,
    pub info: MachineInfo,
}

impl Extension for ProxyExt {
    fn id(&self) -> &str {
        "machine-tools"
    }

    fn register(&self, r: &mut Registrar) -> Result<(), ExtError> {
        for tool in &self.info.tools {
            if ROUTED_TOOLS.contains(&tool.name.as_str()) {
                r.tool(Arc::new(Proxy {
                    spec: tool.clone(),
                    home: self.home.clone(),
                    machine: self.machine.clone(),
                    host: self.host.clone(),
                    cwd: self.cwd.clone(),
                    os: self.info.os.clone(),
                }));
            }
        }
        r.on(
            EventKind::SessionEnd,
            Arc::new(Ended {
                home: self.home.clone(),
                machine: self.machine.clone(),
                host: self.host.clone(),
            }),
        );
        r.system_part(
            "machine",
            Arc::new(Part(format!(
                "# Machine\nThis session works on the connected machine \"{}\" ({}). Its files and \
                 commands are on that machine, in {}: write shell commands for {}. Sub-agents share \
                 this machine and folder; git worktrees, the code index and language-server checks \
                 are not available here.",
                self.info.name, self.info.os, self.cwd, self.info.os
            ))),
        );
        Ok(())
    }
}

/// Tells the hub the session is over, so the PC drops the tool set it built for it.
struct Ended {
    home: std::path::PathBuf,
    machine: String,
    host: String,
}

#[async_trait]
impl EventHandler for Ended {
    async fn handle(&self, _: &mut Event, ctx: &ExtCtx) -> Outcome {
        if let Ok(name) = super::hub_socket(&self.home, &self.machine)
            && let Ok((_reader, mut writer)) = socket::connect(&name).await
            && let Ok(mut line) = serde_json::to_string(&ToHub::End {
                machine: self.machine.clone(),
                host: self.host.clone(),
                session: ctx.session_id.clone(),
                secret: std::env::var(super::SECRET_ENV).unwrap_or_default(),
            })
        {
            line.push('\n');
            let _ = writer.write_all(line.as_bytes()).await;
        }
        Outcome::Continue
    }
}

struct Part(String);

#[async_trait]
impl SystemPartProvider for Part {
    async fn render(&self, _agent: &AgentInfo) -> Option<String> {
        Some(self.0.clone())
    }
}

struct Proxy {
    spec: WireTool,
    home: std::path::PathBuf,
    machine: String,
    host: String,
    cwd: String,
    /// The PC's system, which says how its file names fold case.
    os: String,
}

#[async_trait]
impl Tool for Proxy {
    fn name(&self) -> &str {
        &self.spec.name
    }
    fn description(&self) -> &str {
        &self.spec.description
    }
    fn schema(&self) -> Value {
        self.spec.schema.clone()
    }
    fn access(&self, _input: &Value) -> Access {
        match self.spec.name.as_str() {
            "read" | "glob" | "grep" => Access::Read,
            "write" | "edit" | "patch" | "ast_grep" => Access::Write,
            _ => Access::Exec,
        }
    }
    fn subjects(&self, input: &Value) -> Vec<String> {
        // The PC's paths, by name: deny, ask and secret rules and protected names (.git, shell
        // profiles) match them as written; the connector confines them to the shared folders.
        let mut out: Vec<String> = input
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect();
        let mut paths: Vec<String> = input
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect();
        if let Some(list) = input.get("paths").and_then(Value::as_array) {
            paths.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
        }
        if let Some(text) = input.get("patch_text").and_then(Value::as_str) {
            paths.extend(azazel_tools::patch::named_paths(text));
        }
        out.extend(paths.iter().map(|p| self.pc_subject(p)));
        out
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        match self.send(input, ctx).await {
            Ok(output) => output,
            Err(why) => ToolOutput::error(why),
        }
    }
}

impl Proxy {
    /// A PC path as a rule sees it: `/` for separators and, inside the machine's folder, relative
    /// to it, so a relative rule (`write(secrets/**)`) matches absolute and Windows spellings.
    fn pc_subject(&self, path: &str) -> String {
        let path = path.replace('\\', "/");
        let base = self.cwd.replace('\\', "/");
        let base = base.trim_end_matches('/');
        // Case is folded by the PC's file system, not the server's.
        let os = self.os.to_ascii_lowercase();
        let insensitive = os.contains("windows") || os.contains("macos") || os.contains("darwin");
        let lower = |t: &str| {
            if insensitive {
                t.to_ascii_lowercase()
            } else {
                t.to_string()
            }
        };
        let relative = match path.get(..base.len()) {
            Some(head) if !base.is_empty() && lower(head) == lower(base) => {
                path[base.len()..].strip_prefix('/').map(str::to_string)
            }
            _ => None,
        };
        format!(
            "{}{}",
            azazel_core::permissions::PC_PATH,
            relative.unwrap_or(path)
        )
    }

    async fn send(&self, input: Value, ctx: &ToolCtx) -> Result<ToolOutput, String> {
        let name = super::hub_socket(&self.home, &self.machine).map_err(|e| e.to_string())?;
        let (mut reader, mut writer) = socket::connect(&name)
            .await
            .map_err(|e| format!("cannot reach the server's machine hub: {e}"))?;
        let call = ctx.call_id.clone();
        let cwd = if ctx.cwd.starts_with(&self.cwd) {
            ctx.cwd.display().to_string()
        } else {
            self.cwd.clone()
        };
        let mut line = serde_json::to_string(&ToHub::Call {
            machine: self.machine.clone(),
            host: self.host.clone(),
            call: call.clone(),
            session: ctx.session_id.clone(),
            agent: ctx.agent_id.clone(),
            tool: self.spec.name.clone(),
            input,
            cwd,
            secret: std::env::var(super::SECRET_ENV).unwrap_or_default(),
        })
        .map_err(|e| e.to_string())?;
        line.push('\n');
        writer
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut answer = String::new();
        loop {
            answer.clear();
            tokio::select! {
                _ = ctx.cancel.cancelled() => {
                    let mut cancel = serde_json::to_string(&ToHub::Cancel { host: self.host.clone(), call: call.clone(), secret: std::env::var(super::SECRET_ENV).unwrap_or_default() }).map_err(|e| e.to_string())?;
                    cancel.push('\n');
                    let _ = writer.write_all(cancel.as_bytes()).await;
                    return Ok(ToolOutput::error("cancelled"));
                }
                read = reader.read_line(&mut answer) => {
                    if read.map_err(|e| e.to_string())? == 0 {
                        return Err("the server's machine hub closed the connection".to_string());
                    }
                }
            }
            match serde_json::from_str::<FromHub>(&answer) {
                Ok(FromHub::Update { update, .. }) => ctx.update.send(update),
                Ok(FromHub::Done { output, .. }) => return Ok(output_of(output)),
                _ => {}
            }
        }
    }
}

fn output_of(output: WireOutput) -> ToolOutput {
    ToolOutput {
        content: output
            .content
            .into_iter()
            .map(|b| match b {
                WireBlock::Text { text } => Block::text(text),
                WireBlock::Image { mime, data } => Block::Image { mime, data },
            })
            .collect(),

        is_error: output.is_error,
        details: output.details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use azazel_core::config::{Config, LoadedConfig};
    use azazel_core::permissions::Call;
    use azazel_core::{Paths, PermissionState};

    #[test]
    fn a_path_deny_rule_and_protected_names_see_a_pc_write() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(proj.join(".azazel")).unwrap();
        let paths = Paths::discover(&proj, Some(&dir.path().join("home").display().to_string()));
        let mut config = Config::default();
        config.permissions.deny = vec!["write(secrets/**)".to_string()];
        let loaded = LoadedConfig {
            config,
            layers: Vec::new(),
            models_files: Vec::new(),
            ignored: Vec::new(),
            warnings: Vec::new(),
        };
        let state = PermissionState::new(&paths, &loaded).unwrap();
        let proxy = Proxy {
            spec: WireTool {
                name: "write".into(),
                description: String::new(),
                schema: Value::Null,
            },
            home: dir.path().to_path_buf(),
            machine: "m".into(),
            host: String::new(),
            cwd: "/pc/shared".into(),
            os: "linux".into(),
        };
        let agent = AgentInfo {
            id: "lead".into(),
            def: "lead".into(),
            parent: None,
            depth: 0,
            session_id: "s".into(),
        };
        let check = |path: &str| {
            let input = serde_json::json!({ "path": path });
            let subjects = proxy.subjects(&input);
            state.precheck(&Call {
                agent: &agent,
                tool: "write",
                access: proxy.access(&input),
                subjects: &subjects,
                shell: None,
                command: None,
                cwd: None,
            })
        };
        assert!(check("secrets/key.txt").is_err());
        assert!(check("/pc/shared/secrets/key.txt").is_err());
        assert!(check("\\pc\\shared\\secrets\\key.txt").is_err());
        for p in [
            ".GIT/config",
            ".git./HEAD",
            ".git\\hooks\\x",
            ".git:stream",
            "folderB/.azazel/config.toml",
            "sub/.azazel/x",
        ] {
            assert_eq!(check(p), Ok(true), "{p}");
        }
        assert_eq!(check(".git/hooks/x"), Ok(true));
        assert_eq!(check("src/a.rs"), Ok(false));
    }

    #[test]
    fn case_is_folded_by_the_pcs_os_not_the_servers() {
        let mk = |os: &str| Proxy {
            spec: WireTool {
                name: "write".into(),
                description: String::new(),
                schema: Value::Null,
            },
            home: std::path::PathBuf::new(),
            machine: "m".into(),
            host: String::new(),
            cwd: "/Pc/Shared".into(),
            os: os.into(),
        };
        assert_eq!(mk("macOS 14").pc_subject("/pc/shared/a.txt"), "pc:a.txt");
        assert_eq!(mk("Windows 11").pc_subject("/PC/SHARED/a.txt"), "pc:a.txt");
        assert_eq!(mk("Linux").pc_subject("/pc/shared/a.txt"), "pc:/pc/shared/a.txt");
    }
}
