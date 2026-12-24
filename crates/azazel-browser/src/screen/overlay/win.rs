//! The overlay's windows: layered, click-through, never activated and kept out of captures, on a
//! thread of their own that sleeps unless something changes. When that thread or the process
//! ends, Windows destroys them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_FAILED, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, FW_NORMAL, FW_SEMIBOLD, GdiFlush,
    GetMonitorInfoW, GetTextExtentPoint32W, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, OUT_DEFAULT_PRECIS,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetWindowRect,
    HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
    PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use super::draw::{self, Bitmap, CursorState, Mask};
use super::scene::{Scene, Screen, screen_of};
use super::{Cue, Overlay, Point};

const CLASS: &str = "AzazelScreenOverlay";
/// The first build whose `WDA_EXCLUDEFROMCAPTURE` leaves the window out of captures; before it
/// the window shows up black in them.
const EXCLUDING_BUILD: u32 = 19041;
/// The strips and the pill.
const FRAME_LAYERS: usize = 5;
/// The longest dropping the overlay waits for its thread: the windows go with the process anyway.
const QUIT_WAIT: Duration = Duration::from_millis(200);
/// How many rendered labels are kept.
const KEPT_MASKS: usize = 32;
/// The longest a capture waits for the overlay to leave the screen.
const CONCEAL_WAIT: Duration = Duration::from_millis(200);

enum Message {
    Cue(Cue),
    /// Take the windows off the screen, or put them back; answers when done.
    Conceal(bool, Option<mpsc::Sender<()>>),
    Quit,
}

/// The event the thread sleeps on.
struct Wake(HANDLE);

// SAFETY: an event handle is a process-wide name for a kernel object; any thread may signal it.
unsafe impl Send for Wake {}
// SAFETY: as above.
unsafe impl Sync for Wake {}

impl Drop for Wake {
    fn drop(&mut self) {
        // SAFETY: the handle this value created, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

struct Thread {
    messages: mpsc::Sender<Message>,
    wake: Arc<Wake>,
    /// Set when the windows cannot be kept out of captures, so they have to be hidden.
    conceals: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Thread {
    fn start() -> Option<Thread> {
        // SAFETY: no attributes and no name; the handle is owned by `Wake`.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            tracing::debug!("screen overlay: no event: {}", std::io::Error::last_os_error());
            return None;
        }
        let wake = Arc::new(Wake(event));
        let conceals = Arc::new(AtomicBool::new(build() < EXCLUDING_BUILD));
        let (messages, inbox) = mpsc::channel();
        let (theirs, flag) = (wake.clone(), conceals.clone());
        let join = std::thread::Builder::new()
            .name("screen-overlay".to_string())
            .spawn(move || serve(&inbox, &theirs, &flag));
        match join {
            Ok(join) => Some(Thread {
                messages,
                wake,
                conceals,
                join: Some(join),
            }),
            Err(e) => {
                tracing::debug!("screen overlay: no thread: {e}");
                None
            }
        }
    }

    /// Never blocks: the channel is unbounded and nothing is waited for.
    fn send(&self, message: Message) {
        if self.messages.send(message).is_ok() {
            // SAFETY: the event lives as long as `self.wake`.
            unsafe { SetEvent(self.wake.0) };
        }
    }
}

/// The overlay on Windows. Its thread starts with the first thing to show.
#[derive(Default)]
pub struct WindowsOverlay(OnceLock<Option<Thread>>);

impl Overlay for WindowsOverlay {
    fn cue(&self, cue: Cue) {
        // Hiding what was never shown starts nothing.
        let thread = if cue == Cue::Hide {
            self.0.get()
        } else {
            Some(self.0.get_or_init(Thread::start))
        };
        if let Some(Some(thread)) = thread {
            thread.send(Message::Cue(cue));
        }
    }

    fn draws(&self) -> bool {
        let thread = self.0.get_or_init(Thread::start).as_ref();
        thread.is_some_and(|thread| thread.join.as_ref().is_some_and(|join| !join.is_finished()))
    }

    fn conceal(&self) -> Option<Box<dyn Send + '_>> {
        let thread = self.0.get()?.as_ref()?;
        if !thread.conceals.load(Ordering::Relaxed) {
            return None;
        }
        let (done, hidden) = mpsc::channel();
        thread.send(Message::Conceal(true, Some(done)));
        if hidden.recv_timeout(CONCEAL_WAIT).is_err() {
            tracing::debug!("screen overlay: not hidden in time for a capture");
        }
        Some(Box::new(Concealed(thread)))
    }
}

struct Concealed<'a>(&'a Thread);

