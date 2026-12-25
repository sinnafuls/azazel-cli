//! azazel's own questions to UI Automation about password fields, for where the driver does not
//! say. No answer and no certain match are errors, never "no".

use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationElementArray, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_IsPasswordPropertyId, UIA_PROPERTY_ID,
};
use windows::core::BSTR;

use super::scope::Wanted;

/// A program that does not answer is not waited for longer.
const PATIENCE: Duration = Duration::from_secs(5);
/// The same limit inside UI Automation, so that the thread ends too.
const CALL_MS: u32 = 2000;

/// The control types in the order of their ids, which start at 50000; the driver calls them so.
const CONTROLS: [&str; 41] = [
    "Button",
    "Calendar",
    "CheckBox",
    "ComboBox",
    "Edit",
    "Hyperlink",
    "Image",
    "ListItem",
    "List",
    "Menu",
    "MenuBar",
    "MenuItem",
    "ProgressBar",
    "RadioButton",
    "ScrollBar",
    "Slider",
    "Spinner",
    "StatusBar",
    "Tab",
    "TabItem",
    "Text",
    "ToolBar",
    "ToolTip",
    "Tree",
    "TreeItem",
    "Custom",
    "Group",
    "Thumb",
    "DataGrid",
    "DataItem",
    "Document",
    "SplitButton",
    "Window",
    "Pane",
    "Header",
    "HeaderItem",
    "Table",
    "TitleBar",
    "Separator",
    "SemanticZoom",
    "AppBar",
];

/// Whether the one element of `window` with this automation id and frame is a password field.
/// The control type decides only between several, and for an element with no id: clients of UI
/// Automation do not all name a control's type alike.
pub fn is_password(window: u32, wanted: &Wanted) -> Result<bool, String> {
    let wanted = wanted.clone();
    let kind = CONTROLS
        .iter()
        .position(|name| *name == wanted.control)
        .map(|index| 50_000 + index as i32);
    let frame = wanted.frame.ok_or("the driver gave no frame for it")?;
    let id = wanted.automation_id.clone();
    let by_id = move || (UIA_AutomationIdPropertyId, VARIANT::from(BSTR::from(id.as_str())));
    asked(window, by_id, move |found| {
        let mut there = Vec::new();
        for element in found {
            // SAFETY: plain property reads of a live element.
            let (rect, control) = unsafe {
                (
                    element.CurrentBoundingRectangle().map_err(said)?,
                    element.CurrentControlType().map_err(said)?,
                )
            };
            let at = (
                rect.left,
                rect.top,
                (rect.right - rect.left).max(0) as u32,
                (rect.bottom - rect.top).max(0) as u32,
            );
            if at == frame {
                there.push((element, Some(control.0) == kind));
            }
        }
        if there.len() > 1 || wanted.automation_id.is_empty() {
            there.retain(|(_, same_kind)| *same_kind);
        }
        match there.as_slice() {
            // SAFETY: as above.
            [(one, _)] => Ok(unsafe { one.CurrentIsPassword().map_err(said)? }.as_bool()),
            [] => Err("UI Automation shows no element where the driver saw it".to_string()),
            _ => Err("UI Automation shows several elements that could be it".to_string()),
        }
    })
}

/// Whether `window` shows a password field.
pub fn shows_password(window: u32) -> Result<bool, String> {
    let password = || (UIA_IsPasswordPropertyId, VARIANT::from(true));
    asked(window, password, |found| {
        for element in found {
            // SAFETY: a plain property read of a live element.
            if !unsafe { element.CurrentIsOffscreen().map_err(said)? }.as_bool() {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

fn said(error: windows::core::Error) -> String {
    format!("UI Automation failed: {}", error.message())
}

/// Finds the elements of `window` that have the property, and hands them to `answer`, on a thread
/// of its own that is given up on after [`PATIENCE`].
fn asked<T: Send + 'static>(
    window: u32,
    property: impl FnOnce() -> (UIA_PROPERTY_ID, VARIANT) + Send + 'static,
    answer: impl FnOnce(Vec<IUIAutomationElement>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: a fresh thread, initialised here and uninitialised after every COM object made
        // on it has been dropped.
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let found = find(window, property()).and_then(answer);
            let _ = send.send(found);
            CoUninitialize();
        }
    });
    receive
        .recv_timeout(PATIENCE)
        .map_err(|_| "UI Automation did not answer in time".to_string())?
}

/// # Safety
/// COM is initialised on this thread.
unsafe fn find(
    window: u32,
    (property, value): (UIA_PROPERTY_ID, VARIANT),
) -> Result<Vec<IUIAutomationElement>, String> {
    // SAFETY: COM calls with live interfaces; a stale window handle makes them fail.
    unsafe {
        let uia: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(said)?;
        uia.SetConnectionTimeout(CALL_MS).map_err(said)?;
        uia.SetTransactionTimeout(CALL_MS).map_err(said)?;
        let root = uia
            .ElementFromHandle(HWND(window as usize as *mut _))
            .map_err(said)?;
        let condition = uia.CreatePropertyCondition(property, &value).map_err(said)?;
        let found: IUIAutomationElementArray = root.FindAll(TreeScope_Subtree, &condition).map_err(said)?;
        (0..found.Length().map_err(said)?)
            .map(|index| found.GetElement(index).map_err(said))
            .collect()
    }
}
