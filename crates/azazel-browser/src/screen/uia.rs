//! azazel's own questions to UI Automation about password fields, for where the driver does not
//! say. No answer and no certain match are errors, never "no".

use std::collections::BTreeSet;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_IsPasswordPropertyId, UIA_IsValuePatternAvailablePropertyId, UIA_NativeWindowHandlePropertyId,
    UIA_ScrollHorizontallyScrollablePropertyId, UIA_ScrollVerticallyScrollablePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
};
use windows::core::BSTR;

use super::acting::chromium;
use super::driven::locked;
use super::scope::{self, Field, Wanted};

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
    takes_text: bool,
    scrolls: (bool, bool),
}

/// What the element of `window` that each of `wanted` describes is. It is found by frame and
/// automation id; the control type decides only between several, and for an element with no id:
/// clients of UI Automation do not all name a control's type alike.
pub fn fields(window: u32, wanted: &[Wanted]) -> Vec<Result<Field, String>> {
    let looked = wanted.to_vec();
    match asked(window, move |uia, root| walk(uia, root, &looked)) {
        Ok(seen) => wanted.iter().map(|one| matched(&seen, one)).collect(),
        Err(why) => wanted.iter().map(|_| Err(why.clone())).collect(),
    }
}

fn control_type(name: &str) -> Option<i32> {
    let at = CONTROLS.iter().position(|control| *control == name)?;
    Some(50_000 + at as i32)
}

