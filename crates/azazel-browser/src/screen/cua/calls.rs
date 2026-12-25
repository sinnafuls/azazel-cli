//! What the driver is called with and what it answers: the only file that knows its names.

use base64::Engine;
use rmcp::model::CallToolResult;
use serde_json::Value;

/// Every tool azazel calls. The driver serves many more; there is no way to name one here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    ListWindows,
    GetWindowState,
    Zoom,
    Click,
    DoubleClick,
    RightClick,
    TypeText,
    SetValue,
    PressKey,
    Hotkey,
    Scroll,
    Drag,
    EndSession,
}

impl Tool {
    pub const ALL: [Tool; 13] = [
        Tool::ListWindows,
        Tool::GetWindowState,
        Tool::Zoom,
        Tool::Click,
        Tool::DoubleClick,
        Tool::RightClick,
        Tool::TypeText,
        Tool::SetValue,
        Tool::PressKey,
        Tool::Hotkey,
        Tool::Scroll,
        Tool::Drag,
        Tool::EndSession,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tool::ListWindows => "list_windows",
            Tool::GetWindowState => "get_window_state",
            Tool::Zoom => "zoom",
            Tool::Click => "click",
            Tool::DoubleClick => "double_click",
            Tool::RightClick => "right_click",
            Tool::TypeText => "type_text",
            Tool::SetValue => "set_value",
            Tool::PressKey => "press_key",
            Tool::Hotkey => "hotkey",
            Tool::Scroll => "scroll",
            Tool::Drag => "drag",
            Tool::EndSession => "end_session",
        }
    }

    /// Whether the tool only looks, so that a call lost with the connection may be made again.
    pub fn reads(self) -> bool {
        matches!(self, Tool::ListWindows | Tool::GetWindowState | Tool::Zoom)
    }
}

/// What the driver says became of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The answer says nothing about an effect: a read.
    None,
    Confirmed,
    /// Sent, but the driver cannot tell that it did anything.
    Unconfirmed,
}

#[derive(Debug)]
pub struct Reply {
    /// The structured part of the answer; null when there is none.
    pub data: Value,
    /// The text of the answer.
    pub text: String,
    pub image: Option<Vec<u8>>,
    pub effect: Effect,
}

/// Why a call did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The element or picture named is from an earlier reading.
    Stale,
    /// The window cannot be reached in the background; nothing was sent.
    Unavailable(String),
    /// The window runs as administrator.
    Elevated,
    /// The user is typing or moving the mouse; nothing was sent.
    UserBusy,
    /// The connection ended during the call: an action may have happened.
    Lost,
    /// The run was cancelled: an action may have happened.
    Stopped,
    /// There is no driver to ask: not installed, not startable, or given up on.
    NoDriver(String),
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Stale => f.write_str("that is from an earlier reading; read the window again"),
            Failure::Unavailable(why) => {
                write!(
                    f,
                    "nothing was sent: the window cannot be used in the background: {why}"
                )
            }
            Failure::Elevated => f.write_str("the window runs as administrator; ask the user"),
            Failure::UserBusy => f.write_str("nothing was sent: the user is busy; wait and retry"),
            Failure::Lost => {
                f.write_str("the connection to Cua Driver ended; the action may have happened, so look first")
            }
            Failure::Stopped => f.write_str("cancelled; the action may have happened"),
            Failure::NoDriver(why) | Failure::Other(why) => f.write_str(why),
        }
    }
}

/// A tool result as a reply, or as the failure the driver reports in it.
pub fn reply(result: CallToolResult) -> Result<Reply, Failure> {
    let data = result.structured_content.unwrap_or(Value::Null);
    let text = result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let code = data["code"].as_str().or_else(|| data["refusal"]["code"].as_str());
    match code {
        Some(
            "stale_element_token" | "stale_bare_row" | "stale_observation" | "stale_target" | "target_stale",
        ) => return Err(Failure::Stale),
        Some("background_unavailable") => return Err(Failure::Unavailable(text)),
        Some("background_uipi_blocked") => return Err(Failure::Elevated),
        Some("user_busy" | "input_busy") => return Err(Failure::UserBusy),
        _ => {}
    }
    if result.is_error == Some(true) {
        return Err(Failure::Other(text));
    }
    let effect = match data["effect"].as_str() {
        None => Effect::None,
        Some("confirmed") => Effect::Confirmed,
        Some(_) => Effect::Unconfirmed,
    };
    let image = match result.content.iter().find_map(|block| block.as_image()) {
        Some(image) => Some(
            base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .map_err(|e| Failure::Other(format!("Cua Driver sent a broken picture: {e}")))?,
        ),
        None => None,
    };
    Ok(Reply {
        data,
        text,
        image,
        effect,
    })
}
