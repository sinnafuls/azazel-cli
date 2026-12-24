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

/// What the desktop says about who would receive input; a trait so that tests need no desktop.
pub trait Apps: Send + Sync {
    /// The application that has the keyboard focus.
    fn foreground(&self) -> Result<Names, String>;
    /// The application of the window `id`, as `windows` lists it.
    fn window(&self, id: u32) -> Result<Names, String>;
    /// The application whose window a click or a turn of the wheel at `x`,`y` of the screen
    /// reaches (`None`: wherever the pointer is); the answer is `None` where the platform cannot
    /// tell.
    fn at(&self, point: Option<(i32, i32)>) -> Option<Result<Names, String>>;
}

/// The real desktop.
pub struct Desktop;

fn identified(names: Names, which: &str) -> Result<Names, String> {
    if names.iter().all(|name| name.trim().is_empty()) {
        return Err(format!("the application {which} could not be identified"));
    }
    Ok(names)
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
        let windows = xcap::Window::all().map_err(|e| e.to_string())?;
        let window = windows
            .iter()
            .find(|w| w.id().is_ok_and(|own| own == id))
            .ok_or_else(|| format!("window {id} is gone"))?;
        #[cfg(windows)]
        let names = win::of_process(window.pid().map_err(|e| e.to_string())?);
        #[cfg(not(windows))]
        let names = other::of_window(window);
        identified(names, "of that window")
    }

    #[cfg(windows)]
    fn at(&self, point: Option<(i32, i32)>) -> Option<Result<Names, String>> {
        let point = point.map_or_else(super::pointer, Ok);
        Some(
            point
                .and_then(|(x, y)| win::at(x, y))
                .and_then(|names| identified(names, "under the pointer")),
        )
    }

    // shortcut: macOS and Linux check only the foreground application, not the window under the
    // pointer; upgrade when a hit test (CGWindowList order, XQueryPointer) is added for them
    #[cfg(not(windows))]
    fn at(&self, _: Option<(i32, i32)>) -> Option<Result<Names, String>> {
        None
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, POINT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOTOWNER, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, WindowFromPoint,
    };

    fn process_of(hwnd: HWND) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: a plain query; a null or stale handle leaves `pid` 0.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        (!hwnd.is_null() && pid != 0).then_some(pid)
    }

    pub fn foreground() -> Result<super::Names, String> {
        // SAFETY: a plain query.
        let hwnd = unsafe { GetForegroundWindow() };
        process_of(hwnd)
            .map(of_process)
            .ok_or_else(|| "no window has the focus".to_string())
    }

    /// The application of the window under the point, or of the window that owns it (a menu or a
    /// dialog belongs to its application).
    pub fn at(x: i32, y: i32) -> Result<super::Names, String> {
        // SAFETY: plain queries that take the point and the handle by value.
        let hwnd = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOTOWNER) };
        process_of(hwnd)
            .map(of_process)
            .ok_or_else(|| format!("there is no window at {x},{y}"))
    }

    pub fn of_process(pid: u32) -> super::Names {
        let mut names = super::Names::new();
        // SAFETY: the buffer and its length are passed together; the handle is closed.
        let file = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                None
            } else {
                let mut buffer = [0u16; 1024];
                let mut len = buffer.len() as u32;
                let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
                CloseHandle(process);
                (ok != 0).then(|| String::from_utf16_lossy(&buffer[..len as usize]))
            }
        };
        if let Some(path) = file {
            names.extend(path.rsplit(['\\', '/']).next().map(str::to_string));
        }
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
