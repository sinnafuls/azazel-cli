//! The readings that go through Cua Driver: `elements`, and `capture` and `zoom` of a window when
//! the driver is installed. They wait on it, so they run here and not with the quick actions.

use super::cua::{Failure, Fetch, WindowRead, WindowState};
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
struct Found {
    id: u64,
    pid: u32,
    title: String,
    at: Placement,
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

async fn look_up(selector: Value) -> Result<Found, String> {
    blocking(move || {
        let window = find_window(&selector)?;
        let lib = |e: xcap::XCapError| e.to_string();
        let id = u64::from(window.id().map_err(lib)?);
        Ok(Found {
            id,
            pid: window.pid().map_err(lib)?,
            title: elements::clean(&window.title().unwrap_or_default()),
            at: placement(Target::Window(id))?,
        })
    })
    .await
}

/// The driver's words, which can quote another program, on one line.
fn said(failure: Failure) -> String {
    let text = failure.to_string().replace(char::is_control, " ");
    text.chars().take(600).collect()
}

/// The picture of a reading, and the part of the screen it covers.
fn picture(state: &WindowState, found: &Found) -> Result<(RgbaImage, Placement), String> {
    let Some(bytes) = &state.picture else {
        let why = state.no_picture.as_deref().unwrap_or("it gave none");
        return Err(format!(
            "no picture of window \"{}\": {}",
            found.title,
            elements::clean(why)
        ));
    };
    let image = image::load_from_memory(bytes)
        .map_err(|e| format!("Cua Driver sent a broken picture: {e}"))?
        .into_rgba8();
    let covers = state.bounds.map_or(found.at, |(x, y, width, height)| Placement {
        origin: (x, y),
        extent: (width, height),
    });
    Ok((image, covers))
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
    /// The result of an action that goes through the driver; `None` for one that does not.
    pub(super) async fn driven(
        &self,
        input: &Input,
        run: &Run,
        ctx: &ToolCtx,
        store: Option<&ArtifactStore>,
    ) -> Option<Done> {
        match input.action.as_str() {
            "elements" => Some(self.elements(input, run, ctx, store).await),
            // Never fetched for a picture: without the driver it is taken as ever.
            "capture" if self.driver && input.window.is_some() => match self.cua.installed().await {
                Ok(true) => Some(self.driven_capture(input, ctx, store).await),
                Ok(false) => None,
                Err(why) => Some(Err(said(why))),
            },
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
                .filter(|capture| capture.driver)?;
                Some(self.driven_zoom(input, capture, ctx, store).await)
            }
            _ => None,
        }
    }

    async fn read(
        &self,
        found: &Found,
        elements: bool,
        side: Option<u32>,
        query: Option<&str>,
        ctx: &ToolCtx,
    ) -> Result<WindowState, String> {
        let read = WindowRead {
            pid: found.pid,
            window: found.id,
            elements,
            picture: side,
            query,
        };
        // The overlay stays out of the picture.
        let _hidden = side.and_then(|_| self.safety.conceal());
        self.cua.window_state(&read, &ctx.cancel).await.map_err(said)
    }

    /// How `input` is sent: through the driver in the background, or with the real mouse and
    /// keyboard after `[screen] foreground` let it. An error stops the call, which includes a
    /// cancelled download.
    pub(super) async fn route(&self, input: &Input, run: &Run, ctx: &ToolCtx) -> Result<Route, String> {
        let action = input.action.as_str();
        if !(safety::is_input(action) || action == "focus") {
            return Ok(Route::Real(None));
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
                    "`ref` and `set` need Cua Driver; `azazel screen install` installs it".to_string()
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
        let asked = self
            .foreground
            .permit(
                ui.as_ref().map(|ui| &*ui.0),
                bypass,
                &ctx.session_id,
                &what,
                &ctx.cancel,
            )
            .await?;
        // `focus` brings its own window; the others must get back the one the question left.
        if asked && action != "focus" {
            self.restore(input, front, run).await?;
        }
        Ok(Route::Real(None))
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
        } else if let Some(Target::Window(id)) =
            // Pixels are of the capture named, else of the latest.
            (input.capture_id.is_some()
                || input.x.is_some()
                || input.from.is_some()
                || input.to.is_some())
            .then(|| self.state.captures().find(input.capture_id, None).ok())
            .flatten()
            .map(|capture| capture.target)
        {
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
    async fn fetch(&self, run: &Run, ctx: &ToolCtx, input: bool) -> Result<Fetch, String> {
        if self.cua.installed().await.map_err(said)? {
            return Ok(Fetch::Ready);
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

    async fn elements(&self, input: &Input, run: &Run, ctx: &ToolCtx, store: Option<&ArtifactStore>) -> Done {
        let selector = input
            .window
            .clone()
            .ok_or("`elements` needs `window`, an id or part of a title")?;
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
        let found = look_up(selector).await?;
        let side = input.image.then_some(MAX_IMAGE_SIDE);
        let state = self.read(&found, true, side, input.query.as_deref(), ctx).await?;
        let text = locked(&self.state.refs).list(found.id, found.pid, &found.title, self.cua.epoch(), &state);
        let mut content = vec![Block::text(text)];
        if input.image {
            let (image, covers) = picture(&state, &found)?;
            content.extend(self.keep(&found, image, covers, store)?);
        }
        Ok(content)
    }

    async fn driven_capture(&self, input: &Input, ctx: &ToolCtx, store: Option<&ArtifactStore>) -> Done {
        let selector = input.window.clone().ok_or("`capture` needs `window`")?;
        let found = look_up(selector).await?;
        let state = self.read(&found, false, Some(MAX_IMAGE_SIDE), None, ctx).await?;
        let (mut image, mut covers) = picture(&state, &found)?;
        locked(&self.state.refs).retire(found.id);
        if let Some(region) = input.region {
            let part = in_picture(region, found.at, covers)?;
            image = crop(&image, covers.extent, part)?;
            covers = Placement {
                origin: (covers.origin.0 + part[0] as i32, covers.origin.1 + part[1] as i32),
                extent: (part[2], part[3]),
            };
        }
        self.keep(&found, image, covers, store)
    }

    /// Saves a picture as a capture that `x` and `y` can be pixels of.
    fn keep(
        &self,
        found: &Found,
        image: RgbaImage,
        covers: Placement,
        store: Option<&ArtifactStore>,
    ) -> Done {
        let store = store.ok_or("there is nowhere to save the capture")?;
        let (bytes, shown) = shown_jpeg(&image)?;
        let mapping = Mapping {
            origin: covers.origin,
            extent: covers.extent,
            shown,
        };
        let id = self
            .state
            .captures()
            .add_driven(Target::Window(found.id), found.at, mapping);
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
        let found = look_up(json!(id)).await?;
        let state = self.read(&found, false, Some(0), None, ctx).await?;
        let (image, covers) = picture(&state, &found)?;
        let part = capture.mapping.region_in_target(region, covers.origin)?;
        let (bytes, shown) = shown_jpeg(&crop(&image, covers.extent, part)?)?;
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
