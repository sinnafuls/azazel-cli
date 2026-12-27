//! What the driver is called with and what it answers: the only file that knows its names.

use base64::Engine;
use rmcp::model::CallToolResult;
use serde_json::Value;

/// Every tool azazel calls. The driver serves many more; there is no way to name one here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    ListWindows,
    GetWindowState,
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
    pub const ALL: [Tool; 12] = [
        Tool::ListWindows,
        Tool::GetWindowState,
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

    /// The names of the arguments azazel may send with it; anything else is refused before a
    /// driver is asked. `session` is added by the client.
    pub(super) fn arguments(self) -> &'static [&'static str] {
        match self {
            Tool::ListWindows => &["pid", "on_screen_only"],
            Tool::GetWindowState => &[
                "pid",
                "window_id",
                "include_accessibility_tree",
                "include_screenshot",
                "tree_format",
                "max_elements",
                "max_image_dimension",
            ],
            Tool::Click => &[
                "pid",
                "window_id",
                "element_token",
                "x",
                "y",
                "button",
                "count",
                "modifier",
                "delivery_mode",
            ],
            Tool::DoubleClick | Tool::RightClick => {
                &["pid", "window_id", "element_token", "x", "y", "delivery_mode"]
            }
            Tool::TypeText => &[
                "pid",
                "window_id",
                "element_token",
                "text",
                "literal",
                "delay_ms",
                "delivery_mode",
            ],
            Tool::SetValue => &["pid", "window_id", "element_token", "value"],
            Tool::PressKey => &[
                "pid",
                "window_id",
                "element_token",
                "key",
                "modifiers",
                "delivery_mode",
            ],
            Tool::Hotkey => &["pid", "window_id", "keys", "delivery_mode"],
            Tool::Scroll => &[
                "pid",
                "window_id",
                "element_token",
                "x",
                "y",
                "direction",
                "by",
                "amount",
                "delivery_mode",
            ],
            Tool::Drag => &[
                "pid",
                "window_id",
                "from_x",
                "from_y",
                "to_x",
                "to_y",
                "duration_ms",
                "steps",
                "delivery_mode",
            ],
            Tool::EndSession => &[],
        }
    }

    /// Whether the tool only looks, so that a call lost with the connection may be made again.
    pub fn reads(self) -> bool {
        matches!(self, Tool::ListWindows | Tool::GetWindowState)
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
    /// Sent, and the driver saw nothing come of it.
    SuspectedNoop,
    /// Only some of it was done.
    Partial,
}

impl Effect {
    /// What became of an action made of two calls.
    pub fn and(self, other: Effect) -> Effect {
        use Effect::{Confirmed, Partial, SuspectedNoop, Unconfirmed};
        match (self, other) {
            (a, b) if a == b => a,
            (Partial, _) | (_, Partial) => Partial,
            (Confirmed, SuspectedNoop) | (SuspectedNoop, Confirmed) => Partial,
            _ => Unconfirmed,
        }
    }
}

/// The way the driver recommends trying next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rung {
    /// Pixels of a picture of the window.
    Pixels,
    /// The page itself, for what a browser shows.
    Page,
    /// The real mouse and keyboard.
    Foreground,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Next {
    pub rung: Rung,
    /// Why, in [`words`].
    pub why: Option<String>,
}

fn next(data: &Value) -> Option<Next> {
    let escalation = &data["escalation"];
    let rung = match escalation["recommended"].as_str()? {
        "px" => Rung::Pixels,
        "page" => Rung::Page,
        "foreground" => Rung::Foreground,
        _ => return None,
    };
    let why = escalation["reason"].as_str().map(words);
    Some(Next { rung, why })
}

#[derive(Debug)]
pub struct Reply {
    /// The structured part of the answer; null when there is none.
    pub data: Value,
    /// The text of the answer.
    pub text: String,
    pub image: Option<Vec<u8>>,
    pub effect: Effect,
    pub next: Option<Next>,
    /// [`super::Cua::epoch`] of the driver that answered.
    pub epoch: u64,
}

/// Why a call did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The element or picture named is from an earlier reading.
    Stale,
    /// The window cannot be reached in the background; nothing was sent.
    Unavailable(String, Option<Next>),
    /// The driver would not do it; nothing was sent.
    Refused(String, Option<Next>),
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
            Failure::Refused(why, _) => write!(f, "nothing was sent: Cua Driver refused it: {why}"),
            Failure::Unavailable(why, _) => {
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

/// The driver's words, which can quote another program: cleaned, cut and said to be its own.
pub(super) fn words(text: &str) -> String {
    let text = crate::screen::elements::visible(text).replace('"', "'");
    format!(
        "Cua Driver says: \"{}\"",
        text.chars().take(600).collect::<String>()
    )
}

/// A tool result as a reply, or as the failure the driver reports in it.
pub fn reply(tool: Tool, result: CallToolResult) -> Result<Reply, Failure> {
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
        Some("background_unavailable") => return Err(Failure::Unavailable(words(&text), next(&data))),
        Some("background_uipi_blocked") => return Err(Failure::Elevated),
        Some("user_busy" | "input_busy") => return Err(Failure::UserBusy),
        _ => {}
    }
    if data["effect"] == "refused" {
        return Err(Failure::Refused(words(&text), next(&data)));
    }
    if result.is_error == Some(true) {
        return Err(Failure::Other(words(&text)));
    }
    let effect = match data["effect"].as_str() {
        None if tool.reads() => Effect::None,
        Some("confirmed") => Effect::Confirmed,
        Some("suspected_noop") => Effect::SuspectedNoop,
        Some("partial") => Effect::Partial,
        _ => Effect::Unconfirmed,
    };
    let image = match result.content.iter().find_map(|block| block.as_image()) {
        Some(image) => Some(
            base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .map_err(|e| Failure::Other(format!("Cua Driver sent a broken picture: {e}")))?,
        ),
        None => None,
    };
    let next = next(&data);
    Ok(Reply {
        next,
        data,
        text,
        image,
        effect,
        epoch: 0,
    })
}

