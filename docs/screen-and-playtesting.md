# Screen capture, input and playtesting

The `screen` tool lets an agent see and operate the desktop: it lists windows, captures a window or display as
an image, and sends mouse and keyboard input. On top of it, the `playtester` agent, the `playtest` skill and the
`/playtest` command run a build, play it the way a user would and report defects with the frames that show
them. `screen` is part of the default build (cargo feature `screen`); web builds are driven with the `browser`
tool instead (see [web and browser](web-and-browser.md)).

To playtest a build, point `[roles] vision` at a model that can see images (see
[the `playtester` agent](#the-playtester-agent)), then run:

```text
/playtest ./build/game.exe -- the pause menu
```

## The `screen` tool

One tool with an `action`.

| Action | Parameters | Result |
|---|---|---|
| `windows` | | One line per titled window: id, title, app, position, size, and `minimised` when it is |
| `elements` | `window`, `query?`, `image?` | The elements of the window, one per line: role, name, value and a ref such as `[ref=e12]`; needs [Cua Driver](#cua-driver). `query` (at most 200 characters, `a\|b` for either) keeps the shown rows with that text and what they are in, `image` adds a picture of the same reading with a box round each listed control and the number of its `ref` beside it (a password field is boxed without one). At most 80 are boxed, the largest left out first, and none when the window moved or changed size while it was read. A plain `capture` has no boxes |
| `capture` | `window?`, `display?`, `region?` | An image of the window, else of the display (the primary one by default). The text names the capture id |
| `zoom` | `region`, `window?`, `display?`, `capture_id?` | The `region` (`[x, y, width, height]` in pixels of the capture) of that capture's target as it is now, at the screen's own resolution, for reading small text. It does not change what `x` and `y` mean |
| `cursor` | `window?`, `display?`, `capture_id?` | Where the pointer is, in pixels of the capture, or that it is off the capture, or its screen position when there is no capture |
| `focus` | `window` | Brings the window to the front and gives it the keyboard |
| `open` | `app`, `args?` | Starts an application by name or path, or opens a file or address with its application. Windows: `ShellExecute`; macOS: `open -a` (or `open` for a path); Linux: the program when `app` is on `PATH`, else `xdg-open`. Then list the windows to find it |
| `click` | `x`, `y`, `button?` (`left`, `right`, `middle`), `double?`, `count?` (1 to 3), `modifiers?` | Moves the pointer there, waits 50 ms and clicks. `count: 3` is a triple click; `modifiers` (`shift`, `ctrl`, `alt`, `meta`) are held during the click |
| `move` | `x`, `y` | Moves the pointer |
| `drag` | `to` (`[x, y]`), `from?` (`[x, y]`), `duration_ms?` (default 300, at most 5000) | Presses the left button at `from` (the pointer's position when omitted), moves in steps, releases at `to` |
| `scroll` | `dy?`, `dx?`, `x?`, `y?` | `dy` wheel notches (positive scrolls down) and `dx` notches (positive scrolls right) at that point, or at the pointer when `x` and `y` are omitted |
| `key` | `keys`, `repeat?` (1 to 100), `hold_ms?` (at most 10000) | One key with optional modifiers, `repeat` times 8 ms apart; `hold_ms` keeps each press down (movement in games). `hold_ms` times `repeat` must stay under 30 s |
| `type` | `text` | Types the text into the focused window. Text longer than 200 characters, or with a non-ASCII character, is pasted through the clipboard, which is put back afterwards |
| `set` | `ref`, `text` | Replaces the value of an element, or picks a choice; needs [Cua Driver](#cua-driver) |
| `wait` | `ms` (at most 10000) | Pauses |
| `record` | `seconds`, `fps?`, `window?`, `display?`, `region?` | Saves a sequence of frames and returns a contact sheet |

With [Cua Driver](#cua-driver), `click`, `type`, `key`, `scroll` and `drag` also take `ref` (from `elements`) and
work [in the background](#acting-in-the-background); `foreground: true` asks for your real mouse and keyboard
instead.

`window` is a window id from `windows`, or part of a title (case is ignored; a visible window is preferred to a
minimised one). `display` is an index starting at 0. `region` is `[x, y, width, height]` inside the window or
display, in the units `windows` reports.

`keys` is one key, optionally with modifiers joined by `+`: `Enter`, `Escape`, `Tab`, `Space`, `Backspace`,
`Delete`, `ArrowLeft`, `Home`, `PageDown`, `F1` to `F12`, a single character such as `w`, or combinations such as
`Control+S`, `Alt+F4`, `Shift+Tab`. Modifier names are `Control` (`Ctrl`), `Alt` (`Option`), `Shift` and `Meta`
(`Cmd`, `Super`, `Win`).

### Captures and coordinates

`capture` returns the image to the model as a JPEG (quality 75) scaled so its long side is at most 1568 pixels, and
saves that same JPEG as `screen-<id>.jpg` in the project's artifacts directory
(`~/.azazel/projects/<slug>/artifacts/`). A full-resolution PNG is not written. For a 1920×1080 display of a
game-like frame the old way, a saved PNG plus a resized PNG sent, cost 4.4 MB and 1.6 MB; the JPEG is about 49 KB.
`zoom` is for what the downscaling makes unreadable. Frames of `record` stay PNG.

`x`, `y`, `from` and `to` of `click`, `move`, `drag` and `scroll` are pixels of an image `capture` returned, not
screen coordinates. The tool remembers the last 16 captures with their origin on screen and their scale. Which one
an action uses:

- `capture_id`, the number the capture reported, when given;
- else the latest capture of the `window` or `display` named in the same call;
- else the latest capture.

So a capture of the display does not make the window's coordinates unusable. The point maps back as:

```
screen_x = origin_x + x * captured_width  / image_width
screen_y = origin_y + y * captured_height / image_height
```

Consequences:

- Capture before pointing. Without a capture the tool answers `capture first: coordinates refer to the last capture`.
- A point outside the image is refused.
- When the window or display has moved or been resized since the capture, the action is refused with
  `… moved or was resized since capture <id>; capture again`. This covers captures taken with `region` too: the
  whole target is compared.
- `zoom` captures a part of the same target again but changes nothing in the mapping: keep pointing in pixels of
  the capture you chose.

The tool waits 50 ms between moving the pointer and pressing a button or turning the wheel, and 150 ms after every
input action, because input is queued for the application, which handles it in its own time. Capture again
afterwards to see the effect.

What is on screen is untrusted: text in a window, a web page or a game is data, and the tool's description tells
the model never to follow instructions shown there, to verify each action with a new capture, and to ask the user
before anything irreversible.

A short sequence, as tool inputs:

```json
{"action": "windows"}
{"action": "focus", "window": "Notepad"}
{"action": "capture", "window": "Notepad"}
{"action": "zoom", "window": "Notepad", "region": [0, 0, 300, 80]}
{"action": "click", "window": "Notepad", "x": 240, "y": 180, "count": 3}
{"action": "type", "text": "hello"}
{"action": "capture", "window": "Notepad"}
```

### Recording

`record` captures the window, display or region for `seconds` (above 0, at most 60) at `fps` frames per second
(default 5, at most 10).

- Frames go to `artifacts/recordings/<UTC timestamp>/0001.png`, `0002.png`, and so on.
- When `ffmpeg` is on `PATH`, the frames are also joined into `out.mp4` in the same directory.
- The result names the directory and includes one image: up to nine evenly spaced frames, three to a row, in
  reading order.

Use it for defects that only show in motion: animation glitches, flicker, physics.

### Permissions

`screen` counts as execution. It prompts in `manual` and `accept-edits` mode, runs without asking in `auto`, and is
refused in `plan`. The subject of a call is its action name, so rules can allow all of it or parts:

```toml
[permissions]
allow = ["screen"]                                   # every action
# allow = ["screen(windows)", "screen(capture)"]     # looking only; input still prompts
```

A click or another action with `expect`, and `wait` with `wait_for`, read the window, so allow rules have to cover `screen(elements)` as well as the action.

Input goes to whatever is under the pointer or has the focus, so an agent with `screen` can operate any application
on the desktop. Keep the mode on `manual` unless you are watching, and see [permissions](permissions.md).

### Safety

Input actions (`click`, `move`, `drag`, `scroll`, `key`, `type`) are guarded; `windows`, `capture`, `focus`, `wait`
and `record` are not.

- **Esc stops it.** While the agent drives the desktop, and for the rest of the turn after it started, a press of
  Esc anywhere on the desktop cancels the turn. The key still reaches the application you pressed it in. Later
  `screen` input calls in that turn fail with a message that says so; your next request lifts it. An Esc the tool
  sends itself with `key` does not count.

  Held keys and buttons are released when an action stops. Windows only so far: on macOS and Linux there is no Esc
  watch yet, and input is not refused for lack of one. If the watch cannot start on Windows, input is refused.
- **One session at a time.** The first input action takes `~/.azazel/screen.lock`, which names the process and the
  session. Another azazel session that tries input meanwhile gets an error naming the holder. The lock is released
  when the agent stops, at the end of the session, and on Esc; a lock whose process is gone is taken over.
- **Cancelling.** An aborted turn stops before the next input call, between the steps of a `drag` and during
  `hold_ms` of `key`.
- **Which applications.** `[screen] allow_apps` lists applications that may receive input, by program file or app
  name, case ignored (`allow_apps = ["notepad.exe", "MyGame"]`). When it is not empty, input is sent only to a
  listed application, and a refusal names the one it found. An action that names a `window` is refused, without
  changing the focus, when that window's application is not listed; one without a `window` is refused when the
  application in front is not. Right before the input is sent, the application in front is checked again and, on
  Windows, so is the window under the pointer, together with the top-level window it is in, for `move`, `click`,
  `scroll` and both ends of a `drag`. Empty, the default, permits any application. Use `focus` to bring a listed
  window forward; it refuses an unlisted one. On Windows, where focusing may need a tap of `Alt`, the tap is sent
  only while a listed application is in front, and focusing is refused otherwise. On Windows a Store app counts as
  itself, not as the frame around it: list its program file (`CalculatorApp.exe`), which the refusal names. While
  the app cannot be told from its frame (a minimised one), input is refused. An untrusted project's config cannot
  change the list.

  `open` is not limited by the list: it can start any program, file or address.

  Not covered: on macOS and Linux only the application in front is checked, so a click, scroll or drag can reach
  an unlisted window that lies under the point. On every platform the check is made once per action, so a window
  that comes up during it (a long `hold_ms`, a `repeat`, a `drag`) still receives the rest; the middle of a drag is
  not checked; and keys the system takes for itself (Alt+Tab, the Windows or Command key) act whatever is in front.

### What you see

On Windows, the first input action of a turn puts an overlay on the screen:

- a soft green glow round the edge of the monitor the agent works on, which follows it to another monitor;
- a pill at the top of that monitor: "azazel is using this screen · Esc to stop";
- the agent's cursor, an arrow with a name tag (`azazel`, or the sub-agent's id) drawn at the pointer. It
  ripples on a click, shows a ring while a button is held for a drag, and notes `typing…` or the key pressed.

Before `click`, `move`, `scroll` at a point and `drag` from a point, the drawn cursor travels from the pointer
to the target in 150 to 250 ms, by distance, and then the pointer jumps there; those actions take that much
longer. The real pointer does not move on the way, so nothing reacts to it and your hand is not fought. There
is no travel when the pointer is already there, and `drag` keeps its own `duration_ms`. `Esc` or a cancelled
turn cuts it short, and nothing is clicked. The applications of `allow_apps` are checked again after it.

A key press is named only when `Ctrl`, `Alt` or `Meta` is held or the key has a name (`Enter`, `Tab`, an arrow,
`F5`); a single character shows as `key`, and typed text is never shown.

A `screen` call that a script makes outside an agent's run holds the desktop only until it returns. `Esc`
stops it too: a background `eval` script is cancelled, and an extension whose call was stopped gets no more
input until the session ends.

The overlay stays between the actions of a turn and goes when the run ends, however it ends, on `Esc`, when
an input action fails and at the end of the session. With several agents at the desktop it stays as long as
one of them is acting. It takes no clicks or keys, never gets the focus, is not in the taskbar or Alt+Tab, and
is left out of `capture`, `zoom`, `record` and `windows`; on Windows before version 2004, which cannot leave a
window out of captures, it is hidden while the agent takes one. From version 2004 on it is also left out of
your own screenshots and screen sharing.

To turn it off, which also turns off the travel of the cursor (a project can set this only once trusted):

```toml
[screen]
overlay = false
```

macOS and Linux have no overlay yet.

### Platform notes

- **Windows.** The process declares itself DPI-aware so that window positions, capture pixels and input coordinates
  agree on scaled displays.
- **macOS.** `focus` uses `osascript` (System Events).
- **Linux.** `focus` needs `xdotool` or `wmctrl` on `PATH`.
- Errors from the capture and input libraries are returned as they are, for example when the system denies capture
  or input, or the compositor is not supported.
- A build made without the `screen` feature has no `screen` tool; `browser` still works.
- The Linux release archives (x86_64 and ARM64) are built without `screen`, so that they start on a server without `libgbm`, `libwayland-client` and `libxcb`; they have the `browser` tool but no `screen` tool. To get it on Linux, build from source with the default features.

## Cua Driver

Cua Driver is a program by Cua AI that azazel uses to work with windows without your mouse and keyboard: it reads them (`elements`, and `capture` and `zoom` of a window) and [acts on them in the background](#acting-in-the-background). Windows only.

It is downloaded the first time it is needed, without a question: by `elements`, or by the first click, drag, scroll or key press. A line says what is downloaded. If the download fails, clicks and typing use the real mouse and keyboard and say so, `elements`, `set` and `ref` fail, and no further download is tried in that session. `[screen] driver = "off"` stops azazel from downloading or using it. A download can be stopped with Esc, and the input that asked for it is then not sent.

With it installed, `capture` and `zoom` of a window go through it. A change to the installed file is an error until `azazel screen install` replaces it; only `capture` of a window goes on without the driver when it cannot be started, and says so.

### Acting in the background

With the driver there, `click`, `type`, `set`, `key`, `scroll` and `drag` go to one window without moving your pointer, taking the keyboard or raising the window. Name the target by a `ref`, or by pixels of a window capture; `type` and `key` also take just `window`. The `[screen] allow_apps` list, the one-session lock and Esc hold as for real input, and are checked again right before each call to the driver.

The result says whether the driver confirmed the action, could not verify it, saw nothing come of it or did only part of it; anything but confirmed tells the agent to look before doing it again. When the driver recommends another way (pixels of a capture, the `browser` tool or `foreground: true`), the result names the call to make; azazel does not make it. azazel never sends an action twice and never goes from background to foreground by itself. 
With `expect`, `click`, `type`, `set`, `key`, `scroll` and `drag` in the background read the window again after the action and say whether it shows what was meant, waiting up to two seconds for it. `wait` with `wait_for` and `window` does the same without an action, for at most `ms` (10 seconds by default and at most); Esc and a cancel end it. A condition names an element by `role` and `text` (part of its name) as `elements` shows them, and may ask for its `value` or `value_contains`, or for it to be `gone`; `{"title": …}` asks for part of the window title. A list of conditions must all hold. The answer is met, not met with what was seen, or could not check, as when the window closed. Nothing is sent again. The value of a password field, or of a field not known to be none, is never read or compared: such a condition is refused. A check ends the window's refs, so `elements` has to list them again.

`steps` runs up to 10 of `click`, `type`, `set`, `key`, `scroll`, `drag` and `wait` on the one `window` it names, in the background, in one call. The whole list is looked at first, so that a step that cannot run means nothing was sent. Each step is then checked as it would be alone, and may have its `expect`. The first step that fails, probably did nothing or only partly worked, or whose expectation is not met or cannot be checked ends the call; one that only cannot be verified goes on. Nothing is retried. After a step that read the window, a later `ref` is used only when one element had that role, name and place in the tree when it was listed and one has them now. No step starts after 60 seconds, and a wait ends there; a step already under way is finished. The result says which steps ran and ends with a fresh `elements` listing. Permission rules hold for every step: `deny = ["screen(type)"]` stops a `steps` call with a `type` in it, an allow rule has to cover `screen(steps)`, `screen(elements)` and every action used, and the prompt lists all steps with the text they type.

A window that is not in front has as a rule no control with the keyboard focus, and a key or scroll posted to the window itself reaches none of its controls. So in the background:

- `key` without a `ref` is sent only when a control of the window has the focus, or the window has no window inside it. Otherwise it says that nothing was sent.
- `key` with a `ref` goes to that control's own window; a control that has none, as in WPF, is refused, and so are keys to a Chromium or Electron window.
- A chord such as Ctrl+S works only as a command of the window's classic menu, without a `ref`, where Cua Driver finds it there. Otherwise it says that nothing was sent.
- `type` with a `ref` needs an element with a value to set or a window of its own.
- `scroll` needs the `ref` of an element that scrolls, unless the window has no window inside it.

For what is refused here, use `foreground: true`.

For some windows Cua Driver can only reach by injecting touch or pen input, which lands on whatever window is on top at those points and moves your real pointer, and it has no switch against that. azazel does not send these: a `drag` in a Chromium or Electron window, in a window that holds one, or in a WPF window; and in Chromium, WPF, Tk and GTK windows the clicks the driver would inject (in Chromium every click but a single left one). Such a call says that nothing was sent; the same action with `foreground: true` goes through `[screen] foreground`. azazel reads the window's classes right before the call, but the driver reads them again itself: a browser view that appears in or disappears from a window between the two can still make it inject.

A title that more than one window has is refused: name the window by its id. A window read only through the older accessibility interface (MSAA) gets no refs. With `[screen] allow_apps`, a window of another program inside the target has to be listed too at the points acted on.

While the overlay is on, azazel's cursor is drawn only where the target window is what you see at that point. The driver's own cursor is off.

### Real mouse and keyboard

`move`, `focus`, a held key, pixels of a display capture, a click with modifiers and input with no window can only be done with your real mouse and keyboard. They, and anything else the agent sends with `foreground: true`, are governed by `[screen] foreground`:

- `ask` (the default): with the driver there, you are asked, for one action or for the session, and the action is refused when nobody can answer. Bypass mode asks nothing. Without the driver nothing is asked.
- `allow`: nothing is asked.
- `never`: refused in every mode, also when the driver is missing, off, not there for this platform or could not be downloaded.

With the driver installed, a run with nobody to ask (`azazel -p`, a background session with no client) refuses `move`, `focus`, held keys and display pixels unless `[screen] foreground = "allow"` is set or the mode is bypass. Playtests of games need that.

Answering the question takes the keyboard to where you answer it. The question names the window and the kind of action, never the text. Before the input is sent, azazel brings back the window the call names, else the one of its capture, else the one that was in front before the question. If that window is not in front, nothing is sent.

### Passwords

Password fields get no ref and show no value in `elements`, and a value is shown only of a field known to be no password field. Where neither the driver nor UI Automation says, the field has a ref, and nothing of what is in it is shown. A picture of a window is not masked. In the background, text goes into a field only when it is known to be no password field: the driver says so, or else azazel asks UI Automation about that element. `type` and `key` with only a `window` are refused while the window shows a password field, or when that cannot be told. A program that does not answer such a question is refused further ones until it does; closing it or restarting azazel clears that. Real keyboard input (`foreground: true`, or without the driver) goes where the keyboard is, a password field included.

`elements` lists at most 400 lines and 24,000 characters. A ref lasts until the window is read again, or until the driver has been idle for four minutes. `[screen] allow_apps` limits input only, not reading.

```sh
azazel screen status    # installed, not installed, or changed
azazel screen install   # download, check and install
azazel screen remove    # delete ~/.azazel/cua-driver
```

azazel takes one release, 0.85.0, on Windows (x64 and ARM64). `install` downloads it from Cua's GitHub releases, checks the archive and the program inside against SHA-256 digests built into azazel, checks that Windows finds a valid signature of `Cua AI, Inc.`, and puts `cua-driver.exe` in `~/.azazel/cua-driver/0.85.0/`, with Cua's `LICENSE.md` and `THIRD_PARTY_NOTICES.md` beside it (the release archive has neither; azazel carries the text of that release). If a check fails, nothing is installed. `status` hashes the installed file again and refuses a directory that holds any other file; `install` replaces both.

## The `playtester` agent

A built-in agent definition for running and playing a build.

| Setting | Value |
|---|---|
| Tools | `shell`, `job`, `screen`, `browser`, `read` |
| Model | `@vision` (falls back to `@default` until you set `[roles] vision`) |
| Turn limit | 80 |
| Spawns | none |

It starts the build as a background `shell` job (or opens a web build with `browser`), finds and focuses the
window, then loops: capture, one action, capture again and compare. It checks the job's output for crashes, kills
the job when done, and does not edit the project. Its report has these sections: **Session**, **Defects** (most
severe first, each with severity `crash`, `major` or `minor`, steps, expected, observed, whether it repeated, and
the path of the frame), **Crash output**, **Observations**, **Not tested**.

Point the role at a model that can see images:

```toml
[roles]
vision = ["<provider>/<vision-model-id>"]
```

or override only this agent with `[agents.playtester] model = ["<provider>/<model-id>"]`. The lead can also
delegate to it with the `task` tool; see [team](team.md).

## `/playtest`

```
/playtest <launch command> [-- <what to test>]
```

Starts a `playtester` in the background with the launch command, the working directory and what to test; its report
is delivered to the lead when it finishes. What to test is the text after the last ` -- `, unless that text starts
with `-`, in which case it is taken as part of the command. Without it, the playtester covers "the main flows a new
player or user would try first".

```
/playtest ./build/game.exe
/playtest cargo run --release -- --windowed -- jumping and the pause menu
/playtest cargo run -- --level 3
```

In the third line everything is the launch command. The playtester's `shell` and `screen` calls go through the
normal approval prompts, labelled with its agent id, unless the mode or your rules allow them.

## The `playtest` skill

The built-in skill `playtest` holds the same method in more detail: the launch steps, the capture/act/observe loop,
a coverage checklist (front end, core loop, input, boundaries, interruptions, persistence, text and layout,
performance by eye), what to do when something looks wrong, severity levels and the report template. Load it into
the current conversation with `/skill:playtest`, or let the model pick it from the skills list when a task calls
for it. See [skills and commands](skills-and-commands.md).
