//! Both tests are ignored: one writes pictures to look at, one puts windows on the desktop.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use image::{Rgba, RgbaImage};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowDisplayAffinity, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsWindowVisible, WindowFromPoint,
};

use super::*;

/// The system pointer's shape, to see how the agent's arrow sits under it.
fn system_pointer(image: &mut RgbaImage, at: (i32, i32), scale: f32) {
    let shape = [
        "X",
        "XX",
        "X.X",
        "X..X",
        "X...X",
        "X....X",
        "X.....X",
        "X......X",
        "X.......X",
        "X........X",
        "X.....XXXXX",
        "X..X..X",
        "X.X X..X",
        "XX  X..X",
        "X    X..X",
        "     X..X",
        "      XX",
    ];
    let size = |v: usize| (v as f32 * scale) as i32;
    for y in 0..size(shape.len()) {
        for x in 0..size(11) {
            let cell = shape[(y as f32 / scale) as usize]
                .as_bytes()
                .get((x as f32 / scale) as usize);
            let color = match cell {
                Some(b'X') => Rgba([0, 0, 0, 255]),
                Some(b'.') => Rgba([255, 255, 255, 255]),
                _ => continue,
            };
            image.put_pixel((at.0 + x) as u32, (at.1 + y) as u32, color);
        }
    }
}

fn over(image: &mut RgbaImage, bitmap: &Bitmap, left: i32, top: i32) {
    for y in 0..bitmap.height {
        for x in 0..bitmap.width {
            let (px, py) = (left + x as i32, top + y as i32);
            if px < 0 || py < 0 || px >= image.width() as i32 || py >= image.height() as i32 {
                continue;
            }
            let [r, g, b, a] = bitmap.pixels[(y * bitmap.width + x) as usize];
            let under = image.get_pixel_mut(px as u32, py as u32);
            for (channel, value) in under.0.iter_mut().zip([r, g, b]) {
                *channel = (u32::from(value) + u32::from(*channel) * u32::from(255 - a) / 255).min(255) as u8;
            }
        }
    }
}

/// A desktop-like background: a window with a title bar and lines of "text".
fn background(width: u32, height: u32, dark: bool, scale: f32) -> RgbaImage {
    let shade = |v: u8| Rgba([v, v, v.saturating_add(3), 255]);
    let (base, panel, ink) = if dark {
        (shade(24), shade(36), shade(92))
    } else {
        (shade(246), shade(255), shade(178))
    };
    let s = |v: f32| (v * scale) as u32;
    RgbaImage::from_fn(width, height, |x, y| {
        let inside = x > s(70.0) && x < width - s(70.0) && y > s(80.0) && y < height - s(50.0);
        if !inside {
            return base;
        }
        let line = (y - s(80.0)) % s(22.0);
        let row = (y - s(80.0)) / s(22.0);
        let end = s(110.0) + (row * 137) % (width - s(240.0));
        if line > s(8.0) && line < s(15.0) && x > s(90.0) && x < end && (x / s(34.0) + row) % 5 != 0 {
            ink
        } else {
            panel
        }
    })
}

/// One monitor with the frame and three cursors in their states.
fn scene(dark: bool, scale: f32) -> RgbaImage {
    let s = |v: f32| (v * scale) as i32;
    let (width, height) = (s(860.0) as u32, s(440.0) as u32);
    let mut image = background(width, height, dark, scale);
    let monitor = Screen {
        left: 0,
        top: 0,
        width: width as i32,
        height: height as i32,
        scale,
    };
    for part in monitor.strips(draw::glow_width(scale)) {
        over(
            &mut image,
            &draw::glow((width, height), part, scale),
            part[0] as i32,
            part[1] as i32,
        );
    }
    let pill = draw::pill(scale, &text);
    let at = monitor.pill_at(pill.width, draw::pill_margin(scale));
    over(&mut image, &pill, at.0, at.1);

    let states = [
        ((150.0, 130.0), "azazel", CursorState::default()),
        (
            (430.0, 130.0),
            "azazel",
            CursorState {
                ripple: Some(0.35),
                ..CursorState::default()
            },
        ),
        (
            (690.0, 130.0),
            "coder-2",
            CursorState {
                drag: true,
                ..CursorState::default()
            },
        ),
        (
            (150.0, 260.0),
            "azazel",
            CursorState {
                keys: Some("typing…".to_string()),
                ..CursorState::default()
            },
        ),
        (
            (430.0, 260.0),
            "azazel",
            CursorState {
                keys: Some("Control+Shift+S".to_string()),
                ..CursorState::default()
            },
        ),
        (
            (800.0, 385.0),
            "playtester-1",
            CursorState {
                flip: (true, true),
                ..CursorState::default()
            },
        ),
    ];
    for (index, ((x, y), name, state)) in states.into_iter().enumerate() {
        let tip = (s(x), s(y));
        let (bitmap, spot) = draw::cursor(name, &state, scale, &text);
        over(&mut image, &bitmap, tip.0 - spot.0, tip.1 - spot.1);
        // The real pointer is drawn by Windows above every window.
        if index % 2 == 0 {
            system_pointer(&mut image, tip, scale);
        }
    }
    image
}

