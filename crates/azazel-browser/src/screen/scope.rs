//! `[screen] allow_apps`: input goes only to the applications the user listed.

/// The names the foreground application goes by: its program file (`notepad.exe`) and the name
/// the window system gives it (`Notepad`).
pub type Names = Vec<String>;

/// Whether input may go to an application with these `names` when `allowed` lists the permitted
/// ones. An empty list permits every application. A listed name matches case-insensitively,
/// whole, with or without a trailing `.exe`.
pub fn permits(allowed: &[String], names: &[String]) -> bool {
    let bare = |name: &str| {
        let name = name.trim().to_lowercase();
        name.strip_suffix(".exe").map(str::to_string).unwrap_or(name)
    };
    allowed.is_empty()
        || names.iter().any(|name| {
            let name = bare(name);
            !name.is_empty() && allowed.iter().any(|entry| bare(entry) == name)
        })
}

/// The process of the window `id`.
#[cfg(windows)]
pub(super) fn process_of_window(id: u32) -> Option<u32> {
    win::process_of(id as i32 as isize as _)
}

/// What the process `pid` is called, for a message.
#[cfg(windows)]
pub(super) fn program(pid: u32) -> String {
    let name = win::file_name(pid);
    name.unwrap_or_else(|| format!("process {pid}"))
}

/// What the desktop says about who would receive input; a trait so that tests need no desktop.
pub trait Apps: Send + Sync {
    /// The application that has the keyboard focus.
    fn foreground(&self) -> Result<Names, String>;
    /// The application of the window `id`, as `windows` lists it.
    fn window(&self, id: u32) -> Result<Names, String>;
    /// The process of the window `id`; `None` when there is no such window.
    fn owner(&self, id: u32) -> Option<u32>;
    /// The applications a click or a turn of the wheel at `x`,`y` of the screen reaches (`None`:
    /// wherever the pointer is): that of the window under the point and that of the top-level
    /// window it is in, which both have to be listed. The answer is `None` where the platform
    /// cannot tell.
    fn at(&self, point: Option<(i32, i32)>) -> Option<Result<[Names; 2], String>>;

    // What input through the driver asks. Without an answer nothing is sent or drawn.

    /// The window a selector names: an id, or part of a title.
    fn find(&self, _selector: &serde_json::Value) -> Result<Window, String> {
        Err("the windows of this desktop cannot be asked about".to_string())
    }
    /// Every window the selector names.
    fn matching(&self, selector: &serde_json::Value) -> Result<Vec<Window>, String> {
        self.find(selector).map(|window| vec![window])
    }
    /// The window class of `id`, then those of the windows inside it.
    fn classes(&self, _id: u32) -> Result<Vec<String>, String> {
        Err("the windows of this desktop cannot be asked about".to_string())
    }
    /// Whether the window `id`, or a window inside it, has its program's keyboard focus.
    fn holds_focus(&self, _id: u32) -> bool {
        false
    }
    /// The application of the window inside `id` at this point of the screen; `None` where it
    /// is `id` itself.
    fn inner(&self, _id: u32, _point: (i32, i32)) -> Result<Option<Names>, String> {
        Err("the windows of this desktop cannot be asked about".to_string())
    }
    /// Where the window `id` is now.
    fn place(&self, _id: u32) -> Result<super::Placement, String> {
        Err("the windows of this desktop cannot be asked about".to_string())
    }
    /// Whether the window `id` is what is seen at this point of the screen.
    fn visible_at(&self, _id: u32, _point: (i32, i32)) -> bool {
        false
    }
    /// What the element of the window `id` that `wanted` describes is.
    fn field(&self, _id: u32, _wanted: &Wanted) -> Result<Field, String> {
        Err("this platform has no way to ask".to_string())
    }
    /// [`Apps::field`] of each, asked at once.
    fn fields(&self, id: u32, wanted: &[Wanted]) -> Vec<Result<Field, String>> {
        wanted.iter().map(|one| self.field(id, one)).collect()
    }
    /// Whether the window `id` shows a password field.
    fn shows_password(&self, _id: u32) -> Result<bool, String> {
        Err("this platform has no way to ask".to_string())
    }
    /// The window in front and its process.
    fn front(&self) -> Option<(u32, u32)> {
        None
    }
    /// Brings the window `id` to the front; `may_tap` is the check before a key is pressed for it.
    fn bring(&self, _id: u32, _may_tap: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        Err("windows cannot be brought to the front here".to_string())
    }
}

