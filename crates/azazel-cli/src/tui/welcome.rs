//! What waits for a usable model: the first-time question whether to bring another harness's
//! setup over, and `azazel convert` on a home that has no model yet.

use azazel_tui::SelectItem;

use super::overlay::{Action, Overlay};
use super::{Internal, Tui};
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
    /// At start, decides what waits. `first_prompt` is what the command line sends.
    pub(super) fn welcome_start(&mut self, first_prompt: Option<&str>) -> bool {
        if self.backend.local().is_none() {
            return false;
        }
        match first_prompt {
            // A skill cannot be kept in the editor's place until there is a model: it waits here.
            Some(convert::COMMAND) if !self.backend.has_model() => {
                self.welcome = Some(Welcome::Convert);
                self.info(
                    "no model is set up yet: sign in or add an API key, then choose a default model. The \
                     convert starts by itself once a model can be used. If you quit first, run `azazel \
                     convert` again.",
                );
                self.other_command("settings", "");
                true
            }
            Some(_) => false,
            None => {
                let paths = self.env.paths.clone();
                let done = self.internal_tx.clone();
                std::thread::spawn(move || {
                    if let Some(found) = convert::offer(&paths) {
                        let _ = done.send(Internal::Welcome(found));
                    }
                });
                false
            }
        }
    }

    /// Does what waits, once the screen is free and a model can answer.
    pub(super) async fn welcome_tick(&mut self) {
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
            Some(Welcome::Convert) => self.slash(&convert::COMMAND[1..]).await,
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
            Some(0) => self.slash(&convert::COMMAND[1..]).await,
            Some(1) => self.migrate_command(),
            _ => self.info(LATER),
        }
    }
}