impl Drop for Concealed<'_> {
    fn drop(&mut self) {
        self.0.send(Message::Conceal(false, None));
    }
}

impl Drop for WindowsOverlay {
    fn drop(&mut self) {
        if let Some(Some(thread)) = self.0.get_mut() {
            thread.send(Message::Quit);
            // A thread stuck in a system call is left behind rather than holding up the exit.
            if let Some(join) = thread.join.take() {
                let begun = Instant::now();
                while !join.is_finished() && begun.elapsed() < QUIT_WAIT {
                    std::thread::sleep(Duration::from_millis(2));
                }
                if join.is_finished() {
                    let _ = join.join();
                }
            }
        }
    }
}

fn build() -> u32 {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure carries its size, as the call requires.
    if unsafe { RtlGetVersion(&mut version) } == 0 {
        version.dwBuildNumber
    } else {
        0
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// A memory picture Windows can draw from and into.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut [u8; 4],
    width: u32,
    height: u32,
}

impl Surface {
    fn new(width: u32, height: u32) -> Option<Surface> {
        let (width, height) = (width.max(1), height.max(1));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative: rows run from the top.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the header describes the 32-bit section whose pointer comes back in `bits`;
        // what is created here is released in `Drop`.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Surface {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    fn pixels(&mut self) -> &mut [[u8; 4]] {
        // SAFETY: the section holds width × height 32-bit pixels and lives as long as `self`.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: releases what `new` created, after putting the DC's own bitmap back.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// The text is drawn this many times larger and averaged down: GDI's own smoothing is rough at
/// small sizes, and fits letters to the pixel grid unevenly.
const OVERSAMPLE: u32 = 4;

/// How much of each pixel `text` covers, in Segoe UI `size` pixels high.
pub fn text(text: &str, size: f32, semibold: bool) -> Mask {
    let empty = Mask {
        width: 0,
        height: 0,
        coverage: Vec::new(),
    };
    let letters: Vec<u16> = text.encode_utf16().collect();
    let face = wide("Segoe UI");
    let weight = if semibold { FW_SEMIBOLD } else { FW_NORMAL };
    // SAFETY: the strings outlive the calls; the font is deselected and deleted, and the DC
    // used for measuring deleted, before returning.
    unsafe {
        let measure = CreateCompatibleDC(null_mut());
        let font = CreateFontW(
            -(size.round() as i32 * OVERSAMPLE as i32),
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            OUT_DEFAULT_PRECIS.into(),
            CLIP_DEFAULT_PRECIS.into(),
            // Grey smoothing: subpixel colours would make no coverage.
            ANTIALIASED_QUALITY.into(),
            DEFAULT_PITCH.into(),
            face.as_ptr(),
        );
        let old = SelectObject(measure, font);
        let mut extent = SIZE::default();
        let measured = GetTextExtentPoint32W(measure, letters.as_ptr(), letters.len() as i32, &mut extent);
        SelectObject(measure, old);
        DeleteDC(measure);
        let mask = (measured != 0)
            .then(|| Surface::new(extent.cx.max(0) as u32, extent.cy.max(0) as u32))
            .flatten()
            .map(|mut surface| {
                let old = SelectObject(surface.dc, font);
                SetBkMode(surface.dc, TRANSPARENT as i32);
                SetTextColor(surface.dc, 0x00FF_FFFF);
                TextOutW(surface.dc, 0, 0, letters.as_ptr(), letters.len() as i32);
                GdiFlush();
                SelectObject(surface.dc, old);
                shrink(&mut surface)
            });
        DeleteObject(font);
        mask.unwrap_or(empty)
    }
}

/// The coverage of white text on black, averaged over squares of `OVERSAMPLE` pixels.
fn shrink(surface: &mut Surface) -> Mask {
    let (wide, tall) = (surface.width, surface.height);
    let (width, height) = (wide.div_ceil(OVERSAMPLE), tall.div_ceil(OVERSAMPLE));
    let pixels = surface.pixels();
    let mut coverage = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let mut sum = 0;
            for row in y * OVERSAMPLE..((y + 1) * OVERSAMPLE).min(tall) {
                for column in x * OVERSAMPLE..((x + 1) * OVERSAMPLE).min(wide) {
                    // Any channel of grey is the coverage.
                    sum += u32::from(pixels[(row * wide + column) as usize][1]);
                }
            }
            coverage.push((sum / (OVERSAMPLE * OVERSAMPLE)) as u8);
        }
    }
    Mask {
        width,
        height,
        coverage,
    }
}

thread_local! {
    /// Set by the window procedure when monitors or their scales changed.
    static DISPLAYS_CHANGED: Cell<bool> = const { Cell::new(false) };
    /// Labels already rendered: a ripple redraws the cursor many times over.
    static MASKS: RefCell<HashMap<(String, u32, bool), Mask>> = RefCell::default();
}

fn cached_text(label: &str, size: f32, semibold: bool) -> Mask {
    MASKS.with_borrow_mut(|masks| {
        if masks.len() >= KEPT_MASKS {
            masks.clear();
        }
        masks
            .entry((label.to_string(), size.to_bits(), semibold))
            .or_insert_with(|| text(label, size, semibold))
            .clone()
    })
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if matches!(message, WM_DISPLAYCHANGE | WM_DPICHANGED) {
        DISPLAYS_CHANGED.set(true);
        return 0;
    }
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        // SAFETY: hands the message on as it came.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// One window and the picture it shows.
struct Layer {
    hwnd: HWND,
    surface: Surface,
    at: Point,
}

impl Layer {
    fn new(bitmap: &Bitmap, at: Point, conceals: &AtomicBool) -> Option<Layer> {
        let class = wide(CLASS);
        // SAFETY: the class name outlives the calls; registering it again only fails.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(null());
            let registration = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            RegisterClassW(&registration);
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class.as_ptr(),
                null(),
                WS_POPUP,
                at.0,
                at.1,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        };
        if hwnd.is_null() {
            tracing::debug!("screen overlay: no window: {}", std::io::Error::last_os_error());
            return None;
        }
        // Before the window is first shown, so that no capture ever sees it. An older Windows
        // would show it black in them instead: there it is hidden while one is taken.
        // SAFETY: the window made above.
        if !conceals.load(Ordering::Relaxed)
            && unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } == 0
        {
            tracing::debug!(
                "screen overlay: not excluded from captures: {}",
                std::io::Error::last_os_error()
            );
            conceals.store(true, Ordering::Relaxed);
        }
        let Some(surface) = Surface::new(bitmap.width, bitmap.height) else {
            // SAFETY: as above.
            unsafe { DestroyWindow(hwnd) };
            return None;
        };
        let mut layer = Layer { hwnd, surface, at };
        layer.copy(bitmap);
        Some(layer)
    }

    fn copy(&mut self, bitmap: &Bitmap) {
        for (to, [r, g, b, a]) in self.surface.pixels().iter_mut().zip(&bitmap.pixels) {
            *to = [*b, *g, *r, *a];
        }
    }

    /// Puts another picture in the window; false when it cannot be made.
    fn redraw(&mut self, bitmap: &Bitmap) -> bool {
        if (bitmap.width, bitmap.height) != (self.surface.width, self.surface.height) {
            let Some(surface) = Surface::new(bitmap.width, bitmap.height) else {
                return false;
            };
            self.surface = surface;
        }
        self.copy(bitmap);
        true
    }

    fn present(&self, alpha: u8) {
        let at = POINT {
            x: self.at.0,
            y: self.at.1,
        };
        let size = SIZE {
            cx: self.surface.width as i32,
            cy: self.surface.height as i32,
        };
        let from = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: the window and the surface live as long as `self`, the structures as the call.
        let done = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &at,
                &size,
                self.surface.dc,
                &from,
                0,
                &blend,
                ULW_ALPHA,
            )
        };
        if done == 0 {
            tracing::debug!("screen overlay: not drawn: {}", std::io::Error::last_os_error());
        }
    }

    fn show(&self, shown: bool) {
        // SAFETY: the window of this layer; neither call activates it.
        unsafe {
            ShowWindow(self.hwnd, if shown { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }

    /// Above whatever else is topmost by now.
    fn raise(&self) {
        // SAFETY: as above.
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        // SAFETY: made by this thread, destroyed once.
        unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn add_monitor(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> i32 {
    // SAFETY: `list` is the vector `monitors` passes, alive during the enumeration.
    let list = unsafe { &mut *(list as *mut Vec<Screen>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut down) = (96, 96);
    // SAFETY: the monitor handle is the one being enumerated, the structure carries its size.
    let found = unsafe {
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut down);
        GetMonitorInfoW(monitor, &mut info) != 0
    };
    if found {
        let rect = info.rcMonitor;
        list.push(Screen {
            left: rect.left,
            top: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
            scale: dpi as f32 / 96.0,
        });
    }
    1
}

fn monitors() -> Vec<Screen> {
    let mut list: Vec<Screen> = Vec::new();
    // SAFETY: the callback only uses the vector during the call.
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(add_monitor),
            &mut list as *mut _ as LPARAM,
        );
    }
    list
}

/// The middle of the window in front.
fn front() -> Option<Point> {
    let mut rect = RECT::default();
    // SAFETY: a stale or missing window makes the call fail.
    let found = unsafe { GetWindowRect(GetForegroundWindow(), &mut rect) != 0 };
    found.then(|| ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2))
}

/// The windows of the overlay as they are.
#[derive(Default)]
struct Windows {
    monitors: Vec<Screen>,
    /// The monitor the frame is on, its glow strips and pill, and how opaque they were drawn.
    frame: Option<(Screen, Vec<Layer>, u8)>,
    /// The cursor, and what its picture was drawn from.
    cursor: Option<(Layer, (String, CursorState, u32), Point)>,
    /// How many captures want the windows off the screen right now.
    concealed: u32,
}

impl Windows {
    fn frame(screen: Screen, conceals: &AtomicBool) -> Vec<Layer> {
        let size = (screen.width.max(0) as u32, screen.height.max(0) as u32);
        let mut layers: Vec<Layer> = screen
            .strips(draw::glow_width(screen.scale))
            .into_iter()
            .filter_map(|part| {
                let at = (screen.left + part[0] as i32, screen.top + part[1] as i32);
                Layer::new(&draw::glow(size, part, screen.scale), at, conceals)
            })
            .collect();
        let pill = draw::pill(screen.scale, &cached_text);
        let at = screen.pill_at(pill.width, draw::pill_margin(screen.scale));
        layers.extend(Layer::new(&pill, at, conceals));
        layers
    }

    /// Follows a new request for the frame: the monitor may be another one.
    fn place(&mut self, at: Option<Point>, conceals: &AtomicBool) {
        self.monitors = monitors();
        let Some(screen) = at.or_else(front).and_then(|at| screen_of(&self.monitors, at)) else {
            return;
        };
        match &self.frame {
            // A frame some of whose windows could not be made is made again.
            Some((shown, layers, _)) if *shown == screen && layers.len() == FRAME_LAYERS => {
                layers.iter().for_each(Layer::raise);
            }
            _ => {
                let layers = Self::frame(screen, conceals);
                if self.concealed == 0 {
                    layers.iter().for_each(|layer| {
                        // Drawn once while still hidden, so it does not appear empty.
                        layer.present(0);
                        layer.show(true);
                    });
                }
                self.frame = Some((screen, layers, 0));
            }
        }
        // The cursor stays above the frame.
        if let Some((layer, ..)) = &self.cursor {
            layer.raise();
        }
    }

    fn update(&mut self, scene: &Scene, now: Instant, conceals: &AtomicBool) {
        let alpha = (scene.alpha(now) * 255.0).round() as u8;
        // A new scene may not want what the last one showed.
        if scene.frame.is_none() {
            self.frame = None;
        }
        if scene.cursor.is_none() {
            self.cursor = None;
        }
        // The strips are wide: they are sent again only when the fade moved, not while the
        // cursor does.
        if let Some((_, layers, drawn)) = &mut self.frame
            && *drawn != alpha
        {
            layers.iter().for_each(|layer| layer.present(alpha));
            *drawn = alpha;
        }
        let Some((at, name)) = &scene.cursor else {
            return;
        };
        if self.monitors.is_empty() {
            self.monitors = monitors();
        }
        let Some(screen) = screen_of(&self.monitors, *at) else {
            return;
        };
        let state = CursorState {
            ripple: scene.ripple(now),
            drag: scene.drag,
            keys: scene.keys(now).map(str::to_string),
            flip: screen.flip(*at),
        };
        let drawn = (name.clone(), state, screen.scale.to_bits());
        if self.cursor.as_ref().is_none_or(|(_, old, _)| *old != drawn) {
            let (bitmap, hotspot) = draw::cursor(&drawn.0, &drawn.1, screen.scale, &cached_text);
            match &mut self.cursor {
                Some((layer, old, spot)) => {
                    if layer.redraw(&bitmap) {
                        (*old, *spot) = (drawn, hotspot);
                    }
                }
                None => {
                    self.cursor = Layer::new(&bitmap, *at, conceals).map(|layer| {
                        layer.present(0);
                        layer.show(self.concealed == 0);
                        (layer, drawn, hotspot)
                    });
                }
            }
        }
        if let Some((layer, _, hotspot)) = &mut self.cursor {
            layer.at = (at.0 - hotspot.0, at.1 - hotspot.1);
            layer.present(alpha);
        }
    }

    fn conceal(&mut self, concealed: bool) {
        self.concealed = if concealed {
            self.concealed + 1
        } else {
            self.concealed.saturating_sub(1)
        };
        let concealed = self.concealed > 0;
        let frame = self.frame.iter().flat_map(|(_, layers, _)| layers);
        let cursor = self.cursor.iter().map(|(layer, ..)| layer);
        frame.chain(cursor).for_each(|layer| layer.show(!concealed));
        if concealed {
            // SAFETY: waits for the compositor to have taken the change.
            unsafe { DwmFlush() };
        }
    }
}

/// The overlay's thread: applies what arrives, draws, and sleeps until the next change.
fn serve(inbox: &mpsc::Receiver<Message>, wake: &Wake, conceals: &AtomicBool) {
    // Monitor places and sizes in real pixels, whatever the rest of the process declared.
    // SAFETY: changes only this thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut scene = Scene::default();
    let mut windows = Windows::default();
    loop {
        let mut place = None;
        loop {
            match inbox.try_recv() {
                Ok(Message::Cue(cue)) => {
                    if let Cue::Frame(at) = &cue {
                        place = Some(*at);
                    }
                    scene.apply(cue, Instant::now());
                }
                Ok(Message::Conceal(concealed, done)) => {
                    windows.conceal(concealed);
                    if let Some(done) = done {
                        let _ = done.send(());
                    }
                }
                Ok(Message::Quit) | Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if DISPLAYS_CHANGED.take() {
            place = place.or(scene.frame);
            windows.monitors.clear();
        }
        let now = Instant::now();
        scene.expire(now);
        if scene.gone(now) {
            windows = Windows {
                concealed: windows.concealed,
                ..Windows::default()
            };
        } else {
            if let Some(at) = place {
                windows.place(at, conceals);
            }
            windows.update(&scene, now, conceals);
        }
        let wait = scene
            .next_wake(now)
            .map_or(INFINITE, |wait| wait.as_millis().clamp(1, 1 << 30) as u32);
        // SAFETY: one live event handle; the message structure is filled before it is used.
        unsafe {
            let woken = MsgWaitForMultipleObjectsEx(1, &wake.0, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            if woken == WAIT_FAILED {
                // It would fail again at once: give up, which takes the windows down.
                tracing::debug!("screen overlay: {}", std::io::Error::last_os_error());
                return;
            }
            let mut message = MSG::default();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

#[cfg(test)]
mod tests;