/// A window, as `Apps::find` names it.
#[derive(Debug, Clone)]
pub struct Window {
    pub id: u32,
    pub pid: u32,
    pub title: String,
}

/// What UI Automation says of an element that is to be acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// A password field, or what holds one.
    pub password: bool,
    /// Text for it reaches it: it has a value to set, or a window of its own.
    pub takes_text: bool,
    /// It can be told to scroll sideways, and up and down.
    pub scrolls: (bool, bool),
}

/// An element as the driver saw it, to be found again without it.
#[derive(Debug, Clone)]
#[cfg_attr(not(windows), allow(dead_code, reason = "only Windows can ask"))]
pub struct Wanted {
    /// The control type by its UI Automation name, such as `Document`.
    pub control: String,
    /// `x`, `y`, width, height on screen.
    pub frame: Option<(i32, i32, u32, u32)>,
    pub automation_id: String,
}

/// The real desktop.
pub struct Desktop;

fn identified(names: Names, which: &str) -> Result<Names, String> {
    if names.iter().all(|name| name.trim().is_empty()) {
        return Err(format!("the application {which} could not be identified"));
    }
    Ok(names)
}

/// The processes that must both be listed for input to reach a window: that of the window (`hit`)
/// and that of its top-level window (`root`). `frame` is `Some` when the top-level window is the
/// frame Windows draws around a Store app, and holds the process of the app inside it: the frame,
/// and what of it was hit, belong to `ApplicationFrameHost.exe` and stand for that app.
#[cfg(any(windows, test))]
fn receiving(hit: u32, root: u32, frame: Option<Option<u32>>) -> Result<[u32; 2], String> {
    match frame {
        None => Ok([hit, root]),
        Some(Some(app)) => Ok([if hit == root { app } else { hit }, app]),
        Some(None) => Err(
            "the Store app inside this window could not be identified (it may be \
                           minimised or suspended)"
                .to_string(),
        ),
    }
}

impl Apps for Desktop {
    fn foreground(&self) -> Result<Names, String> {
        #[cfg(windows)]
        let names = win::foreground();
        #[cfg(not(windows))]
        let names = other::foreground();
        identified(names?, "in the foreground")
    }

    fn window(&self, id: u32) -> Result<Names, String> {
        #[cfg(windows)]
        let names = win::window(id)?;
        #[cfg(not(windows))]
        let names = {
            let windows = xcap::Window::all().map_err(|e| e.to_string())?;
            let window = windows
                .iter()
                .find(|w| w.id().is_ok_and(|own| own == id))
                .ok_or_else(|| format!("window {id} is gone"))?;
            other::of_window(window)
        };
        identified(names, "of that window")
    }

    fn find(&self, selector: &serde_json::Value) -> Result<Window, String> {
        let window = super::find_window(selector)?;
        let lib = |e: xcap::XCapError| e.to_string();
        Ok(Window {
            id: window.id().map_err(lib)?,
            pid: window.pid().map_err(lib)?,
            title: window.title().unwrap_or_default(),
        })
    }

    fn matching(&self, selector: &serde_json::Value) -> Result<Vec<Window>, String> {
        let windows = super::matching_windows(selector)?;
        windows
            .iter()
            .map(|window| {
                let lib = |e: xcap::XCapError| e.to_string();
                Ok(Window {
                    id: window.id().map_err(lib)?,
                    pid: window.pid().map_err(lib)?,
                    title: window.title().unwrap_or_default(),
                })
            })
            .collect()
    }

    #[cfg(windows)]
    fn classes(&self, id: u32) -> Result<Vec<String>, String> {
        win::classes(id)
    }

    #[cfg(windows)]
    fn holds_focus(&self, id: u32) -> bool {
        win::holds_focus(id)
    }

