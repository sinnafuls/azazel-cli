//! `[screen] foreground`: whether input may take the user's real mouse and keyboard while Cua
//! Driver is there to do without them. It stands on top of the permission rules.

use std::collections::HashSet;

use azazel_core::config::ScreenForeground;
use azazel_core::ui::UiBridge;
use tokio_util::sync::CancellationToken;

const OPTIONS: [&str; 3] = ["This action", "This session", "No"];

#[derive(Default)]
pub struct Gate {
    setting: ScreenForeground,
    /// The sessions the user said yes for. Held while asking, so that one question is put at a
    /// time and its answer is seen by the next.
    granted: tokio::sync::Mutex<HashSet<String>>,
}

impl Gate {
    pub fn new(setting: ScreenForeground) -> Gate {
        Gate {
            setting,
            ..Gate::default()
        }
    }

    /// `never` holds everywhere, also where nothing is asked: without a driver there is no other
    /// way to send input, and then none is sent.
    pub fn forbid(&self, what: &str) -> Result<(), String> {
        if self.setting == ScreenForeground::Never {
            return Err(format!(
                "nothing was sent: {what} would take the user's mouse and keyboard, which \
                 `[screen] foreground = \"never\"` forbids"
            ));
        }
        Ok(())
    }

    /// Lets `what` through, asking the user if the setting says so; true when a question was put.
    /// With `bypass` nothing is asked.
    pub async fn permit(
        &self,
        ui: Option<&dyn UiBridge>,
        bypass: bool,
        session: &str,
        what: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        self.forbid(what)?;
        if self.setting == ScreenForeground::Allow || bypass {
            return Ok(false);
        }
        let stopped = || "cancelled; no input was sent".to_string();
        let mut granted = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(stopped()),
            granted = self.granted.lock() => granted,
        };
        if granted.contains(session) {
            return Ok(false);
        }
        let refused = |why: &str| Err(format!("{what} was not sent: {why}"));
        let Some(ui) = ui.filter(|ui| ui.present()) else {
            return refused(
                "it takes the user's mouse and keyboard, and nobody is here to allow that; \
                 `[screen] foreground = \"allow\"` permits it",
            );
        };
        let prompt = format!("Let the agent use your mouse and keyboard for {what}?");
        let options = OPTIONS.map(str::to_string);
        let answer = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(stopped()),
            answer = ui.select(&prompt, &options) => answer,
        };
        match answer {
            Ok(0) => Ok(true),
            Ok(1) => {
                granted.insert(session.to_string());
                Ok(true)
            }
            _ => refused("the user did not allow it"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use azazel_core::Level;
    use azazel_core::ui::{ApprovalDecision, ApprovalRequest, Question, UiError};

    use super::*;

    /// Answers each question with the next of its list.
    struct Answers(Mutex<VecDeque<usize>>);

    #[async_trait]
    impl UiBridge for Answers {
        async fn ask(&self, _: &Question) -> Result<Vec<String>, UiError> {
            Err(UiError::NoUser)
        }
        async fn confirm(&self, _: &str) -> Result<bool, UiError> {
            Err(UiError::NoUser)
        }
        async fn select(&self, _: &str, _: &[String]) -> Result<usize, UiError> {
            self.0.lock().unwrap().pop_front().ok_or(UiError::NoUser)
        }
        async fn input(&self, _: &str) -> Result<String, UiError> {
            Err(UiError::NoUser)
        }
        fn notify(&self, _: Level, _: &str) {}
        async fn approval(&self, _: ApprovalRequest) -> Option<ApprovalDecision> {
            None
        }
    }

    async fn permitted(gate: &Gate, ui: Option<&Answers>, bypass: bool, session: &str) -> bool {
        let ui = ui.map(|ui| ui as &dyn UiBridge);
        let cancel = CancellationToken::new();
        gate.permit(ui, bypass, session, "`click`", &cancel).await.is_ok()
    }

    #[tokio::test]
    async fn the_setting_decides_and_bypass_asks_nothing() {
        for bypass in [false, true] {
            assert!(!permitted(&Gate::new(ScreenForeground::Never), None, bypass, "a").await);
            assert!(permitted(&Gate::new(ScreenForeground::Allow), None, bypass, "a").await);
        }
        let ask = Gate::default();
        assert!(!permitted(&ask, None, false, "a").await, "nobody to ask");
        assert!(permitted(&ask, None, true, "a").await);
    }

    #[tokio::test]
    async fn an_answer_is_for_one_action_or_for_the_session() {
        let gate = Gate::default();
        let ui = Answers(Mutex::new([0, 2, 1].into()));
        let ask = |session| permitted(&gate, Some(&ui), false, session);
        assert!(ask("a").await, "this action");
        assert!(!ask("a").await, "asked again: no");
        assert!(ask("a").await, "this session");
        assert!(ask("a").await, "not asked again");
        assert!(!ask("b").await, "another session is asked");
    }
}
