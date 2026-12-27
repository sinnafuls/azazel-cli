//! The readings that go through Cua Driver: `elements`, and `capture` and `zoom` of a window when
//! the driver is installed. They wait on it, so they run here and not with the quick actions.

use super::cua::{Failure, Fetch, WindowRead, WindowState};
use super::elements::Mark;
use super::overlay::Boxed;
use super::*;
use azazel_core::Ui;
use azazel_core::config::PermissionMode;
use azazel_core::permissions::PermissionState;

/// How a call is carried out.
#[derive(Debug, PartialEq)]
pub(super) enum Route {
    Background,
    /// The ordinary way, with what to tell the model about why.
    Real(Option<String>),
}

/// The window a selector names, as it is now.
pub(super) struct Found {
    pub(super) id: u64,
    pub(super) pid: u32,
    pub(super) title: String,
    pub(super) at: Placement,
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// The longest `query` of `elements`.
const MAX_QUERY: usize = 200;

/// Why a reading, or the download before one, did not happen. Nothing was to be done, so nothing
/// may have been.
pub(super) fn said(failure: Failure) -> String {
    match failure {
        Failure::Stopped => "cancelled".to_string(),
        Failure::Lost => "the connection to Cua Driver ended".to_string(),
        other => elements::visible(&other.to_string()).chars().take(700).collect(),
    }
}

/// A picture as the model gets it, and the part of the screen it covers.
struct Shown {
    bytes: Vec<u8>,
    size: (u32, u32),
    covers: Placement,
    /// Marks that were given no box because there were too many.
    left_out: usize,
}

/// More boxes than this and the picture under them is lost.
const MAX_BOXES: usize = 80;

/// The boxes of `marks` in a picture of `size` that shows `covers`, and how many marks that
/// are in the picture have none. The largest are left out first.
fn boxes(mut marks: Vec<Mark>, covers: Placement, size: (u32, u32)) -> (Vec<Boxed>, usize) {
    let mapping = Mapping {
        origin: covers.origin,
        extent: covers.extent,
        shown: size,
    };
    marks.sort_by_key(|mark| mark.frame.map_or(0, |f| u64::from(f.2) * u64::from(f.3)));
    // The part of a side that is in the picture, as screen units.
    let along = |start: i32, length: u32, origin: i32, extent: u32| {
        let low = i64::from(start).max(i64::from(origin));
        let high = (i64::from(start) + i64::from(length)).min(i64::from(origin) + i64::from(extent));
        (high > low).then_some((low as i32, (high - 1) as i32))
    };
    let mut placed = marks.into_iter().filter_map(|mark| {
        let (x, y, width, height) = mark.frame?;
        let (left, right) = along(x, width, covers.origin.0, covers.extent.0)?;
        let (top, bottom) = along(y, height, covers.origin.1, covers.extent.1)?;
        let (from, to) = (mapping.to_pixels(left, top)?, mapping.to_pixels(right, bottom)?);
        Some(Boxed {
            rect: [from.0, from.1, to.0 + 1, to.1 + 1],
            label: mark.number.map(|n| format!("e{n}")),
        })
    });
    let kept: Vec<Boxed> = placed.by_ref().take(MAX_BOXES).collect();
    (kept, placed.count())
}

/// What of a picture is wanted.
#[derive(Clone, Copy)]
enum Cut {
    Whole,
    /// A region of the window, in its own pixels.
    Region([u32; 4]),
    /// A region of the capture with this mapping, as it lies in the window now.
    Zoom(Mapping, [u32; 4]),
}

/// The picture of a reading, cut and encoded off the async threads.
async fn shown(state: &mut WindowState, found: &Found, cut: Cut, marks: Vec<Mark>) -> Result<Shown, String> {
    let bytes = state.picture.take().ok_or_else(|| {
        let why = state.no_picture.as_deref().unwrap_or("it gave none");
        format!("no picture of window \"{}\": {why}", found.title)
    })?;
    let at = found.at;
    let covers = state.bounds.map_or(at, |(x, y, width, height)| Placement {
        origin: (x, y),
        extent: (width, height),
    });
    blocking(move || {
        let mut image = image::load_from_memory(&bytes)
            .map_err(|e| format!("Cua Driver sent a broken picture: {e}"))?
            .into_rgba8();
        let mut covers = covers;
        let part = match cut {
            Cut::Whole => None,
            Cut::Region(region) => Some(in_picture(region, at, covers)?),
            Cut::Zoom(mapping, region) => Some(mapping.region_in_target(region, covers.origin)?),
        };
        if let Some(part) = part {
            image = crop(&image, covers.extent, part)?;
            covers = Placement {
                origin: (covers.origin.0 + part[0] as i32, covers.origin.1 + part[1] as i32),
                extent: (part[2], part[3]),
            };
        }
        // Drawn at the size the model sees, so that the numbers stay readable.
        let size = fit(image.width(), image.height(), MAX_IMAGE_SIDE);
        let (boxes, left_out) = boxes(marks, covers, size);
        if !boxes.is_empty() {
            if size != image.dimensions() {
                image = image::imageops::resize(&image, size.0, size.1, FilterType::Triangle);
            }
            overlay::draw_boxes(&mut image, &boxes);
        }
        let (bytes, size) = shown_jpeg(&image)?;
        Ok(Shown {
            bytes,
            size,
            covers,
            left_out,
        })
    })
    .await
}

/// `region` of the window at `window`, as a region of the picture that covers `covers`: the two
/// rectangles differ by the window's invisible border.
fn in_picture(region: [u32; 4], window: Placement, covers: Placement) -> Result<[u32; 4], String> {
    let [x, y, width, height] = region;
    let outside = || {
        format!(
            "region {x},{y} {width}×{height} does not lie within the target, which is {}×{}",
            window.extent.0, window.extent.1
        )
    };
    let inside = width > 0
        && height > 0
        && x.checked_add(width).is_some_and(|right| right <= window.extent.0)
        && y.checked_add(height)
            .is_some_and(|bottom| bottom <= window.extent.1);
    if !inside {
        return Err(outside());
    }
    // Along one side: where it starts in the picture and how much of it the picture has.
    let along = |start: u32, length: u32, window: i32, covers: i32, extent: u32| {
        let from = i64::from(window) + i64::from(start) - i64::from(covers);
        let to = (from + i64::from(length)).min(i64::from(extent));
        let from = from.max(0);
        (to > from).then(|| (from as u32, (to - from) as u32))
    };
    let (left, width) =
        along(x, width, window.origin.0, covers.origin.0, covers.extent.0).ok_or_else(outside)?;
    let (top, height) =
        along(y, height, window.origin.1, covers.origin.1, covers.extent.1).ok_or_else(outside)?;
    Ok([left, top, width, height])
}

impl ScreenTool {
    async fn look_up(&self, selector: Value) -> Result<Found, String> {
        let safety = self.safety.clone();
        blocking(move || {
            let window = safety.apps.find(&selector)?;
            Ok(Found {
                id: u64::from(window.id),
                pid: window.pid,
                title: elements::clean(&window.title),
                at: safety.apps.place(window.id)?,
            })
        })
        .await
    }