    #[cfg(windows)]
    fn inner(&self, id: u32, (x, y): (i32, i32)) -> Result<Option<Names>, String> {
        match win::inner(id, x, y)? {
            Some(names) => identified(names, "inside that window").map(Some),
            None => Ok(None),
        }
    }

    fn place(&self, id: u32) -> Result<super::Placement, String> {
        super::placement(super::Target::Window(u64::from(id)))
    }

    #[cfg(windows)]
    fn visible_at(&self, id: u32, (x, y): (i32, i32)) -> bool {
        win::root_at(x, y) == Some(id)
    }

    #[cfg(windows)]
    fn field(&self, id: u32, wanted: &Wanted) -> Result<Field, String> {
        let mut answers = super::uia::fields(id, std::slice::from_ref(wanted));
        answers.pop().unwrap_or_else(|| Err("no answer".to_string()))
    }

    #[cfg(windows)]
    fn fields(&self, id: u32, wanted: &[Wanted]) -> Vec<Result<Field, String>> {
        super::uia::fields(id, wanted)
    }

    #[cfg(windows)]
    fn shows_password(&self, id: u32) -> Result<bool, String> {
        super::uia::shows_password(id)
    }

    #[cfg(windows)]
    fn front(&self) -> Option<(u32, u32)> {
        win::front()
    }

    fn bring(&self, id: u32, may_tap: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        super::focus(&super::find_window(&serde_json::json!(id))?, may_tap)
    }

    fn owner(&self, id: u32) -> Option<u32> {
        // Asked as `elements` asked when it read the window.
        let windows = xcap::Window::all().ok()?;
        let window = windows.iter().find(|w| w.id().is_ok_and(|own| own == id))?;
        window.pid().ok()
    }

    #[cfg(windows)]
    fn at(&self, point: Option<(i32, i32)>) -> Option<Result<[Names; 2], String>> {
        let point = point.map_or_else(super::pointer, Ok);
        Some(point.and_then(|(x, y)| win::at(x, y)).and_then(|[hit, root]| {
            Ok([
                identified(hit, "under the pointer")?,
                identified(root, "under the pointer")?,
            ])
        }))
    }

    // shortcut: macOS and Linux check only the foreground application, not the window under the
    // pointer; upgrade when a hit test (CGWindowList order, XQueryPointer) is added for them
    #[cfg(not(windows))]
    fn at(&self, _: Option<(i32, i32)>) -> Option<Result<[Names; 2], String>> {
        None
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, EnumChildWindows,
        FindWindowExW, GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW, GetForegroundWindow,
        GetGUIThreadInfo, GetWindowThreadProcessId, IsChild, WindowFromPoint,
    };

