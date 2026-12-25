//! azazel's own questions to UI Automation about password fields, for where the driver does not
//! say. No answer and no certain match are errors, never "no".

use std::sync::atomic::{AtomicBool, Ordering};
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
    // Elements that draw nothing share their frames with others that draw nothing.
    let frame = wanted
        .frame
        .filter(|f| f.2 > 0 && f.3 > 0)
        .ok_or("the driver gave no frame for it, or an empty one")?;
    // A wrapper has the place of the password field it holds, and passes text on to it.
    if seen.iter().any(|one| one.password && within(one.frame, frame)) {
        return Ok(true);
    }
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

fn within(inner: (i32, i32, u32, u32), outer: (i32, i32, u32, u32)) -> bool {
    let along = |a: i32, long: u32, b: i32, span: u32| {
        a >= b && i64::from(a) + i64::from(long) <= i64::from(b) + i64::from(span)
    };
    inner.2 > 0
        && inner.3 > 0
        && along(inner.0, inner.2, outer.0, outer.2)
        && along(inner.1, inner.3, outer.1, outer.3)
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
                        rect.right.saturating_sub(rect.left).max(0) as u32,
                        rect.bottom.saturating_sub(rect.top).max(0) as u32,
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

/// Set while a walk runs, also one nobody waits for any more.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Runs `work` on a thread of its own that is given up on after `patience`, one at a time: while
/// one that was given up on still runs, the next is refused at once.
fn one_at_a_time<T: Send + 'static>(
    busy: &'static AtomicBool,
    patience: Duration,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    struct Free(&'static AtomicBool);
    impl Drop for Free {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    if busy.swap(true, Ordering::AcqRel) {
        return Err("UI Automation is still busy with an earlier question".to_string());
    }
    let free = Free(busy);
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let found = work();
        // Before the answer, so that the next question finds it free.
        drop(free);
        let _ = send.send(found);
    });
    receive
        .recv_timeout(patience)
        .map_err(|_| "UI Automation did not answer in time".to_string())?
}

/// Runs `work` on the UI Automation element of `window`.
fn asked<T: Send + 'static>(
    window: u32,
    work: impl FnOnce(&IUIAutomation2, &IUIAutomationElement) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    one_at_a_time(&BUSY, PATIENCE, move || {
        // SAFETY: a fresh thread, initialised here and uninitialised after every COM object made
        // on it has been dropped. A stale window handle makes the calls fail.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(said)?;
            let found = (|| {
                let uia: IUIAutomation2 =
                    CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(said)?;
                uia.SetConnectionTimeout(CALL_MS).map_err(said)?;
                uia.SetTransactionTimeout(CALL_MS).map_err(said)?;
                let root = uia
                    .ElementFromHandle(HWND(window as i32 as isize as *mut _))
                    .map_err(said)?;
                work(&uia, &root)
            })();
            CoUninitialize();
            found
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(frame: (i32, i32, u32, u32), control: &str, password: bool) -> Seen {
        let at = CONTROLS.iter().position(|name| *name == control).unwrap();
        Seen {
            frame,
            id: String::new(),
            control: 50_000 + at as i32,
            password,
        }
    }

    fn wanted(frame: (i32, i32, u32, u32)) -> Wanted {
        Wanted {
            control: "Group".to_string(),
            frame: Some(frame),
            automation_id: String::new(),
        }
    }

    #[test]
    fn a_wrapper_of_a_password_field_counts_as_one() {
        let frame = (10, 10, 100, 20);
        let group = seen(frame, "Group", false);
        assert_eq!(matched(&[group], &wanted(frame)), Ok(false));
        for inner in [frame, (12, 12, 90, 16)] {
            let seen = [seen(frame, "Group", false), seen(inner, "Edit", true)];
            assert_eq!(matched(&seen, &wanted(frame)), Ok(true));
        }
        let beside = [seen(frame, "Group", false), seen((10, 40, 100, 20), "Edit", true)];
        assert_eq!(matched(&beside, &wanted(frame)), Ok(false));
    }

    #[test]
    fn an_empty_frame_identifies_nothing() {
        let empty = (0, 0, 0, 0);
        assert!(matched(&[seen(empty, "Group", false)], &wanted(empty)).is_err());
    }

    #[test]
    fn a_question_that_hangs_refuses_the_next_at_once() {
        static BUSY: AtomicBool = AtomicBool::new(false);
        let (release, held) = mpsc::channel::<()>();
        let hung = one_at_a_time(&BUSY, Duration::from_millis(1), move || {
            let _ = held.recv();
            Ok(())
        });
        assert!(hung.unwrap_err().contains("did not answer"));
        let next = one_at_a_time(&BUSY, Duration::from_secs(60), || Ok(()));
        assert!(next.unwrap_err().contains("still busy"));
        release.send(()).unwrap();
        while BUSY.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        assert_eq!(one_at_a_time(&BUSY, Duration::from_secs(60), || Ok(1)), Ok(1));
    }
}