fn matched(seen: &[Seen], wanted: &Wanted) -> Result<Field, String> {
    let kind = control_type(&wanted.control);
    // Elements that draw nothing share their frames with others that draw nothing.
    let frame = wanted
        .frame
        .filter(|f| f.2 > 0 && f.3 > 0)
        .ok_or("the driver gave no frame for it, or an empty one")?;
    // A wrapper has the place of the password field it holds, and passes text on to it.
    let holds = seen.iter().any(|one| one.password && within(one.frame, frame));
    let mut there: Vec<&Seen> = seen
        .iter()
        .filter(|one| one.frame == frame && one.id == wanted.automation_id)
        .collect();
    if there.len() > 1 || wanted.automation_id.is_empty() {
        there.retain(|one| Some(one.control) == kind);
    }
    match there.as_slice() {
        [one] => Ok(Field {
            password: holds || one.password,
            takes_text: one.takes_text,
            scrolls: one.scrolls,
        }),
        _ if holds => Ok(Field {
            password: true,
            takes_text: false,
            scrolls: (false, false),
        }),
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

/// The elements of the window that can decide about `wanted`, with what is matched on, in one
/// call across processes: every password field, and every element with a wanted id, or, for one
/// that has no id, of its control type.
fn walk(uia: &IUIAutomation2, root: &IUIAutomationElement, wanted: &[Wanted]) -> Result<Vec<Seen>, String> {
    // SAFETY: COM calls with live interfaces, on the thread that made them.
    unsafe {
        let cache = uia.CreateCacheRequest().map_err(said)?;
        for property in [
            UIA_BoundingRectanglePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsPasswordPropertyId,
            UIA_NativeWindowHandlePropertyId,
            UIA_IsValuePatternAvailablePropertyId,
            UIA_ValueIsReadOnlyPropertyId,
            UIA_ScrollHorizontallyScrollablePropertyId,
            UIA_ScrollVerticallyScrollablePropertyId,
            UIA_ClassNamePropertyId,
        ] {
            cache.AddProperty(property).map_err(said)?;
        }
        // Everything: the default leaves out what is in no control view.
        let all = uia.CreateTrueCondition().map_err(said)?;
        cache.SetTreeFilter(&all).map_err(said)?;
        let ids: BTreeSet<&str> = wanted.iter().map(|one| one.automation_id.as_str()).collect();
        let kinds: BTreeSet<i32> = wanted
            .iter()
            .filter(|one| one.automation_id.is_empty())
            .filter_map(|one| control_type(&one.control))
            .collect();
        let values = std::iter::once((UIA_IsPasswordPropertyId, VARIANT::from(true)))
            .chain(
                ids.iter()
                    .filter(|id| !id.is_empty())
                    .map(|id| (UIA_AutomationIdPropertyId, VARIANT::from(BSTR::from(*id)))),
            )
            .chain(
                kinds
                    .iter()
                    .map(|kind| (UIA_ControlTypePropertyId, VARIANT::from(*kind))),
            );
        let conditions = values
            .map(|(property, value)| {
                uia.CreatePropertyCondition(property, &value)
                    .map(Some)
                    .map_err(said)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let any = match conditions.as_slice() {
            [Some(one)] => one.clone(),
            several => uia.CreateOrConditionFromNativeArray(several).map_err(said)?,
        };
        let window = root.CurrentNativeWindowHandle().map_err(said)?;
        let found = root
            .FindAllBuildCache(TreeScope_Subtree, &any, &cache)
            .map_err(said)?;
        (0..found.Length().map_err(said)?)
            .map(|index| {
                let element = found.GetElement(index).map_err(said)?;
                let rect = element.CachedBoundingRectangle().map_err(said)?;
                let flag = |property| -> Result<bool, String> {
                    let value = element.GetCachedPropertyValue(property).map_err(said)?;
                    Ok(bool::try_from(&value).unwrap_or(false))
                };
                let own = element.CachedNativeWindowHandle().map_err(said)?;
                // Where Cua Driver 0.85.0 sends text for an element (`tools/type_text.rs`): into
                // its value, else to its own window unless that is a browser view, else to
                // whatever has the focus.
                let class = element.CachedClassName().map_err(said)?.to_string();
                let takes_text = !own.is_invalid() && own != window && !chromium(&class)
                    || flag(UIA_IsValuePatternAvailablePropertyId)? && !flag(UIA_ValueIsReadOnlyPropertyId)?;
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
                    takes_text,
                    scrolls: (
                        flag(UIA_ScrollHorizontallyScrollablePropertyId)?,
                        flag(UIA_ScrollVerticallyScrollablePropertyId)?,
                    ),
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

/// How many walks may run at once, one of each program. One that was given up on goes on until
/// its program answers or closes, however long that is, and keeps its place until then.
const WALKS: usize = 4;

/// The processes being walked, also those nobody waits for any more.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Runs `work`, a walk of the process `pid`, on a thread of its own that is given up on after
/// `patience`. Refused at once while that process is walked, or [`WALKS`] others are.
fn guarded<T: Send + 'static>(
    running: &'static Mutex<Vec<u32>>,
    pid: u32,
    patience: Duration,
    name: fn(u32) -> String,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    struct Place(&'static Mutex<Vec<u32>>, u32);
    impl Drop for Place {
        fn drop(&mut self) {
            locked(self.0).retain(|pid| *pid != self.1);
        }
    }
    let place = {
        let mut walked = locked(running);
        if walked.contains(&pid) {
            return Err(format!(
                "UI Automation is still busy with an earlier question to {}; closing it or \
                 restarting azazel clears a question it never answers",
                name(pid)
            ));
        }
        if walked.len() >= WALKS {
            let names: Vec<String> = walked.iter().map(|pid| name(*pid)).collect();
            return Err(format!(
                "UI Automation is still waiting for {}; closing those programs or restarting \
                 azazel clears it",
                names.join(", ")
            ));
        }
        walked.push(pid);
        Place(running, pid)
    };
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let found = work();
        // Before the answer, so that the next question finds it free.
        drop(place);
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
    let pid = scope::process_of_window(window).ok_or_else(|| format!("window {window} is gone"))?;
    guarded(&RUNNING, pid, PATIENCE, scope::program, move || {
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
            takes_text: false,
            scrolls: (false, false),
        }
    }

    fn wanted(frame: (i32, i32, u32, u32)) -> Wanted {
        Wanted {
            control: "Group".to_string(),
            frame: Some(frame),
            automation_id: String::new(),
        }
    }

    fn password(seen: &[Seen], wanted: &Wanted) -> Result<bool, String> {
        matched(seen, wanted).map(|field| field.password)
    }

    #[test]
    fn a_wrapper_of_a_password_field_counts_as_one() {
        let frame = (10, 10, 100, 20);
        let group = seen(frame, "Group", false);
        assert_eq!(password(&[group], &wanted(frame)), Ok(false));
        for inner in [frame, (12, 12, 90, 16)] {
            let seen = [seen(frame, "Group", false), seen(inner, "Edit", true)];
            assert_eq!(password(&seen, &wanted(frame)), Ok(true));
        }
        let beside = [seen(frame, "Group", false), seen((10, 40, 100, 20), "Edit", true)];
        assert_eq!(password(&beside, &wanted(frame)), Ok(false));
    }

    #[test]
    fn an_empty_frame_identifies_nothing() {
        let empty = (0, 0, 0, 0);
        assert!(matched(&[seen(empty, "Group", false)], &wanted(empty)).is_err());
    }

    #[test]
    fn a_field_that_moved_since_it_was_listed_is_not_cleared() {
        let listed = (10, 10, 100, 20);
        let moved = [seen((10, 60, 100, 20), "Group", false)];
        assert!(matched(&moved, &wanted(listed)).is_err());
        // A password field elsewhere says nothing about the one asked about.
        let password = [seen((10, 60, 100, 20), "Edit", true)];
        assert!(matched(&password, &wanted(listed)).is_err());
    }

    fn program(pid: u32) -> String {
        format!("program {pid}")
    }

    const LONG: Duration = Duration::from_secs(60);

    /// A walk that hangs until the sender is used or dropped.
    fn stuck(running: &'static Mutex<Vec<u32>>, pid: u32) -> mpsc::Sender<()> {
        let (release, held) = mpsc::channel::<()>();
        let walk = guarded(running, pid, Duration::from_millis(1), program, move || {
            let _ = held.recv();
            Ok(())
        });
        assert!(walk.unwrap_err().contains("did not answer"));
        release
    }

    fn ask(running: &'static Mutex<Vec<u32>>, pid: u32) -> Result<u32, String> {
        guarded(running, pid, LONG, program, move || Ok(pid))
    }

    fn freed(running: &'static Mutex<Vec<u32>>, pid: u32) {
        while locked(running).contains(&pid) {
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_program_that_hangs_refuses_only_itself() {
        static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let release = stuck(&RUNNING, 1);
        assert_eq!(ask(&RUNNING, 2), Ok(2));
        let again = ask(&RUNNING, 1).unwrap_err();
        assert!(
            again.contains("still busy") && again.contains("program 1"),
            "{again}"
        );
        release.send(()).unwrap();
        freed(&RUNNING, 1);
        assert_eq!(ask(&RUNNING, 1), Ok(1));
    }

    #[test]
    fn four_stuck_walks_refuse_a_fifth_until_one_returns() {
        static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut held: Vec<_> = (1..=4).map(|pid| stuck(&RUNNING, pid)).collect();
        let fifth = ask(&RUNNING, 5).unwrap_err();
        assert!(
            fifth.contains("program 1, program 2, program 3, program 4"),
            "{fifth}"
        );
        assert!(fifth.contains("restarting azazel"), "{fifth}");
        held.remove(0).send(()).unwrap();
        freed(&RUNNING, 1);
        assert_eq!(ask(&RUNNING, 5), Ok(5));
    }

    #[test]
    fn a_walk_that_fails_or_panics_gives_its_place_back() {
        static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let failed = guarded::<()>(&RUNNING, 1, LONG, program, || Err("no".to_string()));
        assert_eq!(failed, Err("no".to_string()));
        assert!(guarded::<()>(&RUNNING, 2, LONG, program, || panic!("walk")).is_err());
        freed(&RUNNING, 2);
        assert!(locked(&RUNNING).is_empty());
    }
}