    /// The result of an action that goes through the driver. `Err` for one that goes the
    /// ordinary way, with what to tell the model about why.
    pub(super) async fn driven(
        &self,
        input: &Input,
        run: &Run,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Result<Done, Option<String>> {
        match input.action.as_str() {
            "elements" => Ok(self.elements(input, run, ctx, store).await),
            // Never fetched for a picture: without the driver it is taken as ever, and so it is
            // with one that cannot be started. A picture sends nothing.
            "capture" if self.driver && input.window.is_some() => {
                let captured = match self.cua.installed().await {
                    Ok(true) => self.driven_capture(input, ctx, store).await,
                    Ok(false) => return Err(None),
                    Err(why) => Err(why),
                };
                match captured {
                    Ok(content) => Ok(Ok(content)),
                    Err(Failure::NoDriver(why)) => Err(Some(format!(
                        "captured without Cua Driver: {}",
                        elements::visible(&why)
                    ))),
                    Err(why) => Ok(Err(said(why))),
                }
            }
            "zoom" if input.region.is_some() => {
                let state = self.state.clone();
                let (id, window, display) = (input.capture_id, input.window.clone(), input.display);
                // A capture that cannot be used is reported by the ordinary way.
                let capture = blocking(move || {
                    let pick = Pick::of(&Input {
                        capture_id: id,
                        window,
                        display,
                        ..Input::default()
                    })?;
                    state.current(pick, placement)
                })
                .await
                .ok()
                .filter(|capture| capture.driver);
                match capture {
                    Some(capture) => Ok(self.driven_zoom(input, capture, ctx, store).await),
                    None => Err(None),
                }
            }
            _ => Err(None),
        }
    }

    pub(super) async fn read(
        &self,
        found: &Found,
        elements: bool,
        side: Option<u32>,
        ctx: &ToolCtx,
    ) -> Result<WindowState, Failure> {
        let read = WindowRead {
            pid: found.pid,
            window: found.id,
            elements,
            picture: side,
        };
        // The overlay stays out of the picture.
        let _hidden = side.and_then(|_| self.safety.conceal());
        self.cua.window_state(&read, &ctx.cancel).await
    }

    /// Asks UI Automation what the driver does not say: which fields are password fields.
    pub(super) async fn ask_about_passwords(
        &self,
        window: u64,
        state: &mut WindowState,
    ) -> Result<(), String> {
        let unknown: Vec<usize> = (0..state.elements.len())
            .filter(|&at| {
                let element = &state.elements[at];
                element.password.is_none() && elements::may_hold(element)
            })
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let wanted: Vec<scope::Wanted> = unknown
            .iter()
            .map(|&at| {
                let element = &state.elements[at];
                scope::Wanted {
                    control: element.role.clone(),
                    frame: element.frame,
                    automation_id: element.automation_id.clone(),
                }
            })
            .collect();
        let safety = self.safety.clone();
        let window = u32::try_from(window).map_err(|e| e.to_string())?;
        let answers = blocking(move || Ok(safety.apps.fields(window, &wanted))).await?;
        for (at, answer) in unknown.into_iter().zip(answers) {
            state.elements[at].asked = answer.ok().map(|field| field.password);
        }
        Ok(())
    }

    /// How `input` is sent: through the driver in the background, or with the real mouse and
    /// keyboard after `[screen] foreground` let it. An error stops the call, which includes a
    /// cancelled download.
    pub(super) async fn route(&self, input: &Input, run: &Run, ctx: &ToolCtx) -> Result<Route, String> {
        let action = input.action.as_str();
        if !(safety::is_input(action) || action == "focus") {
            return Ok(Route::Real(None));
        }
        if let Some(capture) = self.pixel_capture(input) {
            self.same_owner(&capture)?;
        }
        if run.stopped() {
            return Err(run.why_stopped());
        }
        let what = format!("`{action}`");
        let needs_driver = input.reference.is_some() || action == "set";
        if needs_driver && input.foreground {
            return Err("`ref` and `set` work in the background only; leave `foreground` out".to_string());
        }
        if !self.driver {
            if needs_driver {
                return Err("`ref` and `set` need Cua Driver, and `[screen] driver` is \"off\"".to_string());
            }
            self.foreground.forbid(&what)?;
            return Ok(Route::Real(None));
        }
        let (there, why) = match action {
            // Neither is a reason to download it.
            "move" | "focus" => (self.cua.installed().await.map_err(said)?, None),
            _ => match self.fetch(run, ctx, true).await? {
                Fetch::Ready => (true, None),
                Fetch::NoPlatform => (false, None),
                Fetch::Failed(why) => (false, Some(why)),
            },
        };
        if !there {
            if needs_driver {
                return Err(why.unwrap_or_else(|| {
                    match self.cua.supported() {
                        true => "`ref` and `set` need Cua Driver; `azazel screen install` installs it",
                        false => "`ref` and `set` need Cua Driver, which is for Windows only",
                    }
                    .to_string()
                }));
            }
            self.foreground.forbid(&what)?;
            let note = why.map(|why| format!("used the real mouse and keyboard: {why}"));
            return Ok(Route::Real(note));
        }
        if !input.foreground {
            return Ok(Route::Background);
        }
        let front = self.safety.apps.front();
        let ui = ctx.services.get::<Ui>();
        let bypass = ctx
            .services
            .get::<PermissionState>()
            .is_some_and(|p| p.mode_for(&ctx.agent) == PermissionMode::Bypass);
        let question = format!("{what} {}", self.where_to(input, front).await);
        let asked = self
            .foreground
            .permit(
                ui.as_ref().map(|ui| &*ui.0),
                bypass,
                &ctx.session_id,
                &question,
                &ctx.cancel,
            )
            .await?;
        // `focus` brings its own window; the others must get back the one the question left.
        if asked && action != "focus" {
            self.restore(input, front, run).await?;
        }
        Ok(Route::Real(None))
    }

    /// The window the call is meant for, as the question to the user names it. Never what is to
    /// be typed.
    async fn where_to(&self, input: &Input, front: Option<(u32, u32)>) -> String {
        let meant = input
            .window
            .clone()
            .or_else(|| match self.captured_window(input) {
                Some(id) => Some(json!(id)),
                None => front.map(|(id, _)| json!(id)),
            });
        let safety = self.safety.clone();
        let found = match meant {
            Some(selector) => blocking(move || safety.apps.find(&selector)).await.ok(),
            None => None,
        };
        match found {
            Some(window) => format!("in the window \"{}\"", elements::clean(&window.title)),
            None => "in whatever window is in front".to_string(),
        }
    }

    /// The capture the pixels of the call are of: the one named, else the latest.
    fn pixel_capture(&self, input: &Input) -> Option<Capture> {
        let pixels = input.x.is_some() || input.from.is_some() || input.to.is_some();
        if !(pixels || input.capture_id.is_some()) {
            return None;
        }
        let target = input.window.as_ref().filter(|_| input.capture_id.is_none());
        let target = match target {
            Some(selector) => Some(Target::Window(u64::from(
                self.safety.apps.find(selector).ok()?.id,
            ))),
            None => None,
        };
        self.state.captures().find(input.capture_id, target).ok()
    }

    /// Refuses the pixels of a window whose id another process has now.
    pub(super) fn same_owner(&self, capture: &Capture) -> Result<(), String> {
        let (Target::Window(id), Some(pid)) = (capture.target, capture.pid) else {
            return Ok(());
        };
        let owner = u32::try_from(id).ok().and_then(|id| self.safety.apps.owner(id));
        if owner == Some(pid) {
            return Ok(());
        }
        Err(
            "nothing was sent: the window of that capture is gone, and its id may be another \
             program's now; capture again"
                .to_string(),
        )
    }

    fn captured_window(&self, input: &Input) -> Option<u64> {
        match self.pixel_capture(input)?.target {
            Target::Window(id) => Some(id),
            Target::Display(_) => None,
        }
    }

    /// Answering a question takes the keyboard to wherever it was answered. Brings back the window
    /// the call names, else the one that was in front before the question, and requires it to be
    /// there when the input is sent.
    async fn restore(&self, input: &Input, front: Option<(u32, u32)>, run: &Run) -> Result<(), String> {
        const UNSENT: &str = "nothing was sent: the question took the keyboard, and";
        let apps = &self.safety.apps;
        let (window, pid) = if let Some(selector) = &input.window {
            let found = apps.find(selector)?;
            (found.id, found.pid)
        } else if let Some(id) = self.captured_window(input) {
            if let Some(capture) = self.pixel_capture(input) {
                self.same_owner(&capture)?;
            }
            let id = u32::try_from(id).map_err(|e| e.to_string())?;
            let pid = apps.owner(id).ok_or(format!("{UNSENT} window {id} is gone"))?;
            (id, pid)
        } else {
            front.ok_or(format!("{UNSENT} which window had it before is not known"))?
        };
        if apps.owner(window) != Some(pid) {
            return Err(format!("{UNSENT} window {window} is gone"));
        }
        run.allow_input(Some(window), || apps.bring(window, &mut || run.may_deliver(&[])))?;
        if apps.front() != Some((window, pid)) {
            run.give_back();
            return Err(format!(
                "{UNSENT} window {window} could not be brought back to the front"
            ));
        }
        run.require_front(window, pid);
        Ok(())
    }

    /// Downloads the driver if it is missing, watching for Esc meanwhile. `input`: the call sends
    /// input, and may not go on unwatched.
    pub(super) async fn fetch(&self, run: &Run, ctx: &ToolCtx, input: bool) -> Result<Fetch, String> {
        if self.cua.installed().await.map_err(said)? {
            return Ok(Fetch::Ready);
        }
        // Nothing to wait for, and so nothing to take the desktop for.
        if !self.cua.supported() {
            return Ok(Fetch::NoPlatform);
        }
        // Another session with the desktop does not keep a reading from being made.
        if let Err(why) = run.watch_ahead()
            && (input || run.stopped())
        {
            return Err(why);
        }
        let update = ctx.update.clone();
        let fetched = self
            .cua
            .ensure(&ctx.session_id, |line| update.send(line), &ctx.cancel)
            .await;
        if run.stopped() {
            return Err(run.why_stopped());
        }
        fetched.map_err(said)
    }

    pub(super) async fn elements(
        &self,
        input: &Input,
        run: &Run,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Done {
        let selector = input
            .window
            .clone()
            .ok_or("`elements` needs `window`, an id or part of a title")?;
        if input
            .query
            .as_ref()
            .is_some_and(|q| q.chars().count() > MAX_QUERY)
        {
            return Err(format!("`query` is at most {MAX_QUERY} characters"));
        }
        if !self.driver {
            return Err("`elements` needs Cua Driver, and `[screen] driver` is \"off\"".to_string());
        }
        let fetched = self.fetch(run, ctx, false).await;
        run.give_back();
        match fetched? {
            Fetch::Ready => {}
            Fetch::NoPlatform => {
                return Err("Cua Driver is not available on this platform yet".to_string());
            }
            Fetch::Failed(why) => return Err(why),
        }
        let found = self.look_up(selector).await?;
        let side = input.image.then_some(MAX_IMAGE_SIDE);
        let mut state = self.read(&found, true, side, ctx).await.map_err(said)?;
        self.ask_about_passwords(found.id, &mut state).await?;
        let (mut text, mut marks) = locked(&self.state.refs).list_marked(
            found.id,
            found.pid,
            &found.title,
            state.epoch,
            &state,
            input.query.as_deref(),
        );
        if !input.image {
            return Ok(vec![Block::text(text)]);
        }
        // Boxes drawn where the controls were are wrong in a picture of a window that moved.
        let safety = self.safety.clone();
        let window = u32::try_from(found.id).ok();
        let now = blocking(move || safety.apps.place(window.ok_or("no such window")?)).await;
        if !now.is_ok_and(|now| now == found.at) {
            marks.clear();
            text.push_str("no boxes in the picture: the window moved or changed size while it was read\n");
        }
        let picture = shown(&mut state, &found, Cut::Whole, marks).await?;
        if picture.left_out > 0 {
            text.push_str(&format!(
                "{} controls have no box in the picture, to keep it readable; narrow with `query`\n",
                picture.left_out
            ));
        }
        let mut content = vec![Block::text(text)];
        content.extend(self.keep(&found, picture, store)?);
        Ok(content)
    }

    async fn driven_capture(
        &self,
        input: &Input,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Result<Vec<Block>, Failure> {
        let selector = input.window.clone().ok_or("`capture` needs `window`");
        let selector = selector.map_err(|e| Failure::Other(e.to_string()))?;
        let found = self.look_up(selector).await.map_err(Failure::Other)?;
        let mut state = self.read(&found, false, Some(MAX_IMAGE_SIDE), ctx).await?;
        let cut = input.region.map_or(Cut::Whole, Cut::Region);
        let picture = shown(&mut state, &found, cut, Vec::new())
            .await
            .map_err(Failure::Other)?;
        locked(&self.state.refs).retire(found.id);
        self.keep(&found, picture, store).map_err(Failure::Other)
    }

    /// Saves a picture as a capture that `x` and `y` can be pixels of.
    fn keep(&self, found: &Found, picture: Shown, store: Option<&ArtifactStore>) -> Done {
        let store = store.ok_or("there is nowhere to save the capture")?;
        let Shown {
            bytes,
            size: shown,
            covers,
            ..
        } = picture;
        let mapping = Mapping {
            origin: covers.origin,
            extent: covers.extent,
            shown,
        };
        let id = self
            .state
            .captures()
            .add_driven(Target::Window(found.id), found.at, mapping);
        self.state.captures().owned_by(id, Some(found.pid));
        let name = format!("screen-{id}.jpg");
        let path = store
            .save(&name, &bytes)
            .map_err(|e| format!("could not save {name}: {e}"))?;
        Ok(vec![
            Block::text(format!(
                "capture {id} of window \"{}\": {}×{}, saved {}. `x` and `y` are pixels of this image.",
                found.title,
                shown.0,
                shown.1,
                path.display()
            )),
            image_block(&bytes),
        ])
    }

    /// A region of a driver capture's window as it is now, at the window's own resolution.
    async fn driven_zoom(
        &self,
        input: &Input,
        capture: Capture,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Done {
        let store = store.ok_or("there is nowhere to save the zoom")?;
        let region = input.region.ok_or("`zoom` needs `region`")?;
        let Target::Window(id) = capture.target else {
            return Err("that capture is not of a window".to_string());
        };
        let found = self.look_up(json!(id)).await?;
        let mut state = self.read(&found, false, Some(0), ctx).await.map_err(said)?;
        let cut = Cut::Zoom(capture.mapping, region);
        let Shown {
            bytes, size: shown, ..
        } = shown(&mut state, &found, cut, Vec::new()).await?;
        let number = self.state.zooms.fetch_add(1, Ordering::Relaxed) + 1;
        let name = format!("zoom-{number}.jpg");
        let path = store
            .save(&name, &bytes)
            .map_err(|e| format!("could not save {name}: {e}"))?;
        Ok(vec![
            Block::text(format!(
                "zoom into capture {}: {}×{} pixels, saved {}. For reading only: `x` and `y` are still pixels of capture {}.",
                capture.id,
                shown.0,
                shown.1,
                path.display(),
                capture.id
            )),
            image_block(&bytes),
        ])
    }
}

/// Whether the call would write into what it names: text, or a key that types or pastes.
pub(super) fn writes(input: &Input) -> Result<bool, String> {
    Ok(match input.action.as_str() {
        "type" | "set" => true,
        "key" => {
            let keys = input.keys.as_deref().ok_or("`key` needs `keys`")?;
            let key = page::parse_keys(keys)?.key;
            key.chars().count() == 1 || key == "Insert"
        }
        _ => false,
    })
}

pub(super) fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: i32, y: i32, width: u32, height: u32) -> Placement {
        Placement {
            origin: (x, y),
            extent: (width, height),
        }
    }

    use azazel_agent::{AgentInfo, Services, UpdateSink};
    use azazel_core::config::ScreenForeground;

    use super::super::cua::Cua;

    /// Nothing here can send input: a unit test has no hands, and no keyboard hook.
    fn tool(home: &std::path::Path, cua: Cua, allow: &[&str]) -> ScreenTool {
        let allow = allow.iter().map(|a| a.to_string()).collect();
        let mut safety = Safety::new(home, allow);
        safety.apps = Box::new(Desk);
        ScreenTool {
            state: Arc::default(),
            safety: Arc::new(safety),
            cua: Arc::new(cua),
            driver: true,
            foreground: foreground::Gate::new(ScreenForeground::Ask),
        }
    }

    /// Window 1 is of the game, process 10; window 2 of the mail, process 20; there is no other.
    struct Desk;

    impl scope::Apps for Desk {
        fn foreground(&self) -> Result<scope::Names, String> {
            Ok(vec!["editor.exe".to_string()])
        }
        fn window(&self, id: u32) -> Result<scope::Names, String> {
            Ok(vec![if id == 1 { "game.exe" } else { "mail.exe" }.to_string()])
        }
        fn owner(&self, id: u32) -> Option<u32> {
            [(1, 10), (2, 20)].iter().find(|w| w.0 == id).map(|w| w.1)
        }
        fn at(&self, _: Option<(i32, i32)>) -> Option<Result<[scope::Names; 2], String>> {
            None
        }
    }

    fn ctx() -> ToolCtx {
        let agent = AgentInfo {
            id: "lead".into(),
            def: "lead".into(),
            parent: None,
            depth: 0,
            session_id: "s".into(),
        };
        ToolCtx {
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
            agent,
            call_id: "c1".into(),
            cwd: std::path::PathBuf::new(),
            cancel: tokio_util::sync::CancellationToken::new(),
            update: UpdateSink::default(),
            services: Arc::new(Services::default()),
        }
    }

    async fn refused(tool: &ScreenTool, ctx: &ToolCtx, input: Value) -> String {
        let output = tool.call(input, ctx).await;
        assert!(output.is_error, "{:?}", output.content);
        format!("{:?}", output.content)
    }

    /// Only calls that are refused before any input could be sent.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_changed_or_cancelled_driver_stops_input_instead_of_using_the_real_pointer() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("cua-driver");
        let version = root.join(super::super::cua::pin::VERSION);
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(version.join("cua-driver.exe"), b"not the driver").unwrap();
        let mut tool = tool(home.path(), Cua::new(root, false), &[]);
        let ctx = ctx();

        let click = json!({ "action": "click", "x": 1, "y": 1 });
        let moved = json!({ "action": "move", "x": 1, "y": 1 });
        let by_ref = json!({ "action": "click", "ref": "e1" });
        for input in [click.clone(), moved, by_ref] {
            let why = refused(&tool, &ctx, input).await;
            assert!(why.contains("is not the file azazel installed"), "{why}");
        }
        // Switched off, the driver is not looked at.
        tool.driver = false;
        let input: Input = serde_json::from_value(click.clone()).unwrap();
        let run = Run::new(&tool.safety, &ctx);
        assert_eq!(tool.route(&input, &run, &ctx).await, Ok(Route::Real(None)));
        let off = refused(&tool, &ctx, json!({ "action": "elements", "window": "x" })).await;
        assert!(off.contains("`[screen] driver` is"), "{off}");
        tool.driver = true;

        ctx.cancel.cancel();
        let stopped = refused(&tool, &ctx, click).await;
        assert!(stopped.contains(ABORTED_TEXT), "{stopped}");
    }

    #[tokio::test]
    async fn a_refusal_without_a_driver_keeps_neither_the_lock_nor_the_watch() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("cua-driver");
        let failing = Cua::missing_for_test(&root, "http://127.0.0.1:0");
        // Whether the desktop is taken before the refusal: only where there is a download to
        // wait for.
        for (cua, watched) in [(failing, true), (Cua::unsupported_for_test(&root), false)] {
            let mut tool = tool(home.path(), cua, &["game"]);
            let armed: Arc<Mutex<u32>> = Arc::default();
            let seen = armed.clone();
            Arc::get_mut(&mut tool.safety).unwrap().watch = Box::new(move |_| {
                *locked(&seen) += 1;
                Ok(Box::new(()))
            });
            let ctx = ctx();
            // Within a run a hold outlives its call.
            tool.safety.run_started(&ctx.agent_id);
            let why = refused(&tool, &ctx, json!({ "action": "click", "x": 1, "y": 1 })).await;
            assert!(why.contains("allow_apps"), "{why}");
            assert_eq!(*locked(&armed) > 0, watched);
            assert!(!home.path().join("screen.lock").exists());
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_window_capture_goes_the_ordinary_way_when_the_driver_cannot_start() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("cua-driver");
        let version = root.join(super::super::cua::pin::VERSION);
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(version.join("cua-driver.exe"), b"not the driver").unwrap();
        let tool = tool(home.path(), Cua::new(root, false), &[]);
        let ctx = ctx();
        let input: Input = serde_json::from_value(json!({ "action": "capture", "window": 1 })).unwrap();
        let run = Run::new(&tool.safety, &ctx);
        // Only the routing: the ordinary way would take a picture of the real desktop.
        let note = tool.driven(&input, &run, &ctx, None).await.unwrap_err();
        let note = note.unwrap();
        assert!(note.starts_with("captured without Cua Driver"), "{note}");
    }

    #[test]
    fn a_reading_that_was_cancelled_does_not_say_something_may_have_happened() {
        assert_eq!(said(Failure::Stopped), "cancelled");
    }

    #[tokio::test]
    async fn an_escape_during_the_download_stops_the_input_that_asked_for_it() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(wiremock::ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
            .mount(&server)
            .await;
        let home = tempfile::tempdir().unwrap();
        let cua = Cua::missing_for_test(&home.path().join("cua-driver"), &server.uri());
        let mut tool = tool(home.path(), cua, &[]);
        let escape: Arc<Mutex<Option<super::super::hook::OnEscape>>> = Arc::default();
        let armed = escape.clone();
        Arc::get_mut(&mut tool.safety).unwrap().watch = Box::new(move |on_escape| {
            *locked(&armed) = Some(on_escape);
            Ok(Box::new(()))
        });
        let ctx = ctx();
        let pressed = async {
            while server.received_requests().await.unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
            let on_escape = locked(&escape).take().unwrap();
            on_escape();
        };
        let click = json!({ "action": "click", "x": 1, "y": 1 });
        let (why, ()) = tokio::join!(refused(&tool, &ctx, click), pressed);
        assert!(why.contains("pressed Esc"), "{why}");
        assert!(!home.path().join("screen.lock").exists());
    }

    fn control(index: u64, role: &str, frame: (i32, i32, u32, u32)) -> super::super::cua::Element {
        super::super::cua::Element {
            index,
            role: role.to_string(),
            label: format!("control {index}"),
            token: format!("s1:{index}"),
            password: Some(false),
            frame: Some(frame),
            ..Default::default()
        }
    }

    #[test]
    fn boxes_carry_the_refs_of_the_list() {
        let mut password = control(1, "Edit", (10, 40, 100, 20));
        password.password = Some(true);
        password.value = "hunter2".to_string();
        let state = WindowState {
            elements: vec![
                control(0, "Button", (10, 10, 40, 20)),
                password,
                control(2, "Button", (60, 10, 40, 20)),
            ],
            ..WindowState::default()
        };
        let mut refs = super::super::elements::Refs::default();
        // An earlier reading, so that the numbers do not start at one.
        refs.list(1, 10, "Game", 1, &state, None);
        let (text, marks) = refs.list_marked(1, 10, "Game", 1, &state, None);
        let (drawn, left_out) = boxes(marks, at(0, 0, 200, 100), (200, 100));
        assert_eq!(left_out, 0);
        let labels: Vec<&str> = drawn.iter().filter_map(|b| b.label.as_deref()).collect();
        assert_eq!(labels, ["e3", "e4"]);
        assert!(
            labels.iter().all(|l| text.contains(&format!("[ref={l}]"))),
            "{text}"
        );
        // The password field is boxed, without a ref or anything of what is in it.
        assert_eq!(drawn.len(), 3);
        assert!(
            drawn
                .iter()
                .any(|b| b.label.is_none() && b.rect == [10, 40, 110, 60])
        );

        // Only what the query lists is boxed.
        let (_, marks) = refs.list_marked(1, 10, "Game", 1, &state, Some("control 2"));
        assert_eq!(marks.len(), 1);
    }

    #[test]
    fn boxes_follow_the_scale_of_the_picture_and_leave_out_what_is_not_in_it() {
        let mark = |number: u32, frame| Mark {
            number: Some(number),
            frame,
        };
        let marks = vec![
            mark(1, Some((-160, 90, 80, 40))),
            // Partly in it: cut at its edge.
            mark(2, Some((-220, 50, 40, 20))),
            mark(3, Some((900, 90, 40, 20))),
            mark(4, Some((-100, 90, 0, 20))),
            mark(5, None),
        ];
        // A window at (-200, 50), shown at half its size.
        let (drawn, left_out) = boxes(marks, at(-200, 50, 400, 300), (200, 150));
        let got: Vec<(&str, [u32; 4])> = drawn
            .iter()
            .map(|b| (b.label.as_deref().unwrap_or_default(), b.rect))
            .collect();
        assert_eq!(got, [("e2", [0, 0, 10, 10]), ("e1", [20, 20, 60, 40])]);
        assert_eq!(left_out, 0);

        let many = (0..100).map(|i| mark(i, Some((0, 0, 100 - i, 5)))).collect();
        let (drawn, left_out) = boxes(many, at(0, 0, 200, 100), (200, 100));
        assert_eq!((drawn.len(), left_out), (MAX_BOXES, 100 - MAX_BOXES));
        // The largest are the ones left out.
        assert!(drawn.iter().all(|b| b.rect[2] <= MAX_BOXES as u32));
    }

    #[test]
    fn a_region_of_the_window_is_found_in_a_picture_without_its_border() {
        let (window, picture) = (at(92, 100, 816, 608), at(100, 100, 800, 600));
        assert_eq!(in_picture([8, 0, 100, 50], window, picture), Ok([0, 0, 100, 50]));
        // What lies on the border is left off.
        assert_eq!(in_picture([0, 0, 108, 50], window, picture), Ok([0, 0, 100, 50]));
        assert_eq!(
            in_picture([708, 0, 108, 50], window, picture),
            Ok([700, 0, 100, 50])
        );
        for bad in [[0, 0, 8, 50], [0, 0, 900, 50], [0, 0, 0, 1]] {
            assert!(in_picture(bad, window, picture).is_err(), "{bad:?}");
        }
    }
}
