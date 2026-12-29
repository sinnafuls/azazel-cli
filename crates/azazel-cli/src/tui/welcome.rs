//! What waits for a usable model: the first-time question whether to bring another harness's
//! setup over, and `azazel convert` on a home that has no model yet.

use azazel_core::skills::{SkillSource, invocation_text, parse_skill};
use azazel_tui::SelectItem;

use super::overlay::{Action, Overlay};
use super::{Internal, Tui, view};
use crate::convert;

/// What to do once a model is usable and nothing else has the screen.
pub(super) enum Welcome {
    /// Start the `convert` skill.
    Convert,
    /// Ask about what was found, as [`convert::offer`] names it.
    Ask(String),
}

const LATER: &str =
    "`azazel convert` (the agent does it) and `/migrate` (a quick import) bring it over later.";

impl Tui {
    /// At start, decides what waits: the skill of `azazel convert`, or else, when the command
    /// line sends no prompt, the look for other harnesses.
    pub(super) fn welcome_start(&mut self, convert: bool, prompted: bool) {
        if self.backend.local().is_none() {
            return;
        }
        if convert {
            self.welcome = Some(Welcome::Convert);
            if !self.backend.has_model() {
                self.info(
                    "no model is set up yet: sign in or add an API key, then choose a default model. The \
                     convert starts by itself once a model can be used. If you quit first, run `azazel \
                     convert` again.",
                );
                self.other_command("settings", "");
            }
        } else if !prompted {
            let paths = self.env.paths.clone();
            let done = self.internal_tx.clone();
            std::thread::spawn(move || {
                if let Some(found) = convert::offer(&paths) {
                    let _ = done.send(Internal::Welcome(found));
                }
            });
        }
    }

    /// Sends the built-in `convert` skill, whatever skills of that name the user or the project
    /// has: those are for `/skill:convert`.
    async fn start_convert(&mut self) {
        let skill = azazel_core::builtin::skill_root(&self.env.paths.cache_dir())
            .and_then(|root| {
                let file = root.join("convert").join("SKILL.md");
                std::fs::read_to_string(&file).map(|text| (file, text))
            })
            .map_err(|e| e.to_string())
            .and_then(|(file, text)| parse_skill(&file, &text, SkillSource::Builtin));
        match skill {
            Ok(skill) => {
                let echo = view::user_prompt(convert::COMMAND, self.width(), &self.theme);
                self.say(echo);
                self.prompt_on(invocation_text(&skill, ""), None).await;
            }
            Err(why) => self.fail(&format!("the convert skill cannot be read: {why}")),
        }
    }

    /// Does what waits, once the screen is free and a model can answer.
    pub(super) async fn welcome_tick(&mut self) {
        // Someone who is already working is not asked in the middle of it.
        if self.prompted && matches!(self.welcome, Some(Welcome::Ask(_))) {
            self.welcome = None;
            convert::mark_asked(&self.env.paths);
        }
        let taken = self.welcome.is_none()
            || self.busy
            || self.agents_active()
            || self.overlay.is_some()
            || self.btw.is_some()
            || self.term_open()
            // A command (`/settings`, a sign-in) may be between two of its boxes.
            || self.commands_running > 0
            || self.models_parked.is_some()
            || self.models_waiting.is_some()
            || !self.waiting.is_empty()
            || !self.deferred.is_empty()
            // A box must not take the keys of someone typing.
            || !self.editor.is_empty();
        if taken || self.backend.local().is_none() || !self.backend.has_model() {
            return;
        }
        match self.welcome.take() {
            Some(Welcome::Convert) => self.start_convert().await,
            Some(Welcome::Ask(found)) => {
                convert::mark_asked(&self.env.paths);
                let items = vec![
                    SelectItem::new("Let the agent do it", "goes through it with you; uses the model"),
                    SelectItem::new("Quick import", "opens /migrate"),
                    SelectItem::new("Not now", "`azazel convert` or `/migrate` later"),
                ];
                let body = vec![format!("Found {found}. Bring it over?")];
                self.overlay = Some(Overlay::select(
                    "Moving to azazel",
                    body,
                    items,
                    false,
                    Action::Welcome,
                ));
            }
            None => {}
        }
    }

    /// The answer to the question; `None` when it was dismissed.
    pub(super) async fn welcome_answer(&mut self, choice: Option<usize>) {
        match choice {
            Some(0) => self.start_convert().await,
            Some(1) => self.migrate_command(),
            _ => self.info(LATER),
        }
    }
}