#[test]
#[ignore = "writes the overlay's pictures to tmp/overlay/ for a person to look at"]
fn preview_the_overlay() {
    // SAFETY: changes only this thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/overlay");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, dark) in [("light", false), ("dark", true)] {
        for (percent, scale) in [(100, 1.0), (150, 1.5)] {
            let path = dir.join(format!("{name}-{percent}.png"));
            scene(dark, scale).save(&path).unwrap();
        }
    }
}

unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> i32 {
    let mut class = [0u16; 64];
    let mut pid = 0;
    // SAFETY: the window is being enumerated; `list` is the vector `ours` passes.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        if pid == GetCurrentProcessId() && String::from_utf16_lossy(&class[..len]) == CLASS {
            (*(list as *mut Vec<HWND>)).push(hwnd);
        }
    }
    1
}

fn ours() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    // SAFETY: the callback only uses the vector during the call.
    unsafe { EnumWindows(Some(collect), &mut list as *mut _ as LPARAM) };
    list
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < Duration::from_millis(1500), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Shows the real windows for about a second. No input is sent and nothing is captured.
#[test]
#[ignore = "puts the overlay on the real desktop"]
fn the_real_windows_stay_out_of_the_way() {
    // SAFETY: changes only this thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let screen = monitors()
        .into_iter()
        .find(|m| (m.left, m.top) == (0, 0))
        .unwrap();
    let middle = (screen.width / 2, screen.height / 2);
    // SAFETY: a plain query.
    let front_before = unsafe { GetForegroundWindow() };

    let overlay = WindowsOverlay::default();
    let begun = Instant::now();
    overlay.cue(Cue::Frame(Some(middle)));
    overlay.cue(Cue::Cursor {
        at: middle,
        name: "azazel".to_string(),
    });
    // Four strips, the pill and the cursor.
    wait_for("six visible windows", || {
        // SAFETY: a plain query of a handle just enumerated.
        ours()
            .iter()
            .filter(|&&w| unsafe { IsWindowVisible(w) } != 0)
            .count()
            == 6
    });
    std::thread::sleep(Duration::from_millis(300));

    let windows = ours();
    for &window in &windows {
        let mut affinity = 0;
        // SAFETY: plain queries of a live window.
        let (style, read) = unsafe {
            (
                GetWindowLongPtrW(window, GWL_EXSTYLE) as u32,
                GetWindowDisplayAffinity(window, &mut affinity),
            )
        };
        let wanted = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        assert_eq!(style & wanted, wanted, "extended style {style:#x}");
        assert!(
            read != 0 && affinity == WDA_EXCLUDEFROMCAPTURE,
            "affinity {affinity:#x}"
        );

        let mut rect = RECT::default();
        // SAFETY: as above.
        unsafe { GetWindowRect(window, &mut rect) };
        let centre = POINT {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        // Points on the pill, the strips and the arrow belong to whatever is underneath.
        for point in [
            centre,
            POINT {
                x: middle.0 + 4,
                y: middle.1 + 12,
            },
        ] {
            // SAFETY: plain query.
            let under = unsafe { WindowFromPoint(point) };
            assert!(!windows.contains(&under), "an overlay window takes the point");
        }
    }
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    assert!(!windows.contains(&front), "the overlay took the focus");
    assert_eq!(front, front_before, "the foreground window changed");
    // Listing windows does not capture anything.
    let listed: Vec<u32> = xcap::Window::all()
        .unwrap()
        .iter()
        .filter_map(|w| w.id().ok())
        .collect();
    assert!(windows.iter().all(|&w| !listed.contains(&(w as usize as u32))));
    assert!(
        overlay.conceal().is_none(),
        "this Windows excludes the windows from captures"
    );

    overlay.cue(Cue::Hide);
    wait_for("no windows after hiding", || ours().is_empty());

    // Dropping the overlay with windows up takes them along.
    overlay.cue(Cue::Frame(Some(middle)));
    wait_for("windows again", || !ours().is_empty());
    drop(overlay);
    assert!(ours().is_empty());
    eprintln!("the windows were up for under {:?}", begun.elapsed());
}
