//! The projects whose own files a run brings over: which ones the sources know of, what each
//! holds, and adding the chosen ones to what was found.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use azazel_core::Paths;
use azazel_core::paths::canonical;

use super::model::{Found, Kind, Note};
use super::{Env, claude, codex, crush, deepseek, described, gemini, kimi, scan_project, vibe};

/// A project and what the sources hold for it alone.
pub struct Project {
    pub dir: PathBuf,
    /// One per source, in the order of the `Found` it was read beside.
    parts: Vec<Found>,
}

impl Project {
    /// Reads what each source of `found` holds for the project at `dir`.
    pub fn read(env: &Env, dir: &Path, found: &[Found]) -> Project {
        let parts = found
            .iter()
            .map(|found| {
                let mut part = Found::new(found.source, &found.root);
                scan_project(env, dir, &mut part);
                part
            })
            .collect();
        Project {
            dir: dir.to_path_buf(),
            parts,
        }
    }

    pub fn count(&self, kind: Kind) -> usize {
        self.parts.iter().map(|part| part.count(kind)).sum()
    }

    /// What there is to bring over of `kinds`, in a line.
    pub fn counts(&self, kinds: &[Kind]) -> String {
        described(|kind| match kinds.contains(&kind) {
            true => self.count(kind),
            false => 0,
        })
    }

    pub fn has(&self, kinds: &[Kind]) -> bool {
        kinds.iter().any(|kind| self.count(*kind) > 0)
    }
}

/// Whether `dir` may be taken for a project without the user naming it: not the home directory,
/// not a drive root, nothing temporary.
fn may_be_taken(env: &Env, dir: &Path) -> bool {
    dir.parent().is_some()
        && dir != canonical(&env.home)
        && !env.temp.iter().any(|temp| dir.starts_with(canonical(temp)))
}

/// The projects the sources of `found` know of that have something of their own to bring over:
/// the directories their conversations were held in and the ones they list, each as the project
/// root azazel would take it for. The disk is not searched.
pub fn known_projects(env: &Env, paths: &Paths, found: &[Found]) -> Vec<Project> {
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for found in found {
        dirs.extend(found.chats.iter().filter_map(|chat| chat.cwd.clone()));
        dirs.extend(match found.source {
            super::Source::Claude => claude::known_dirs(env),
            super::Source::Codex => codex::known_dirs(env),
            super::Source::Gemini => gemini::known_dirs(env),
            super::Source::Kimi => kimi::known_dirs(env),
            super::Source::Vibe => vibe::known_dirs(env),
            super::Source::Deepseek => deepseek::known_dirs(env),
            super::Source::Crush => crush::known_dirs(env),
            _ => Vec::new(),
        });
    }
    let home = paths.home.to_string_lossy();
    let roots: BTreeSet<PathBuf> = dirs
        .iter()
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .map(|dir| Paths::discover(dir, Some(&home)).main_project_root())
        .filter(|root| may_be_taken(env, root))
        .collect();
    roots
        .iter()
        .map(|root| Project::read(env, root, found))
        .filter(|project| project.has(&Kind::ALL))
        .collect()
}

/// Makes `found`, which was scanned for the project `here`, hold what belongs to the chosen
/// projects: that of `here` only when `keep` says so, and that of every one of `others`. With
/// several projects, each note says which one it is about.
pub fn choose(found: &mut [Found], here: &Project, keep: bool, others: &[&Project]) {
    let several = usize::from(keep) + others.len() > 1;
    let about = |note: &Note, dir: &Path| format!("{} (in {})", note.text, dir.display());
    for (found, part) in found.iter_mut().zip(&here.parts) {
        if !keep {
            found.files.retain(|item| !part.files.contains(item));
            found.in_place.retain(|item| !part.in_place.contains(item));
            found.servers.retain(|item| !part.servers.contains(item));
            found.chats.retain(|item| !part.chats.contains(item));
            found.lossy.retain(|note| !part.lossy.contains(note));
            found.problems.retain(|item| !part.problems.contains(item));
        } else if several {
            for note in found.lossy.iter_mut().filter(|note| part.lossy.contains(note)) {
                note.text = about(note, &here.dir);
            }
        }
    }
    for other in others {
        for (found, part) in found.iter_mut().zip(&other.parts) {
            found.files.extend(part.files.iter().cloned());
            found.in_place.extend(part.in_place.iter().cloned());
            found.servers.extend(part.servers.iter().cloned());
            found.chats.extend(part.chats.iter().cloned());
            found.problems.extend(part.problems.iter().cloned());
            for note in &part.lossy {
                found.lossy(note.kind, about(note, &other.dir));
            }
        }
    }
}
