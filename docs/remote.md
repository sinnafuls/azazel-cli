# Remote: follow and steer a session from a browser

`azazel remote` opens a session of azazel in a web page, on this machine or on a phone. The page shows what the
session does as it happens and, when you allow it, lets you answer approvals and questions, steer the run and stop
it. For a server nobody sits at, see [hosted](hosted.md).

## The model: master and child

The azazel process is the **master**. It owns the session, the agents, the tools, the credentials and the
permissions, and it keeps running with or without a browser. The browser is a thin **child**: it sends commands and
draws the frames it gets back. Nothing of the session lives in the page: close the tab and the session goes on,
open another and it catches up from the session's own log.

The page speaks the [RPC protocol](rpc.md) unchanged, one JSON object per WebSocket text message in both
directions. The rest of this page covers how a browser gets in, which commands each kind of access may send, and
the routes the server answers.

## Using it

```sh
azazel bg "run the test suite and fix what fails"
azazel remote
```

`azazel remote` serves every background session of this machine on `http://127.0.0.1:7420` and prints a pairing
link and a QR code. Open the link in a browser on this machine, and the page lists the sessions. Nothing listens on
the network: the server binds `127.0.0.1` only.

| Flag | Does |
|---|---|
| `--port <N>` | The port to listen on (`[remote] port`, 7420). When it is taken the next nine are tried and the one taken is printed. `0` lets the system choose |
| `--view` | Makes the first link a view link: it can watch but not answer or steer |
| `--json` | Prints `{"url", "pair", "port"}` as the first line of standard output; the rest goes to standard error |
| `--tunnel` | Reaches the server from other devices through a [Cloudflare quick tunnel](#from-a-phone-cloudflare) |
| `--tailscale` | Reaches it through [Tailscale](#from-a-phone-tailscale) |
| `--share` | Reaches it the way `[remote] access` says, `cloudflare` or `tailscale` |
| `--public-url <URL>` | The address of your own tunnel or reverse proxy in front of the server |

While it runs, type `l` and Enter for a new control link, `v` for a new view link, `r` to sign every device out and
void every link, and `q` to stop. Ending the server signs every device out; paired devices are not kept across
restarts.

## Reading a session

The page shows what the lead says as text and what it does as quiet rows: tool calls that follow one another are
one row that says what they did (`Created a file, ran 2 commands`), with a shimmering label while one runs (in
place of a spinner; plain text with reduced motion) and the last lines of a command that is still running beneath
it. Rows of finished turns are set in a quieter grey than the live turn's, and text is a size larger on a phone.
The row opens in place, on a phone as on a desktop, into one card per call: its command or input, the change it
made with line numbers, and its output in a block that scrolls by itself once it is longer than about twenty lines,
with a button that copies each. A call that failed says `Failed` on its row.

**Long output.** The server sends a page at most 64 KiB of the text of a live tool result (secrets hidden first); the card says `Cut at N KB of M KB` and Show all fetches the rest with `get_tool_output`, once the turn has ended. Only live results are cut: the history sent when a page attaches or loads earlier messages is whole.

**Failures.** A failed run says why in a notice. On the newest one, when the agent is idle, a control device is offered what fits the kind: Retry sends the last prompt again, Switch model opens the picker, Compact shortens the conversation. A busy turn that has produced nothing for three minutes, with the connection open, no tool running and nothing waiting for you, gets a quiet note that it may be stuck.

**Find.** Ctrl+F (Cmd+F on a Mac) opens a find bar over the conversation instead of the browser's own. It counts the hits; Enter goes to the next, Shift+Enter to the previous, Esc closes it. It searches the messages and tool rows, including turns the page has not drawn, and marks the match it is on. When the text may be in older messages that are not loaded, a Load earlier button appears beside the count. In the Code pane's viewer Ctrl/Cmd+F keeps its own find.

**Staying in place.** The conversation follows the stream while you are at the bottom. Scrolling up with the wheel, a touch or the scroll bar stops it, and a Latest button appears that takes you back. When you scroll near the top, older messages load by themselves and the message you were reading stays where it was. The conversation is a log for screen readers, and changes of state (working, waiting for your approval, idle) are announced politely.

**Approvals and attention.** A request for approval has three buttons: Deny, Allow for session and Allow once; the one you pressed stays enabled with a spinner until the answer arrives, the others and Back wait, and focus goes back to the message box when the request closes. Each session in the list has one status icon (working, waiting for you, failed or idle), and a Needs you list at the top gathers the sessions that wait for an approval, a question or a plan, a run that failed, or a run that finished while you were elsewhere (shown as unread). The badge on the search button and the start page count the same list ("N need you"). The failed mark and the sub-agents mark come from the session list for every row. Unread marks are kept in this browser's local storage and shared between its tabs. Gap: the host does not report when a run ended, so a run that starts and ends between two polls (every 5 s, none while the tab is hidden) is not marked.

## The model picker

The model chip of a session names the role the lead follows and the model it answers with,
`@lead · deepseek/deepseek-chat`, or the model alone when one was picked by name. Its picker lists the roles that
resolve to a model you can use, with that model and where the role is set, above the models of the providers that
are [set up](models-and-logins.md#which-providers-are-listed). Picking a role puts the lead on it (`set_model` with
`["@<role>"]`); picking a model puts it on that model. Either lasts for the session.

## Starting a session from the browser

A device with control access can start a background session: **New chat** (the `+` beside the list of sessions)
asks for a folder, an optional first message and a permission mode, and opens the session once it runs. In a
session, the pen at the top starts a new chat in the same folder. The session is the same as one `azazel bg`
starts: it runs on the computer, with the options `azazel remote` was started with, and keeps running when the page
closes.

Which folders a browser may name:

- The projects sessions have worked in on this computer, and the folders of `[remote] folders` with every folder
  inside them. The sheet lists them and opens a folder to show the ones inside it; hidden folders are left out.
- Any folder of the computer once `[remote] allow_bypass` is set. The folder can then be typed in as well.

A folder whose project is not trusted could run commands through its configuration, so:

- With `[remote] allow_bypass` the session starts, trusting the folder for that session only.
- Otherwise the terminal of `azazel remote` asks:
  `A browser asks to start a session in ~/work/app, which is not trusted…`. `y` and Enter start it, trusting the
  folder for that session only; anything else, two minutes without an answer, or no terminal at all (its input
  closed) refuse it, and the browser says why. The questions come one at a time.

A browser can also continue an earlier session instead of starting a new one: `/resume` in the message box,
**Resume…** in the sidebar, **Or continue an earlier session…** in the New chat sheet, or **Continue** on a session
that has ended open a searchable list of the earlier sessions in the folders the browser may look into (those of
`[remote] folders`, or any folder with `[remote] allow_bypass` or `[remote] full_access`) and of the sessions it
started itself (name or first message, secrets hidden unless `[remote] redact` is off, folder, when it was last
used, number of messages; the project on screen first). Picking one starts a background session on it, in the
folder it worked in, and opens it; when a background session has it open already, that one is opened. It needs
control access, like New chat, and the same rules decide about the folder.

Trusting a folder for good is done on the computer, by running azazel in it once. A browser with control access to
a session shared with `/remote` can start, list and continue background sessions too, under the same folder rules;
the shared terminal session comes first in its list. Those sessions are detached like the ones `azazel remote`
starts: they keep running after the browser disconnects and after the terminal's azazel exits.

```toml
[remote]
folders = ["~/work", "~/src/site"]
```

## Sharing the session of your terminal

`/remote` in the terminal UI shares the session you are working in with browsers. The terminal stays the master:
the agents, tools and permissions are this process's, and what a browser sends runs as if you had typed it.

| Command | Does |
|---|---|
| `/remote` | Starts the server on `127.0.0.1` (`[remote] port`) and opens a box with a control link and its QR code. The link is shown in the box, not in the scrollback |
| `/remote view` | A view link: it can watch but not answer or steer |
| `/remote tunnel` | Reaches the server through a [Cloudflare quick tunnel](#from-a-phone-cloudflare); a missing `cloudflared` is offered through the terminal's own popups |
| `/remote tailscale` | Reaches it through [Tailscale](#from-a-phone-tailscale) |
| `/remote share` | Reaches it the way `[remote] access` says |
| `/remote stop` | Stops the server and the tunnel and signs every browser out |

While the session is shared, a line above the input says so and how many browsers are attached.

- An approval or a question is shown at the terminal and in the browsers at once: the first answer wins and the
  other side's request closes. A secret that an agent asks for is asked at the terminal only.
- A browser can edit, move, remove or send now the follow-ups queued above the message box (`queue_edit`, `queue_remove`, `queue_move`, `queue_send_now`); view links see the queue but get no controls.
- A browser can send prompts, steer, queue a follow-up, stop the run (or every working sub-agent at once, with Stop all in the agent bar) and change the mode, model and thinking level
  of the shared session, and start or continue [background sessions](#starting-a-session-from-the-browser) beside
  it. Other commands for the shared session answer that they are not available from a shared terminal session.

### Reconnecting

A browser that reconnects resumes from the last frame it saw. Until the connection is back the page retries on its
own, with a growing delay of up to 15 seconds.

- The page says "Reconnecting" first.
- It shows the "Can't reach the computer." banner after 3 failed attempts and 5 seconds, or after 15 seconds
  whatever the attempts did. The banner has a **Reconnect** button that tries again at once.
- Coming back to the tab (focus, visible, online) starts that wait over. The banner goes when the connection is
  back.

### After an upgrade or restart

A tab left open across an upgrade or restart recovers by itself: a missing file of the page while the server serves
a newer build, or a server that comes back as another version, reloads the page once.

- It does not reload while the browser is offline, while the message box has text or the focus, or while an
  approval or a question is open; it waits until they clear.
- A message you typed and did not send is kept per session in the tab (`sessionStorage`) and is back after a
  reload.
- If the reload does not help, or the file is missing on an unchanged build, a "Something went wrong" screen with a
  **Reload** button is shown instead.
- A device that was signed out and opens a link of this site again returns to the session it was on (only a path
  of this site is followed).
- On a phone, the page offers once how to add it to the home screen; installed, it opens in its own window.

## From a phone: Cloudflare

```sh
azazel remote --tunnel
```

This runs `cloudflared tunnel --url http://127.0.0.1:<port>`, reads the `https://<name>.trycloudflare.com` address
it prints, and shows the pairing link and QR code for that address. No Cloudflare account or domain is needed. The
tunnel stops when `azazel remote` does, and the address changes on every start, so devices pair again each time.

`cloudflared` is found on `PATH` or in `~/.azazel/remote/`. When it is missing, a run at a terminal asks once:

- **Install it for me** downloads the official release for your platform from
  `github.com/cloudflare/cloudflared/releases/latest` into `~/.azazel/remote/`.
- **Show me how** prints the install command and the download page.
- **Cancel** ends the run.

A run without a terminal, and a download that fails, print the same help:
`winget install --id Cloudflare.cloudflared` on Windows, `brew install cloudflared` on macOS, your distribution's
package or the release binary on Linux, and
<https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/>.

The address is public, so the pairing link is what protects it: it works once, for 15 minutes, and the server
accepts the tunnel's host and nothing else besides this machine. Quick tunnels have no uptime guarantee and allow
200 requests in flight; the page uses one WebSocket and no server-sent events, which they do not carry. To use a
named tunnel or a reverse proxy of your own, set `[remote] public_url` or pass `--public-url`.

## From a phone: Tailscale

```sh
azazel remote --tailscale
```

This asks `tailscale status --json` for the name of this machine on your tailnet, runs
`tailscale serve --bg --https=<port> http://127.0.0.1:<port>` on the first of the HTTPS ports 443, 8443 and 10000
that you do not serve yet, and shows the link and QR code for `https://<name>.ts.net`. The phone needs the
Tailscale app signed in to the same account. When the server stops, only the entry azazel added is removed
(`tailscale serve --https=<port> off`); your other serve settings stay.

If `azazel remote` is killed instead of stopped (a crash, a closed window), its entry stays and points at a port
nobody listens on. Before it adds the entry, azazel writes a marker, `tailscale-serve-<port>.json` in
`~/.azazel/remote/`, with the HTTPS port, the address it proxies to and the process id; a clean stop removes it.
The next `azazel remote --tailscale` (or `/remote tailscale`) looks at each marker: when its process is gone and
the entry on that port still proxies to the address in the marker, it turns the entry off and says so
(`Removed the Tailscale entry an earlier azazel remote left on port 8443.`). When the entry is gone or points
elsewhere now, only the marker is deleted. An entry without a marker is never touched, so your own
`tailscale serve` settings are safe, even ones that point at a port nothing listens on.

azazel never installs Tailscale. When it is missing or not signed in, the run says what to do: install it from
<https://tailscale.com/download>, sign in with `tailscale up`, and install the app on the phone. Turn on MagicDNS
and HTTPS certificates in the Tailscale admin console if the machine has no name.

## Install and push notifications

The page has a web manifest and a service worker (`/sw.js`), so a phone can install it to the home screen. The
worker caches nothing. In Settings, Notifications, **Push notifications** reaches a device whose page is closed.
The server pings the device when a session starts waiting for you (an approval or a question), fails, or
finishes a run, the same rule as the attention inbox. The push carries no text, only the fixed line "A session
needs you", so no session name or message reaches the push service; the worker stays quiet while a tab of the
page is visible. Tapping it opens the page; push links are never view links. The VAPID key is made once and kept in
`web-push-key` in the home folder (`serve/` for `azazel serve`), for the owner alone on Unix. Subscriptions are held in
memory per device and go when it signs out, is revoked or the server restarts (open Settings to subscribe again).

## The HTTP and WebSocket API

This section is the contract between the server (`crates/azazel-remote`) and the web page (`web/`). Everything the
page does goes through the routes below.

### Conventions

- The server listens on `127.0.0.1:7420` by default. The port is fixed because an installed page belongs to its
  origin, port included. When it is taken, the server tries 7421 to 7429 and reports the one it took.
- Request and response bodies are JSON (`Content-Type: application/json`) unless a route says otherwise.
- An error is a status code with the body `{"error": "<what happened and what to do>"}`.
- `POST` and `PUT` requests need the header `X-Azazel: 1`. A plain HTML form cannot send it, which closes the door on
  cross-site posts.
- **Authentication.** Every `/api/` route except `POST /api/pair` needs a signed-in device: the cookie
  `azazel_device` (what a browser has after pairing) or the header `Authorization: Bearer <device token>` (scripts
  and tests). Without one the answer is `401`.
- **Host check.** The `Host` header must name the server: `127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>`,
  the host of the tunnel, or the host of `remote.public_url`. Anything else gets `421`. This stops DNS rebinding.
- **Origin check.** A request that has an `Origin` header must carry one of the allowed origins (the same addresses
  as above, with the scheme the server uses); otherwise `403`. A request signed in by cookie must have an `Origin`;
  a request with a Bearer token may leave it out.
- Answers on `/api/` carry `Cache-Control: no-store`. Every answer carries `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, and a `Content-Security-Policy` of
  `default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'`.
  A page must therefore have no inline scripts.
- Limits: a request body is at most 64 KiB; a WebSocket message at most 12 MiB.

### Routes

| Route | Needs | What it does |
|---|---|---|
| `GET /` and any other path that is not `/api/…` | nothing | The web page. A path that is not a built file answers with `index.html`, so the page can route by itself. Brotli is used when the browser accepts it, else gzip, else the page is sent uncompressed; compressed answers carry `Vary: Accept-Encoding`. |
| `POST /api/pair` | the pairing secret | Turns a pairing secret into a signed-in device. |
| `GET /api/me` | a device | Who this device is and what it may do. |
| `GET /api/sessions` | a device | The sessions this server can reach. |
| `POST /api/sessions` | a control device | Starts a session in a folder. |
| `POST /api/sessions/{id}/resume` | a control device | Starts a `lost` session again from its saved session, with the limits of starting one; answers `{"id": "<new id>"}`. Another state is `400`. |
| `POST /api/folders` | a control device | The folders a session may be started in, or those inside one. |
| `POST /api/links` | a control device | Makes a new pairing link. |
| `POST /api/logout` | a device | Signs this device out. |
| `GET /api/push` | a device | The key the page subscribes to push with (`key`) and whether this device is subscribed (`subscribed`). `404` when the server keeps no push key. |
| `POST /api/push` | a device | Keeps the push endpoint of this device, `{"endpoint": "https://…"}`: one per device, and only an https address of a named host (no IP address, no `.local`). Needs `X-Azazel: 1`. |
| `DELETE /api/push` | a device | Forgets this device's push subscription. |
| `GET /api/devices` | a control device | The paired devices, without their tokens. |
| `DELETE /api/devices` | a control device | Signs every device out and voids every link. |
| `POST /api/search` | a control device | Finds the messages of the saved sessions that contain the words: `{"query": "<words>"}`, answer `{"hits": [...]}` (at most 50, newest session first). Only sessions a browser may continue are searched, the same filter as `POST /api/history`. It needs no running session. |
| `POST /api/transcribe` | a control device | The body is a WAV recording (at most 10 MB, no longer than `[voice] max_secs`); answers `{"text"}` from the speech-to-text of [voice](voice.md). Needs the `X-Azazel: 1` header. `501` when none is set up. The page records with the microphone, converts to 16 kHz WAV and puts the text in the input for you to edit; it never sends it. A failed transcription keeps the recording for a retry. |
| `POST /api/uploads?session=<id>&name=<file name>` | a control device | Saves the body (a file, at most 25 MB) as `.azazel/uploads/<name>` in the session's folder and answers `{"path", "name", "size"}`. The name is cleaned to one plain file name (no folders, no `<>:"|?*`, no Windows device names, 100 characters), a name already taken gets ` (2)`, ` (3)`, and nothing is ever replaced. Needs the `X-Azazel: 1` header. The page shrinks phone photos to 1568 px on the long side before sending them. The first upload creates `.azazel/uploads/` with a `.gitignore` holding `*`, so git does not pick the files up (your own `.gitignore` is not touched). Nothing in that folder is read as configuration, rules, skills, commands or agents: an uploaded `AGENTS.md` or `config.toml` has no effect. |
| `GET /api/keys` | a device | The key bindings the person changed on the page: action id to key (`mod+k`; empty is no key). |
| `PUT /api/keys` | a control device | Changes some of them, one entry at a time: `{"keys": {"new-chat": "mod+j", "stop": "", "sidebar": null}}` sets, unbinds or restores the default. Only keys the page can record are accepted; at most 20 entries. Answers with all of them. They are kept in `web-keys.json` in the home folder. |
| `GET /api/machines`, `POST /api/machines/code`, `DELETE /api/machines/{id}`, `GET /api/folders?machine=<id>[&path=<folder>]` | a control device, `remote.full_access` | Connected PCs: the list (never tokens), a one-time pairing code, revoking a machine, and the folders a machine shares. Changes need `X-Azazel: 1`. See [Connecting your PCs](hosted.md#connecting-your-pcs). |
| `POST /api/machines/pair` `{"code","name","os"}` | none; guessing is limited per address | `azazel connect` trades a code for its machine token. |
| `GET /api/machines/ws` | `Authorization: Bearer <machine token>`, no cookie | The connector's WebSocket; tool calls go down it. |
| `/api/providers…` | a control device, `remote.full_access` | Model providers: list, API key, forget, browser sign-in, device-code sign-in and its status. See [Signing in on a server](models-and-logins.md#signing-in-on-a-server). |
| `GET /api/projects`, `POST /api/projects/clone` `{"repo": "owner/repo"}`, `POST /api/projects/mkdir` `{"name"}` | a control device, `remote.full_access` | The workspaces' folders as projects, cloning from GitHub and new folders (`azazel serve`). See [GitHub and Projects](hosted.md#github). |
| `GET /api/projects/{id}/git/{status,diff,branches}`, `POST …/git/{stage,unstage,commit,branch,switch,fetch,pull,push,pr}` | a control device, `remote.full_access` | The Git panel's operations in one project; paths stay inside the project. Every POST, PUT and DELETE needs `X-Azazel: 1`. |
| `GET /api/github`, `PUT /api/github/token`, `DELETE /api/github`, `GET /api/github/repos?query=` | a control device, `remote.full_access` | GitHub sign-in with a token (never echoed) and the repository list (cached 60 s). |
| `GET /api/projects/{id}/files?path=`, `GET /api/projects/{id}/file?path=` | a control device, `remote.full_access` | One folder of a project (at most 1,000 entries) or one text file (at most 1 MiB, not binary), read-only and confined to the project. |
| `GET /api/projects/{id}/terminal?rows=&cols=&shell=` | a control device, `remote.full_access` | A WebSocket carrying a shell in the project's folder; replays the last 256 KiB on reconnect (see [The Terminal pane](#the-terminal-pane)). |
| `GET /api/ws/{id}` | a device | Upgrades to a WebSocket on one session. |
| `GET /api/term/{id}?rows=&cols=&shell=` | a control device, `remote.full_access` | Upgrades to a WebSocket carrying a shell in the session's folder (see [The Terminal pane](#the-terminal-pane)). |
| `POST /api/preview` | a control device, `remote.full_access` | `{"port": 5173}` answers `{"url": "/preview/5173/<cap>/"}` (see [Previews](#previews)). Needs `X-Azazel: 1`. |
| `/preview/{port}/{cap}/...` | the cap in the path | Passes any method and WebSocket upgrades to that port of this machine's localhost. |

`azazel serve` ([hosted](hosted.md)) has an account instead of pairing links, and the routes below. On it
`/api/pair`, `/api/links` and `/api/devices` answer `404`, and `/api/account/…`, `/api/login` and `/api/setup`
answer `404` on `azazel remote`.

| Route | Needs | What it does |
|---|---|---|
| `GET /health` | nothing | `{"ok": true, "version": …}`, for a container health check; only with an account (`azazel serve`), `404` on `azazel remote`. |
| `GET /api/setup` | nothing | `{"accounts": true, "exists": <whether an account exists>, "version": …}`. |
| `POST /api/login` | nothing | Body `{"user", "password", "totp"? or "recovery"?, "bearer"?}`. Sets the cookie `azazel_session` (`HttpOnly; SameSite=Strict`, `Secure` over https); with `"bearer": true` answers with a `token` instead. A wrong user and a wrong password get the same `401`; `401` with `needs_totp` asks for the code; `409` means there is no account yet; `429` carries `Retry-After`. |
| `GET /api/account` | a session | The user name, this session's id, and whether two-step sign-in is on. |
| `POST /api/account/password` | a session | Body `{"old", "new"}`; the new password has 12 to 256 characters. Every session is signed out, the caller's too, and the answer (`200`) signs the caller in again: a new cookie, or a new `token` in the body when the request came with a bearer token. The old password counts against the sign-in limits of the address (`429` with `Retry-After`). |
| `POST /api/account/totp` | a session | Body `{"password"}`; starts two-step sign-in and answers `secret`, `uri` and `qr` (the QR modules); `403` for a wrong password, `409` when it is on. See [two-step sign-in](hosted.md#two-step-sign-in). |
| `POST /api/account/totp/confirm` | a session | Body `{"code"}`; turns it on and answers the 10 `recovery` codes once. Signs every other session out. |
| `DELETE /api/account/totp` | a session | Body `{"password", "code"}` (a code or a recovery code); turns it off and signs every other session out. |
| `GET /api/account/sessions` | a session | The signed-in sessions (id, created, last used, expires, user agent, address) and the last sign-ins. |
| `DELETE /api/account/sessions/{id}` | a session | Signs one session out; its open sockets close with `4401`. |
| `DELETE /api/account/sessions` | a session | Signs every session out, this one too. |

With an account every request that changes something must carry an `Origin` (unless it sends a Bearer token), and
so must every WebSocket upgrade; a missing one is `403`. Five sign-in attempts a minute per address are allowed,
and ten failures in a row turn that address away for 15 minutes; the account itself is never locked.

An unknown route under `/api/` is `404`, a wrong method `405`.

#### `POST /api/pair`

Request: `{"secret": "<the part of the link after #pair=>", "bearer": false}`. `bearer` is optional.

Answer `200`:
`{"access": "view" | "control", "expires": "<RFC 3339>", "allow_bypass": false, "full_access": false, "can_start": true}`,
with a `Set-Cookie: azazel_device=<token>; HttpOnly; SameSite=Strict; Path=/; Max-Age=<seconds>` (and `Secure` when
the page is served over https). With `"bearer": true` the answer also has `"token"`, and no cookie is set: this is
for programs, which send the token as `Authorization: Bearer`.

The secret works once. The answers: `401` for a secret that is unknown, used or expired, `429` once too many
attempts failed (see [limits](#limits)).

#### `GET /api/me`

When the server's daily check found a newer release, the answer also has `update`: `{"latest": "x.y.z", "container": bool}` (`null` otherwise; never set when `update.check` is off or `AZAZEL_NO_UPDATE_CHECK` is set). The page shows it as a small notice.

Answer `200`:

```json
{
  "access": "control",
  "expires": "2026-11-16T09:30:00Z",
  "allow_bypass": false,
  "full_access": false,
  "view_files": false,
  "terminal": false,
  "can_start": true,
  "transcribe": false,
  "protocol": 1,
  "version": "0.11.0"
}
```

`view_files` tells the page whether a view device may open the Code pane. `terminal` tells it whether this device may open the Terminal pane (a control device on a server with `remote.full_access`).

`transcribe` is true for a control device when speech-to-text is set up (`[voice] stt` or `stt_command`); the page then shows a microphone button.

`allow_bypass` tells the page whether it may offer the `bypass` mode, and `can_start` whether it may start sessions
(a control device of `azazel remote`; not of `/remote`). The page uses them and `access` to hide what the server
would refuse anyway.

#### `GET /api/sessions`

Answer `200`: `{"sessions": [ … ]}`, newest first. Each session:

| Member | Meaning |
|---|---|
| `id` | What goes into `/api/ws/{id}`. |
| `name` | The session's name, or `null`. |
| `kind` | `background` for a background session (`terminal` is for the session of a terminal UI that shares itself). |
| `state` | `working`, `waiting for you`, `idle`, `interrupted` or `lost` (its process is gone and its entry is not, as after a container restart; `POST /api/sessions/{id}/resume` starts it again). |
| `cwd` | The project directory. |
| `cost_usd` | The cost so far, or `null`. |
| `mode` | The permission mode, or `null`. |
| `started` | RFC 3339. |

The page asks again when it needs a fresh list; there is no push.

#### `POST /api/folders`

Request: `{}` for the folders to start in, or `{"under": "<folder>"}` for the folders inside one.

Answer `200`:

| Member | Meaning |
|---|---|
| `at` | The folder looked into, or `null`. |
| `parent` | Its parent, when that may be looked into too; else `null`. |
| `folders` | Each with `path`, `name` (the path with `~` for the home directory), `kind` (`project`, `root` for one of `remote.folders`, `dir` for one inside it or anywhere), `trusted` and `startable`. |
| `anywhere` | Whether any folder may be named (`remote.allow_bypass`). |

A folder that may not be looked into is `403`, one that does not exist `400`. A view device gets `403`.

#### `POST /api/sessions` (start)

Request: `{"cwd": "<folder>", "prompt": "…", "mode": "auto", "request_id": "…", "trust": false}`. Only `cwd` is
needed; `~` is the home directory. Without `prompt` the session waits for a message. `mode` is the configured one
when left out, and `bypass` is refused unless `remote.allow_bypass` is set. The same `request_id` sent again starts
nothing and answers with the session the first request started. `trust: true` is for `azazel serve`, where nobody
is at a terminal to be asked: it confirms a folder whose project is not trusted, for that session only. Without it
such a folder is answered `409` with `needs_trust: true` and an `error` that says why; start again with
`trust: true` to go on. `azazel remote` ignores it and asks at its terminal.

Answer `200`: `{"id": "<session id>"}`, which goes into `/api/ws/{id}`. The answer waits while the terminal is
asked about a folder that is not trusted (see
[starting a session from the browser](#starting-a-session-from-the-browser)). A folder that does not exist or a
`cwd` that is not a whole path is `400`; a folder outside those allowed, a refusal at the terminal, a view device
or a refused mode `403`; more than 10 starts a minute from one device `429`; a session that could not start `500`.
Each says why in `error`.

#### `POST /api/sessions` with `resume` (continue)

Request: `{"resume": "<session id>", "prompt": "…", "mode": "auto", "request_id": "…"}`, with an `id` from
`/api/history` (the start of one, 8 characters or more, is enough when only one listed session has it). `cwd` is
not needed: the session works in its own folder. A session outside the folders a browser may look into, that the
server did not start, is answered as an id that does not exist, whether or not a background session has it open.
The mode is the one asked for or the configured one, never one the earlier session was left in. The answer is
`{"id": "<session id>"}` of the new background session, or of the one that has the earlier session open already;
two requests for the same session at once start one. An id that matches no session, no allowed session or several
is `400`. A path is never accepted. The other answers are those of a start.

#### `POST /api/history`

Request: `{}` for the earlier sessions, most recently used first (at most 100), or `{"query": "<words>"}` for those
whose name, folder or conversation mention the words.

Answer `200`: `{"sessions": [...]}`, each with `id`, `name`, `cwd`, `created`, `updated` (RFC 3339),
`first_prompt`, `messages` and `running` (the id of the background session that has it open, or `null`). Only
sessions in folders a browser may look into, and those this server started, are listed; `name` and `first_prompt`
have secrets hidden when `remote.redact` is on. A view device gets `403`.

#### `POST /api/links`

Request: `{"access": "view" | "control"}`. A view device gets `403`: a link is a new device with a new end, so it
could renew its own access with one.

Answer `200`: `{"url": "<origin>/#pair=<secret>", "access": "view", "expires": "<RFC 3339>"}`. The link works once
and for `remote.link_minutes`. The page shows it as text and as a QR code.

#### `POST /api/logout`

Signs this device out and clears the cookie. Answer `204`. Its WebSockets close with `4401`.

#### Keys, the palette and the keyboard

`Ctrl+K` (`⌘K` on a Mac) opens the command palette: sessions, and every action of the page (new chat, settings,
panes, the server's `/` commands). `Ctrl+1` to `Ctrl+9` jump to the session in that place of the sidebar. Settings →
Keyboard shortcuts lists every key; a control device can record another one, remove it or put the default back,
and the choice is kept on the server (`/api/keys`), so every browser has it. Recording a key another action has
asks first and unbinds the other action.

#### `GET /api/devices`

Lists the devices that are signed in, the one paired first at the top. A view device gets `403`.

Answer `200`:
`{"devices": [{"id": "<short label>", "access": "view" | "control", "paired": "<RFC 3339>", "expires": "<RFC 3339>", "current": true}]}`.
`id` is the first characters of a hash of the token, only a name for the row; no token or pairing secret is ever
returned. `current` is true for the device that asked.

#### `DELETE /api/devices`

Signs every device out, this one too, and voids every pairing link that was not used: what `r` does in the terminal
where `azazel remote` runs. It needs the header `X-Azazel: 1` and, as with other changes, an `Origin` when the
cookie signs the request in. A view device gets `403`. Answer `204` and clears the cookie. Every WebSocket closes
with `4401`.

### The WebSocket

`GET /api/ws/{id}` with the usual upgrade headers (`Upgrade: websocket`, `Sec-WebSocket-Version: 13`, a key). A
request with a wrong `Host` or `Origin` gets the plain HTTP answer (`421`, `403`) and no upgrade. Everything else
is accepted and, when it fails, closed with a code, because a browser cannot read the status of a refused upgrade:
no device is `4401`, an unknown session `4404`, too many sockets `4409`.

Opening the socket of an `interrupted` session (its process died in the middle of a run) starts it again, which
only a control device does, within the limit of starts; a view device is closed with `4403`.

Once upgraded:

1. The server sends the session's `hello` frame as the first message.
2. The client sends `attach` (see [rpc.md](rpc.md#background-sessions)); until then the session
   refuses everything else. The answer, the snapshot and the replay of what the client missed arrive as ordinary
   frames.
3. After that the socket carries commands in one direction and frames (responses, events, requests) in the
   other, as the RPC protocol defines them.

Each message is one JSON object in a text message. A binary message closes the socket with `1003`. A command the
device's access does not allow is not forwarded: the server sends a `response` with the command's `id` and
`"success": false` and an `error`. A message that is not a command gets the same, with `"id": null`. A client that
sends more than 20 commands a second (a burst of 40 is fine) gets the same error for the surplus.

A frame carries `"at"`, the position in the session's log. A client that was cut off attaches again with
`"since": <the last at it saw>` and gets only what it missed.

**Close codes**

| Code | Meaning | What the page does |
|---|---|---|
| `1000` | The session ended. | Shows the session as ended; goes back to the list. |
| `1003` | A binary message was sent. | A bug of the client. |
| `1009` | A message was longer than 12 MiB. | Tells the user to send less. |
| `4401` | Not signed in, or the device was revoked, signed out or has expired. | Shows the pairing screen. Does not retry. |
| `4403` | A view device opened an `interrupted` session, which only a control device starts again. | Says so. Does not retry. |
| `4404` | No session has this id (it may have ended). | Goes back to the list. |
| `4408` | The client fell behind: 4096 frames were waiting to be sent. | Reconnects at once and attaches with `since`. |
| `4409` | Too many connections: 4 per device, 16 in all. | Waits, then retries with backoff. |
| `4410` | The client did not answer a ping: the server pings every 25 seconds and closes a socket that shows no sign of life 20 seconds later. | Reconnects with backoff and attaches with `since`. |

### Pairing

1. Whoever runs the server asks for a link (the command prints one at start, and `l` for control or `v` for view
   makes another). It is `<origin>/#pair=<secret>`: 32 random bytes in base64url, valid once and for
   `remote.link_minutes` (15). The secret is in the fragment so that it never reaches a server log, a proxy or a
   `Referer`.
2. The person opens the link. The page reads the secret from `location.hash`, removes it with
   `history.replaceState`, and sends it to `POST /api/pair`.
3. The server answers with the device cookie. The device stays signed in for `remote.device_hours` (24). The
   server keeps only a hash of the token, in memory: ending the server signs every device out.
4. From then on the cookie authorises `GET /api/…` and the WebSocket. A device with control access can make more
   links with `POST /api/links`.

Ten failed pairing attempts in a row void every open link; a new one has to be made.

### Limits

| What | Limit |
|---|---|
| Failed pairings | 5 a minute per address (an IPv6 client counts as its /64), 20 a minute in all; after 10 in a row every link is void |
| Wrong machine codes | 5 a minute per address, 6000 a minute in all, so that strangers cannot keep you from pairing a PC |
| WebSockets | 4 per device, 16 in all |
| Commands | 20 a second per connection, burst 40 |
| Message size | 12 MiB |
| Outbound queue | 4096 frames, then the socket is closed with `4408` |
| Sessions started | 10 a minute per device |
| Silence | A ping every 25 seconds; a socket that shows no sign of life 20 seconds later is closed with `4410` |
| Browser hold | 10 minutes without input, then the browser goes back to the agents |

### What each access level may send

The server checks every command before it reaches the session; this is the policy. The commands are those of
[rpc.md](rpc.md).

| Access | Commands it may send |
|---|---|
| **view** | `attach`, `ping`, `get_state`, `get_messages`, `get_agent_messages`, `get_tool_output`, `get_tree`, `get_usage`, `get_theme`, `get_context`, `get_cost`, `list_models`, `list_roles`, `list_commands`, and with `remote.view_browser` also `browser_watch`, and with `remote.view_files` also `list_tree`, `read_file`, `find_files`, `search_text`, `session_diff`, `git_status`, `git_log` and `git_show`. Frames arrive as for any client; a view client shows requests as "waiting for an answer" and cannot answer them. |
| **control** | Everything, except the commands in the next table. |

A control device may send `handoff` (and the page's `/handoff`), which asks the model for a brief and switches the
page to the new session; a view device may not. `get_state` carries the prompt cache's clock, which the status bar
shows.

Without `remote.full_access` a control device may not send:

| Command | Why |
|---|---|
| `shell` | Running commands on this machine from a phone is not offered. |
| `export` with a `path` | It would write a file on this machine. |
| `resume_session` with a `path` | It would read a file on this machine. |
| `set_role` with `save` other than `session` | It would change the config files. |
| `save_preset`, `save_profile` | It would change the config files. |
| `set_mode` to `bypass` | Refused unless `remote.allow_bypass` is set. |
| `run_command` of a command outside the list a browser may run | See the list below the table. |
| `run_command` of `/preset` with anything but a name | `/preset <name>` (letters, digits, `-`, `_`, `.`) is fine; `/preset save ...` would change the config files. |
| `run_command` of `/mcp` with anything but no arguments, `list` or `reconnect <server>` | An allowlist, so `enable`, `disable`, `approve`, `reject`, `login` and `logout` are refused, and so is any argument with a quote or a character other than letters, digits, `-`, `_` and `.` (the command strips quotes, so `"approve" srv` is `approve srv`). |
| `run_command` of `/memory` or `/media` with arguments | `/memory` and `/memory list` and a bare `/media` are fine; `/memory forget` and `/memory auto` change what is stored, and `/media` takes no arguments. |
| `set_setting` with a `scope` other than `session`, or for a trust-gated key or the `remote` table | It would change the config files or what agents may do. `session` scope changes a live setting for this session only. A missing `scope` is `session`. |
| `trust_project`, `add_dir`, `forget_approvals` | They change what the machine trusts and what agents may reach. |
| `login_begin`, `login_finish` | They sign in to a provider, and a new sign-in replaces the stored one that every session on the machine runs on. `get_logins` (who is signed in, without the tokens) is open to every control link. |

What a browser may run with `run_command`:

- The reports (`cost`, `context`, `session`, `tools`, `todo`, `rules`, `doctor`, `usage`, `memory`, `agents`, ...),
  the commands of the built-in extensions that act on the session itself, `skill:<name>` and
  `mcp:<server>:<prompt>`.
- Never the commands that reach the machine: `login`, `logout`, `settings`, `trust`, `add-dir`, `hooks`,
  `forget-approvals`, `reload`, `bg` and the like.
- A project's own custom commands and the commands of Luau scripts only with `remote.allow_bypass`, whatever their
  name. The session knows where each command comes from (`source` in `list_commands`: `builtin`, `skill`, `mcp`,
  `custom` or `script`) and refuses a `custom` or `script` command for a browser that may not run it. So a project
  command named like `/memory` or `/mcp` does not pass for the built-in one.
- The prefixes `skill:` and `mcp:` belong to skills and MCP prompts; a custom command or a script cannot take them.

With `remote.full_access` none of the refusals above applies to a control link (a command with no name is still no
command), and the menu of `list_commands` is not filtered. A view link stays view-only. See
[full access](#full-access).

The server has no route that reads or writes files, so a browser cannot read `auth.json`, credentials or
configuration (it lists the names of folders, only where it may
[start a session](#starting-a-session-from-the-browser)), cannot sign in or out of a provider and cannot change
what is trusted. The server never approves anything on its own.

When several clients are attached, the first answer to an approval or a question wins: the others get
`request_closed`, and a second answer is refused.

## Watching the agent's browser

The Browser pane of the page shows the tab the agents' browser is on, live, and lets you take over.

- **Who may.** Watching needs a control link by default: the picture is pixels, and `remote.redact` only hides
  secrets in text. With `[remote] view_browser = true` a view link may watch too.
  Taking over, clicking, typing, navigating, **Open** and **Sign in** always need a control link, and none of them
  needs `remote.full_access`.
- **What a device is told.** A view link is sent nothing of the browser, neither pictures nor the address and title
  of the page, unless `remote.view_browser` is on; the server drops those frames even if the session sends them.
  - A device is told of the browser only after its first browser command (`browser_watch`, `browser_take`, ...).
    Until then it gets no `browser_state`.
  - With `remote.redact` on, secrets such as tokens are hidden in the address and the title. The pictures are
    pixels and are not redacted.
- **The size of the page.** The picture fills the Browser pane, in width and in height. A control device tells the
  host how much room its picture has (`browser_watch` with `width` and `height`, in CSS pixels), and while it
  watches the agents' page is laid out for that shape: at that size when both sides are between 320 and 1920
  pixels, otherwise at the nearest size of the same shape. So in a tall, narrow pane the page is laid out tall and
  narrow, as on a phone.
  - The device that has taken the browser over decides; when nobody has, the control device that said its size
    last.
  - While a device watches, the agent's own screenshots and snapshots are of the page at that size; when the last
    device stops watching, the page has its own size again.
  - A tab the agent sized itself with the browser tool's `resize` keeps that size, and is shown with bars beside
    it.
  - A view link never sets the size (a `browser_watch` with a size is refused from one): it sees the page at the
    size it has.
- **Bandwidth.** Frames are produced only while at least one device watches, and stop when the last one leaves or
  disconnects. They are JPEGs, scaled to fit `[browser] live_max_width` (and one and a half times that in height),
  at most `live_fps` a second and at `live_quality`; a typical frame is 40 to 150 KB.
  A device that reads slowly is sent fewer frames and is never closed for it. Frames are not logged or replayed.
- **Take over and hand back.** While you hold the browser, the agents' next browser action waits (other tools keep
  running) and only your clicks, keys, scrolls and addresses reach the page; Back, Forward and Reload stand beside
  the address field.
  - Only one device holds it at a time. Another control device may take it from the holder with a forced
    take-over, and the old holder's next input is refused with `take the browser over first`.
  - Taking over is refused until the agent has opened a page (`no browser is running; the agent has not opened a
    page yet`).
  - It is released when you hand back, when you disconnect, when the session ends, or when you give no input for
    10 minutes: the agent's next browser result then says so (`gave no input for 10 minutes, so the browser came
    back to you`).
  - When you hand back, the agent's next browser result starts with a note of what you did (addresses visited,
    clicks, scrolls, fields typed into, never the text) and its next snapshot is whole.
- **Open.** While no browser runs, a control device has an **Open** button in the pane. It starts the agents'
  browser on a blank page (`browser_open`), with or without a window as `[browser] headless` says, and the pane
  shows it as **Blank page**.
  You can then take over and go to an address before the agent has opened anything. A view link has no such
  button, and the command is refused from one.
- **Tabs.** A strip over the picture lists the browser's open tabs (title, else host) and follows the agent's
  own tab switches live. A control device can switch to a tab, close it (**x**) or open a new one (**+**, on a
  blank page; `browser_tab`); the agents' next action then acts on the tab shown. These are refused while another
  device holds the browser, and a view link only sees the strip. The strip scrolls sideways when the tabs do not fit.
- **Sign in.** Shows the agents' own browser profile in a visible window on the computer that runs azazel, so you
  can sign in to sites; see [signing in](web-and-browser.md#signing-in). The window stays until the session ends.
  When the agent had opened no page yet, the browser starts on a blank page, as with **Open**.

## Several tabs

Tabs of the page in one browser talk to each other through a `BroadcastChannel`. Signing in or out in one tab signs the others in or out. The text typed and not sent in a session is kept in `localStorage` (not `sessionStorage`, so that a second tab, or a tab opened after a crash, finds it) and shows in every open tab of that session as it is typed; sending clears it everywhere. One tab owns attention (notifications and sounds), chosen with a Web Lock that the browser hands to the next tab when the owner closes. A browser without these APIs treats every tab as alone.

## Previews

`/preview/{port}/{cap}/...` shows a dev server the agent started on the computer running `azazel remote` (a Vite app on 5173, say), including its WebSocket for hot reload. The Preview button of the session header asks for a port, gets a link from `POST /api/preview` and opens it in a new tab.

- **Who may.** The terminal's rule: only a control link, and only with `remote.full_access` on (a previewed page reaches whatever the host's localhost does). A view link gets `403`, an unsigned request `401`. No separate setting exists.
- **The cap.** The link carries an unguessable token bound to your device and that port. It lasts an hour (or until the device signs out, is revoked or expires, or the server stops) and is the only credential under `/preview/`: the sign-in cookie and bearer tokens are ignored there and no cookie is ever set, so another website cannot use your sign-in against a preview. A cap for another port, an unknown or expired one is refused (`403`, `401`).
- **Where to.** Only `127.0.0.1`, then `::1`, on the port in the path (digits, 1 to 65535, not the server's own). The host never comes from the request. Nothing listening gives `502`.
- **Paths.** The previewed server sees `/{path}?{query}` without the `/preview/{port}/{cap}` prefix, so its logs never hold the cap. Relative paths work (`vite --base ./`); root-relative links in its pages do not, but a root-relative `Location` header is rewritten to `/preview/{port}/{cap}/x`.
- **Headers.** The server gets only content, caching, `Accept*`, `User-Agent`, `Range` and WebSocket handshake headers: no `Cookie`, `Authorization`, `X-Azazel`, `Origin`, `Forwarded` or `X-Forwarded-*`. Back come only `Content-*`, caching, `Location`, `Vary` and the handshake; `Set-Cookie`, `Clear-Site-Data`, `Service-Worker-Allowed` and the like are dropped.
- **Isolation.** Every answer has `Content-Security-Policy: sandbox allow-scripts allow-forms allow-popups` (no `allow-same-origin`: the page runs in an opaque origin and cannot read this page's storage or call its API), `X-Frame-Options: DENY` and `Access-Control-Allow-Origin: *` without credentials, so module scripts and `fetch` work. A request that this server's own page makes for a script, style or worker of a preview is refused.
- **The page can read its own link.** Script in a previewed page sees the address it was loaded from, cap included, and can send it elsewhere; whoever has it reaches that port through this server until the cap expires (an hour, or sooner as above). Preview only pages whose code you trust with that; signing the device out ends its links.
- **Limits.** Bodies stream both ways, up to 64 MiB in and 256 MiB out; 5 s to connect, 30 s to the answer's headers (event streams may run on); 16 connections per device and 64 in all. A WebSocket closes when the device signs out, the cap expires, the server stops or it is idle for 10 minutes.

## The Terminal pane

The Terminal pane is a shell on the computer running `azazel remote`, in the session's folder, drawn with xterm.js
(loaded only when the pane is first opened). Below the screen a row of keys sends Esc, Tab, Ctrl (for the next key),
and the arrows, for phones; Copy and Paste use the clipboard, and Ctrl/Cmd+Shift+C copies the selection. The
shortcut ``Ctrl+` `` (action `tab-terminal`) opens it.

- **Who may.** Only a control link, and only when the server has `remote.full_access` on: the same rule as the
  `shell` command. A view link, or a server without full access, is refused with `403` before the upgrade (and
  the page shows no Terminal button).
- **Route.** `GET /api/term/{session}?rows=&cols=` is a WebSocket of its own, with the same `Origin`, `Host` and
  sign-in checks as `/api/ws/{id}`. Output and input are binary messages; text messages are JSON: the server sends
  `ready` and `reset` (`rows`, `cols`) and `exit`; the page sends `resize` (`rows`, `cols`) and `close`.
  Close codes: `1000` the shell ended, `1009` a message was too large, `4401` signed out or the sign-in expired
  (the page stops retrying and asks you to sign in again), `4403` not allowed, `4404` no such session, `4409`
  too many connections, `4429` too many terminals or too much input (for a limit of connections or terminals the
  page says the limit is reached and does not retry), `4500` the shell could not start. A dropped network connection is retried.
- **Shells.** The pane has tabs titled Shell 1 to Shell 3; **+** opens another and the close button ends the one shown. `shell` is an id of 1 to 8 letters, digits, `-` or `_` (the page uses none for Shell 1 and `s2`, `s3` for the others); another id is refused with `400`. Each shell has its own output, replay and 10-minute timer, and belongs to the device that opened it: another device naming the same id gets a shell of its own.
- **Reconnect.** The shell belongs to one device, one session and one shell id and survives the socket. The server keeps the
  last 256 KiB of its output, restarted from the redrawn screen at each resize, and replays it on reconnect so the
  screen is drawn again at the shell's width. A shell with no page attached for 10 minutes is ended.
- **Limits.** 3 shells per device (a fourth is closed with `4429` and "this device already has 3 shells open"), 8 per server (shells on a connected PC do not count; the PC has its own cap); 200 messages a second from the page, every frame counted, the
  `resize` and `close` text frames as well as input (64 KiB each; a larger one closes the socket with `1009`); a
  page that reads too slowly is sent the screen again instead of the output it missed.
- **Ends.** The shell ends when the device's sign-in expires, when it signs out or is revoked, when the session
  ends, when the server stops, when you press Close shell or leave the shell with `exit` (the page then says
  "The shell ended" and offers New shell), and after 10 minutes with no page attached. Only the shell is ended:
  a process it started and detached from it (`nohup`, `setsid`, a daemon) keeps running after sign-out.
- **What it can see.** It is a normal shell with the environment of the `azazel remote` process, plus
  `TERM=xterm-256color`: everything that process has, provider API keys in its environment included, and every file your
  user can read. Treat a control link with full access as a login on this machine.
- **Record.** Settings → Devices shows, for each device, when it last opened a terminal and how many it has
  opened since the server started (`terminal_opened` and `terminals_opened` in `GET /api/devices`); the count
  stays after the device signs out. Every open, attach and close is also written, with the client's address, to
  `<home>/logs/azazel.log`, and the terminal of `azazel remote` prints a notice when a shell opens. A server with
  accounts (`azazel serve`) has no devices page, so there the log is the only record.
- **Transcript log.** The server writes no transcript of a browser shell's output. Builds before this one kept one under `<home>/remote-terminals`; delete that folder if it exists.

## The Code pane

The Code pane of the page shows what the session changed (**Changes**, each file with its diff) and the files of the
session's folder, one level at a time, in a viewer. On a control link a text file can also be edited and saved.

- **Changes** shows the branch with its ahead and behind counts, and the changed files as a tree. Each file is
  staged, partly staged, unstaged, new or in conflict, with its +/- lines, and a folder shows the strongest state
  of the files below it. A file's patch loads when you expand it; the list shows 200 rows and then 300 more.
- **History** lists the commits with a lane graph, and a commit opens its files and their diffs.

On a control link Changes also writes: Stage and Unstage per file or folder, Discard (a dialog names the files; it
cannot be undone and is off while the agent works), and a commit box that commits what is staged, with an amend
option. These send `git_stage`, `git_unstage`, `git_discard` and `git_commit` with `confirm: true` after the
dialog or button press; Commit runs the repository's own hooks and signing, and stage and discard run its clean and smudge filters, as git does in a terminal; a control link can already prompt the agent, so it is trusted with this. They never push, and view links never see them, even with `view_files`.

**Editing.** On a control link, a UTF-8 text file of up to 4 MB has an **Edit** button. Save (or `Ctrl+S`, `Cmd+S` on a Mac) writes the file with `write_file`; the write is refused when the file changed on disk since you opened it. When the agent or something else changes the open file, a banner offers **Reload**, **Keep mine** (the next save replaces what is on disk) and **Compare**. Edit is not offered, and the page says why, when some lines are hidden as secrets (see Redaction below): saving would write the mask over them. A file with mixed line endings is not edited. Leaving a file with unsaved edits (Back, quick open, a search hit, the Changes list, closing the sheet, another session or closing the tab) asks first. A rewind restores files from checkpoints taken at prompts, so it cannot undo an edit made on the page between two prompts.

**Uploads.** The composer has an upload button (the paperclip). It sends files of up to 25 MB, with progress and a cancel button, and puts an `@` mention of the saved path in the message. Phone photos are shrunk to 1568 px first; a picture the browser cannot decode is sent as it is, and a PNG stays a PNG. A larger file is refused before it is sent.

Everything else here is read-only. It reads through `list_tree`, `read_file`, `find_files`, `search_text`, `session_diff`, `git_status`, `git_log` and
`git_show` (see [rpc.md](rpc.md)).

- **Who may.** A control link. A view link may too with `[remote] view_files = true`; it is off by default because
  the files are source code. Under `azazel serve` the signed-in account is the owner.
- **Redaction.** With `remote.redact` on, secrets are hidden in the text `read_file` returns, so its `len` and
  `sha256` describe the file on disk, not that text.
- **What is refused,** in every mode, `bypass` included: a path outside the session's folder (`..`, an absolute,
  drive-relative or UNC path, a symlink or junction that leaves the folder), secret files (the same list the tools
  use: `.env`, keys, credentials, `permissions.secret_paths`), anything but a regular file, and a file over 100 MB.
  Entries `.gitignore` leaves out are not listed.
- **Editing.** On a control link a text file that is UTF-8, not binary and at most 4 MiB opens with an Edit button.
  Save (the button, or Ctrl/Cmd+S, also in the phone's Code sheet) sends `write_file` with the hash of the file as
  the editor read it. When the agent changed the file meanwhile, nothing is written: a banner says the file changed
  on disk and offers Reload, Keep mine (the next save replaces the disk version) and Compare. The same banner
  appears when the agent writes the open file and you have not edited it.
- **What a rewind can undo.** A page edit is not a checkpoint. The checkpoint of the next prompt already holds the
  edited file, so a rewind goes back to that point, not to before an edit made between prompts. Rewinding to
  before the edit is not possible; copy the text out first if you may want it back.
- **Large files** are read in ranges of at most 1 MiB, so a large log never travels as one frame. A file with a NUL
  in its first 8 KB is shown as binary; invalid UTF-8 is shown with replacement marks.

## Full access

By default a control link cannot reach the machine: it cannot run `shell`, write files through `export` or
`resume_session` with a path, save presets, save a role or a setting to a config file, run `/login`, `/logout`,
`/settings`, `/trust`, `/add-dir`, `/hooks`, `/forget-approvals`, `/reload`, `/bg`, `/preset save`, `/mcp approve`
or any other `/mcp`, `/memory` or `/media` subcommand that changes anything, or send `trust_project`, `add_dir` and
`forget_approvals`, or sign in with `login_begin` and `login_finish`. A browser may run the other commands (reports, `/usage`, `/memory`, `/agents`,
`/preset <name>`, `/mcp reconnect`, skills and MCP prompts), and `set_setting` with `scope: session` for a setting
that is not trust-gated (never the `remote` table). `get_settings`, `get_theme`, `get_context` and `get_cost` are
read-only; the last two and `get_theme` are open to view links. `get_logins` is read-only too, but only for control links.

With `[remote] full_access = true` a control link may send everything the terminal can, including every command
above, the `bypass` mode, project commands, any `set_setting` scope and sessions in any folder. A view link stays
view-only. `azazel remote` prints a warning when it starts with it on, and `/api/me` and `/api/pair` report
`full_access` (and `allow_bypass` as on, since full access allows `bypass`) so the page shows a banner and offers
the mode. `/remote` in the terminal shows the same warning when it starts sharing. Turn it on only on a machine and
with links you trust.

## Quick open and search

In the Code pane, `Ctrl+P` (`Cmd+P` on a Mac) opens a file by part of its name, and the Search view finds text in the
files of the session's folder; a hit opens the file at its line. Both follow the rules of the file commands above:
files that are ignored by git, secret files and `.git` are never found, and a view link needs `remote.view_files`.

The sidebar's Messages search looks through the text of the saved sessions (`POST /api/search`). It works with no session running and finds only the sessions Resume lists. A view link cannot
use it: the route is for control devices, like `list_sessions`, so a view link sees neither the list of sessions
nor what was said in them. It reads the session files on each search, so it slows down as sessions pile up; opening a hit
continues the session in the background, which needs a control device that may start sessions.