    pub fn process_of(hwnd: HWND) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: a plain query; a null or stale handle leaves `pid` 0.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        (!hwnd.is_null() && pid != 0).then_some(pid)
    }

    /// The process of the app inside `root`, when `root` is the frame of a Store app.
    fn hosted(root: HWND, root_process: u32) -> Option<Option<u32>> {
        let mut class = [0u16; 64];
        // SAFETY: the buffer and its length are passed together.
        let len = unsafe { GetClassNameW(root, class.as_mut_ptr(), class.len() as i32) };
        let framed = String::from_utf16_lossy(&class[..len.max(0) as usize]) == "ApplicationFrameWindow"
            && file_name(root_process)
                .is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"));
        framed.then(|| {
            let core: Vec<u16> = "Windows.UI.Core.CoreWindow\0".encode_utf16().collect();
            // SAFETY: `core` is NUL-terminated and outlives the call.
            let child = unsafe { FindWindowExW(root, std::ptr::null_mut(), core.as_ptr(), std::ptr::null()) };
            process_of(child).filter(|&app| app != root_process)
        })
    }

    /// The processes input to `hwnd` reaches (see `super::receiving`); `None` for no window.
    fn processes(hwnd: HWND) -> Result<Option<[u32; 2]>, String> {
        // SAFETY: a plain query; a null or stale handle gives null.
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        match (process_of(hwnd), process_of(root)) {
            (Some(hit), Some(top)) => super::receiving(hit, top, hosted(root, top)).map(Some),
            _ => Ok(None),
        }
    }

    fn class(hwnd: HWND) -> String {
        let mut class = [0u16; 256];
        // SAFETY: the buffer and its length are passed together.
        let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
        String::from_utf16_lossy(&class[..len.max(0) as usize])
    }

    pub fn classes(id: u32) -> Result<Vec<String>, String> {
        /// SAFETY: `into` is the `Vec` handed to `EnumChildWindows`, alive for the call.
        unsafe extern "system" fn add(child: HWND, into: LPARAM) -> i32 {
            // SAFETY: as above.
            unsafe { (*(into as *mut Vec<String>)).push(class(child)) };
            1
        }
        let top = id as i32 as isize as HWND;
        let name = class(top);
        if name.is_empty() {
            return Err(format!("window {id} is gone"));
        }
        let mut found = vec![name];
        // SAFETY: the callback gets the pointer to `found`, which outlives the enumeration.
        unsafe { EnumChildWindows(top, Some(add), &raw mut found as LPARAM) };
        Ok(found)
    }

    /// The application of the deepest child of `id` at the point, as Cua Driver finds the
    /// window it posts to; `None` for `id` itself.
    pub fn inner(id: u32, x: i32, y: i32) -> Result<Option<super::Names>, String> {
        let top = id as i32 as isize as HWND;
        let mut at = top;
        for _ in 0..16 {
            let mut point = POINT { x, y };
            // SAFETY: plain queries; a stale handle makes them fail.
            let child = unsafe {
                ScreenToClient(at, &mut point);
                ChildWindowFromPointEx(
                    at,
                    point,
                    CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
                )
            };
            if child.is_null() || child == at {
                break;
            }
            at = child;
        }
        if at == top {
            return Ok(None);
        }
        let pid = process_of(at).ok_or_else(|| format!("window {id} changed"))?;
        Ok(Some(of_process(pid)))
    }

    pub fn holds_focus(id: u32) -> bool {
        /// SAFETY: `into` is the `Vec` handed to `EnumChildWindows`, alive for the call.
        unsafe extern "system" fn add(child: HWND, into: LPARAM) -> i32 {
            // SAFETY: as above.
            unsafe { (*(into as *mut Vec<HWND>)).push(child) };
            1
        }
        let top = id as i32 as isize as HWND;
        let mut windows = vec![top];
        // SAFETY: `windows` outlives the synchronous enumeration.
        unsafe { EnumChildWindows(top, Some(add), &raw mut windows as LPARAM) };
        windows.into_iter().any(|window| {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: plain queries into a struct of the size it says.
            unsafe {
                let thread = GetWindowThreadProcessId(window, std::ptr::null_mut());
                thread != 0
                    && GetGUIThreadInfo(thread, &mut info) != 0
                    && !info.hwndFocus.is_null()
                    && (info.hwndFocus == top || IsChild(top, info.hwndFocus) != 0)
            }
        })
    }

    pub fn front() -> Option<(u32, u32)> {
        // SAFETY: a plain query.
        let hwnd = unsafe { GetForegroundWindow() };
        Some((hwnd as usize as u32, process_of(hwnd)?))
    }

    /// The top-level window seen at the point.
    pub fn root_at(x: i32, y: i32) -> Option<u32> {
        // SAFETY: plain queries; a null handle gives null.
        let root = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
        (!root.is_null()).then_some(root as usize as u32)
    }

    pub fn foreground() -> Result<super::Names, String> {
        // SAFETY: a plain query.
        let hwnd = unsafe { GetForegroundWindow() };
        let [_, app] = processes(hwnd)?.ok_or("no window has the focus")?;
        Ok(of_process(app))
    }

    /// The application of the window `id`; the ids are the handles, which have 32 bits.
    pub fn window(id: u32) -> Result<super::Names, String> {
        let hwnd = id as i32 as isize as HWND;
        let [_, app] = processes(hwnd)?.ok_or_else(|| format!("window {id} is gone"))?;
        Ok(of_process(app))
    }

    /// The applications of the window under the point and of the top-level window it is in.
    pub fn at(x: i32, y: i32) -> Result<[super::Names; 2], String> {
        // SAFETY: a plain query that takes the point by value.
        let hwnd = unsafe { WindowFromPoint(POINT { x, y }) };
        let [hit, root] = processes(hwnd)?.ok_or_else(|| format!("there is no window at {x},{y}"))?;
        let names = of_process(hit);
        let top = if root == hit {
            names.clone()
        } else {
            of_process(root)
        };
        Ok([names, top])
    }

    pub fn file_name(pid: u32) -> Option<String> {
        // SAFETY: the buffer and its length are passed together; the handle is closed.
        let path = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut buffer = [0u16; 1024];
            let mut len = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
            CloseHandle(process);
            (ok != 0).then(|| String::from_utf16_lossy(&buffer[..len as usize]))?
        };
        path.rsplit(['\\', '/']).next().map(str::to_string)
    }

    pub fn of_process(pid: u32) -> super::Names {
        let mut names = super::Names::new();
        names.extend(file_name(pid));
        // The name Windows shows for the program (its file description), which is what `windows`
        // lists as the app.
        if let Ok(windows) = xcap::Window::all()
            && let Some(own) = windows.iter().find(|w| w.pid().is_ok_and(|p| p == pid))
            && let Ok(app) = own.app_name()
        {
            names.push(app);
        }
        names
    }
}