/// The most elements the driver is asked to walk; what is shown of them is limited again.
const MAX_WALK: u32 = 1000;

/// What to read of one window.
#[derive(Debug, Clone, Copy)]
pub struct WindowRead {
    pub pid: u32,
    pub window: u64,
    /// The elements of its accessibility tree.
    pub elements: bool,
    /// A picture whose longer side is at most this; 0 for the window's own size.
    pub picture: Option<u32>,
}

impl WindowRead {
    /// The arguments of `get_window_state`.
    pub(super) fn arguments(&self) -> Value {
        let mut args = serde_json::json!({
            "pid": self.pid,
            "window_id": self.window,
            "include_accessibility_tree": self.elements,
            "include_screenshot": self.picture.is_some(),
        });
        if self.elements {
            args["tree_format"] = "elements".into();
            args["max_elements"] = MAX_WALK.into();
        }
        if let Some(side) = self.picture {
            args["max_image_dimension"] = side.into();
        }
        args
    }
}

/// An element that can be acted on. Its texts come from another program.
#[derive(Debug, Default, Clone)]
pub struct Element {
    pub index: u64,
    pub parent: Option<u64>,
    /// The control type as the platform names it, such as `Edit`.
    pub role: String,
    pub label: String,
    pub value: String,
    /// What the driver knows it by.
    pub token: String,
    /// Whether it is a password field; `None` when the driver does not say.
    pub password: Option<bool>,
    /// azazel's own answer to the same, where the driver gives none.
    pub asked: Option<bool>,
    pub disabled: bool,
    pub selected: bool,
    pub automation_id: String,
    /// Where on screen it is: `x`, `y`, width, height.
    pub frame: Option<(i32, i32, u32, u32)>,
}

/// Something that is shown but cannot be acted on, mostly text.
#[derive(Debug, Default, Clone)]
pub struct Note {
    pub parent: Option<u64>,
    pub role: String,
    pub label: String,
}

#[derive(Debug, Default)]
pub struct WindowState {
    pub elements: Vec<Element>,
    pub notes: Vec<Note>,
    /// The driver stopped before the end of the window.
    pub truncated: bool,
    /// Read through MSAA, where the driver clicks an element by moving the real pointer.
    pub msaa: bool,
    /// The picture, a PNG.
    pub picture: Option<Vec<u8>>,
    /// Where on screen the picture is from: `x`, `y`, width, height.
    pub bounds: Option<(i32, i32, u32, u32)>,
    /// Why there is no picture.
    pub no_picture: Option<String>,
    /// [`super::Cua::epoch`] of the driver that read it.
    pub epoch: u64,
}

fn frame(at: &Value) -> Option<(i32, i32, u32, u32)> {
    let side = |key: &str| at[key].as_i64();
    Some((
        i32::try_from(side("x")?).ok()?,
        i32::try_from(side("y")?).ok()?,
        u32::try_from(side("w")?).ok()?,
        u32::try_from(side("h")?).ok()?,
    ))
}

impl WindowState {
    pub(in crate::screen) fn read(reply: Reply) -> WindowState {
        let data = &reply.data;
        let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_string();
        let rows = |key: &str| data[key].as_array().into_iter().flatten();
        let elements = rows("elements")
            .filter_map(|row| {
                Some(Element {
                    index: row["element_index"].as_u64()?,
                    parent: row["parent_index"].as_u64(),
                    role: text(row, "role"),
                    label: text(row, "label"),
                    value: text(row, "value"),
                    token: text(row, "element_token"),
                    password: row["is_password"].as_bool(),
                    asked: None,
                    disabled: row["enabled"] == false,
                    selected: row["selected"] == true,
                    automation_id: text(row, "automation_id"),
                    frame: frame(&row["frame"]),
                })
            })
            .collect();
        let notes = rows("observations")
            .map(|row| Note {
                parent: row["parent_index"].as_u64(),
                role: text(row, "role"),
                label: text(row, "label"),
            })
            .collect();
        let at = |key: &str| data["window_bounds"][key].as_i64();
        let bounds = (|| {
            Some((
                i32::try_from(at("x")?).ok()?,
                i32::try_from(at("y")?).ok()?,
                u32::try_from(at("width")?).ok()?,
                u32::try_from(at("height")?).ok()?,
            ))
        })();
        WindowState {
            elements,
            notes,
            truncated: data["truncated"] == true,
            msaa: data["degraded_reason"]
                .as_str()
                .is_some_and(|why| why.starts_with("msaa")),
            bounds,
            no_picture: data["screenshot_error"].as_str().map(words),
            epoch: reply.epoch,
            picture: reply.image,
        }
    }
}
