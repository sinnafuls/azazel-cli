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
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_IsPasswordPropertyId,
};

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

/// What one walk of a window tells of an element.
struct Seen {
    frame: (i32, i32, u32, u32),
    id: String,
    control: i32,
    password: bool,
}

/// Whether the element of `window` that each of `wanted` describes is a password field. It is
/// found by frame and automation id; the control type decides only between several, and for an
/// element with no id: clients of UI Automation do not all name a control's type alike.
pub fn passwords(window: u32, wanted: &[Wanted]) -> Vec<Result<bool, String>> {
    match asked(window, walk) {
        Ok(seen) => wanted.iter().map(|one| matched(&seen, one)).collect(),
        Err(why) => wanted.iter().map(|_| Err(why.clone())).collect(),
    }
}

fn matched(seen: &[Seen], wanted: &Wanted) -> Result<bool, String> {
    let kind = CONTROLS
        .iter()
        .position(|name| *name == wanted.control)
        .map(|index| 50_000 + index as i32);
    let frame = wanted.frame.ok_or("the driver gave no frame for it")?;
    let mut there: Vec<&Seen> = seen
        .iter()
        .filter(|one| one.frame == frame && one.id == wanted.automation_id)
        .collect();
    if there.len() > 1 || wanted.automation_id.is_empty() {
        there.retain(|one| Some(one.control) == kind);
    }
    match there.as_slice() {
        [one] => Ok(one.password),
        [] => Err("UI Automation shows no element where the driver saw it".to_string()),
        _ => Err("UI Automation shows several elements that could be it".to_string()),
    }
}

/// Every element of the window, with what is matched on, in one call across processes.
fn walk(uia: &IUIAutomation2, root: &IUIAutomationElement) -> Result<Vec<Seen>, String> {
    // SAFETY: COM calls with live interfaces, on the thread that made them.
    unsafe {
        let cache = uia.CreateCacheRequest().map_err(said)?;
        for property in [
            UIA_BoundingRectanglePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsPasswordPropertyId,
        ] {
            cache.AddProperty(property).map_err(said)?;
        }
        // Everything: the default leaves out what is in no control view.
        let all = uia.CreateTrueCondition().map_err(said)?;
        cache.SetTreeFilter(&all).map_err(said)?;
        let found = root
            .FindAllBuildCache(TreeScope_Subtree, &all, &cache)
            .map_err(said)?;
        (0..found.Length().map_err(said)?)
            .map(|index| {
                let element = found.GetElement(index).map_err(said)?;
                let rect = element.CachedBoundingRectangle().map_err(said)?;
                Ok(Seen {
                    frame: (
                        rect.left,
                        rect.top,
                        (rect.right - rect.left).max(0) as u32,
                        (rect.bottom - rect.top).max(0) as u32,
                    ),
                    id: element.CachedAutomationId().map_err(said)?.to_string(),
                    control: element.CachedControlType().map_err(said)?.0,
                    password: element.CachedIsPassword().map_err(said)?.as_bool(),
                })
            })
            .collect()
    }
}

/// Whether `window` shows a password field.
pub fn shows_password(window: u32) -> Result<bool, String> {
    asked(window, |uia, root| {
        // SAFETY: COM calls with live interfaces; plain property reads of live elements.
        unsafe {
            let password = uia
                .CreatePropertyCondition(UIA_IsPasswordPropertyId, &VARIANT::from(true))
                .map_err(said)?;
            let found = root.FindAll(TreeScope_Subtree, &password).map_err(said)?;
            for index in 0..found.Length().map_err(said)? {
                let element = found.GetElement(index).map_err(said)?;
                if !element.CurrentIsOffscreen().map_err(said)?.as_bool() {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    })
}

fn said(error: windows::core::Error) -> String {
    format!("UI Automation failed: {}", error.message())
}

/// Runs `work` on the UI Automation element of `window`, on a thread of its own that is given up
/// on after [`PATIENCE`].
fn asked<T: Send + 'static>(
    window: u32,
    work: impl FnOnce(&IUIAutomation2, &IUIAutomationElement) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: a fresh thread, initialised here and uninitialised after every COM object made
        // on it has been dropped. A stale window handle makes the calls fail.
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let found = (|| {
                let uia: IUIAutomation2 =
                    CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(said)?;
                uia.SetConnectionTimeout(CALL_MS).map_err(said)?;
                uia.SetTransactionTimeout(CALL_MS).map_err(said)?;
                let root = uia
                    .ElementFromHandle(HWND(window as usize as *mut _))
                    .map_err(said)?;
                work(&uia, &root)
            })();
            let _ = send.send(found);
            CoUninitialize();
        }
    });
    receive
        .recv_timeout(PATIENCE)
        .map_err(|_| "UI Automation did not answer in time".to_string())?
}