#[cfg(not(windows))]
mod other {
    pub fn foreground() -> Result<super::Names, String> {
        let windows = xcap::Window::all().map_err(|e| e.to_string())?;
        let focused = windows
            .iter()
            .find(|w| w.is_focused().unwrap_or(false))
            .ok_or("no window has the focus")?;
        Ok(of_window(focused))
    }

    pub fn of_window(window: &xcap::Window) -> super::Names {
        let mut names = super::Names::new();
        names.extend(window.app_name().ok());
        #[cfg(target_os = "linux")]
        if let Ok(pid) = window.pid()
            && let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe"))
        {
            names.extend(exe.file_name().map(|n| n.to_string_lossy().into_owned()));
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(of: &[&str]) -> Vec<String> {
        of.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_window_and_its_top_level_window_both_count() {
        // Another process's window inside a listed application's window.
        assert_eq!(receiving(7, 1, None), Ok([7, 1]));
        // A Store app: its content, and the frame around it.
        assert_eq!(receiving(5, 2, Some(Some(5))), Ok([5, 5]));
        assert_eq!(receiving(2, 2, Some(Some(5))), Ok([5, 5]));
        // A third process's window inside the frame still counts for itself.
        assert_eq!(receiving(9, 2, Some(Some(5))), Ok([9, 5]));
        let error = receiving(2, 2, Some(None)).unwrap_err();
        assert!(error.contains("could not be identified"), "{error}");
    }

    /// Reads the desktop, changes nothing: `cargo test -p azazel-browser --features screen --
    /// --ignored the_desktop_tells`.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a desktop with a window in front"]
    fn the_desktop_tells_who_receives_input() {
        assert!(!Desktop.foreground().unwrap().is_empty());
        let [hit, root] = Desktop.at(None).unwrap().unwrap();
        assert!(!hit.is_empty() && !root.is_empty());
    }

    #[test]
    fn an_empty_list_permits_every_application() {
        assert!(permits(&[], &names(&["anything.exe"])));
    }

    #[test]
    fn the_exe_name_or_the_app_name_matches_whole_and_without_case() {
        let allowed = names(&["Notepad", "game.exe"]);
        assert!(permits(&allowed, &names(&["notepad.exe", "Editor"])));
        assert!(permits(&allowed, &names(&["Game.EXE"])));
        assert!(permits(&allowed, &names(&["x.exe", "NOTEPAD"])));
        // Whole names only: a longer name that contains a listed one does not match.
        assert!(!permits(&allowed, &names(&["notepad++.exe"])));
        assert!(!permits(&allowed, &names(&["mygame.exe"])));
        // Nothing known about the application, nothing permitted.
        assert!(!permits(&allowed, &names(&["", " "])));
        assert!(!permits(&allowed, &[]));
    }
}
