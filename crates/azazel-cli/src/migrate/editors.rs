//! Cursor, VS Code, Windsurf and Claude Desktop: the MCP servers they are configured with, read
//! as `azazel mcp import` reads them.

use std::path::{Path, PathBuf};

use super::convert::Env;
use super::model::Found;

/// The four programs keep their files in places of their own below the home directory.
pub fn root(env: &Env) -> PathBuf {
    env.home.clone()
}

#[cfg(not(feature = "mcp"))]
pub fn scan(_: &Env, _: &Path) -> Option<Found> {
    None
}

#[cfg(not(feature = "mcp"))]
pub fn scan_project(_: &Env, _: &Path, _: &mut Found) {}

#[cfg(feature = "mcp")]
pub use with_mcp::{scan, scan_project};

#[cfg(feature = "mcp")]
mod with_mcp {
    use std::collections::HashSet;

    use azazel_core::paths::canonical;
    use azazel_mcp::import::{self, Client, Dirs};

    use super::super::model::{InPlace, Kind, Scope, Server, Source};
    use super::*;

    const CLIENTS: [Client; 4] = [
        Client::Cursor,
        Client::VsCode,
        Client::Windsurf,
        Client::ClaudeDesktop,
    ];

    fn dirs(env: &Env, project: &Path) -> Dirs {
        Dirs {
            home: env.home.clone(),
            config: env.config.clone(),
            project: project.to_path_buf(),
            jcode: env.dir("JCODE_HOME", ".jcode"),
        }
    }

    /// The file each client keeps the user's own servers in: the first of its files.
    fn user_files(dirs: &Dirs) -> Vec<PathBuf> {
        CLIENTS
            .iter()
            .filter_map(|client| import::config_files(*client, dirs).into_iter().next())
            .collect()
    }

    /// Adds the servers of the user's files, or those of the project's. In a project that is the
    /// home directory a file of the user's comes up a second time as the project's.
    fn servers(dirs: &Dirs, users: bool, found: &mut Found) {
        let own: Vec<PathBuf> = user_files(dirs).iter().map(|file| canonical(file)).collect();
        let wanted = |file: &Path| own.contains(&canonical(file)) == users;
        let scope = match users {
            true => Scope::Home,
            false => Scope::Project(dirs.project.clone()),
        };
        let read = import::scan(&CLIENTS, dirs);
        let mut seen = HashSet::new();
        for (file, why) in read.problems {
            if wanted(&file) && seen.insert((canonical(&file), why.clone())) {
                found.problem(&file, why);
            }
        }
        for one in read.found {
            if !wanted(&one.file) || !seen.insert((canonical(&one.file), one.name.clone())) {
                continue;
            }
            match serde_json::to_value(&one.server) {
                Ok(entry) => found.servers.push(Server {
                    scope: scope.clone(),
                    name: one.name,
                    entry,
                    timeout: one.server.timeout,
                }),
                Err(e) => found.problem(&one.file, e),
            }
        }
    }

    /// The MCP servers these programs hold for the user and for `project`.
    pub fn scan(env: &Env, project: &Path) -> Option<Found> {
        let dirs = dirs(env, project);
        let installed = user_files(&dirs)
            .iter()
            .any(|file| file.parent().is_some_and(Path::is_dir));
        if !installed {
            return None;
        }
        let mut found = Found::new(Source::Editors, &root(env));
        servers(&dirs, true, &mut found);
        found.lossy(
            Kind::Chats,
            "only the MCP servers of these programs are read, not their chats, settings or sign-ins",
        );
        super::super::scan_project(env, project, &mut found);
        Some(found)
    }

    pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
        servers(&dirs(env, project), false, found);
        for name in [
            ".cursor/rules",
            ".cursorrules",
            ".windsurf/rules",
            ".windsurfrules",
        ] {
            let path = project.join(name);
            if path.exists() {
                found.in_place.push(InPlace {
                    kind: Kind::Rules,
                    path,
                });
            }
        }
    }
}
