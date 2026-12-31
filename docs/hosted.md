# Hosted: `azazel serve`

`azazel serve` runs the server of [`azazel remote`](remote.md) as a program for a machine nobody sits at: a VPS, a
home server or a container. Instead of single-use pairing links there is one account with a user name and a
password. A signed-in browser is the owner: it may do what the terminal could, including shell commands, files and
the folders under `[serve] workspaces` and the projects sessions have worked in. No other folder of the machine can
be started in; a project there that is not [trusted](remote.md#starting-a-session-from-the-browser) is started only
when the request confirms it with `trust: true`.

A program can sign in with `POST /api/login` ([routes](remote.md#routes)).

```sh
AZAZEL_ADMIN_USER=owner AZAZEL_ADMIN_PASSWORD='a long password' azazel serve   # http://127.0.0.1:7420
docker compose up -d                                                           # or: the container, see below
```

## First sign-in and the security page

Open the server's address in a browser: the page sends you to `/login`. Enter the user name and password you set in
`AZAZEL_ADMIN_USER` and `AZAZEL_ADMIN_PASSWORD` (or `AZAZEL_ADMIN_PASSWORD_FILE`). A wrong user and a wrong
password give the same message. After too many attempts the page says how long to wait. When the account has an
authenticator app, a second step asks for its code. If the server has no account yet, the page says which variables
to set.

A deep link survives sign-in: `/login?next=/s/<id>` returns to that page afterwards. Only a path of this site is
followed; any other `next` is ignored. A request that finds the session ended sends you back to `/login` the same
way.

`/settings/security` (Settings > Account > Open) changes the password (every other session is signed out), lists
the signed-in sessions with the browser and address of each, revokes one or all of them (ending the current one
returns you to `/login`), and shows recent sign-in attempts. Settings > Account has Sign out as well. Pairing links
and the "Open on your phone" button do not exist in this mode.

## Starting it

```sh
AZAZEL_ADMIN_USER=owner AZAZEL_ADMIN_PASSWORD='a long password' azazel serve
```

It prints `listening on http://127.0.0.1:7420` and serves until Ctrl-C or SIGTERM. Background sessions the page
started keep running; `azazel ps` lists them.

| Flag | Does |
|---|---|
| `--bind ADDRESS` | The address to listen on, over `[serve] bind` (`127.0.0.1` by default) |
| `--port N` | The port, over `[serve] port` (7420; 0 lets the system choose) |
| `--insecure-http` | Allow a non-loopback address over plain HTTP |

### Plain HTTP is refused off the loopback

A password must not cross a network in clear text. `azazel serve` refuses to listen on an address other than
127.0.0.1 or ::1 unless one of these is true, and its message names them:

- `[serve] tls_cert` and `tls_key` are set (PEM files): the server speaks HTTPS itself.
- `[serve] public_url` starts with `https://`: a reverse proxy with HTTPS is in front of it. With no certificate of
  its own the server then also needs `[serve] trusted_proxies` (below) and refuses to start without it: otherwise
  every client looks like the proxy, and somebody guessing the password would lock the owner out.
- `--insecure-http` is given, for a network you trust.

Whatever the way, a bind beyond the loopback also needs `[serve] public_url`: the server checks the `Host` and
`Origin` of requests against that name and refuses to start without one. With `public_url` set, it is the only
origin a browser may use; the loopback hosts stay for `/health` and the person at the machine. Leave the port out
of `public_url` when it is 443 (https) or 80 (http), as browsers do. With `tls_cert` and `tls_key` and no
`public_url` on a loopback address, the server accepts the `https://` form of its own address.

### Behind a reverse proxy

Set `public_url` to the address people use and `trusted_proxies` to the address of the proxy. The server believes
`X-Forwarded-For` and `X-Forwarded-Proto` only from those peers, and takes the right-most address in
`X-Forwarded-For` that is not a trusted proxy, so what a client wrote at the front of the list (nginx appends to
it) changes nothing. The sign-in limits count that client.

The server never reads `X-Forwarded-Host`: the host and origin it accepts come from `public_url` alone. These
settings, `bind`, `tls_cert`, `tls_key` and `workspaces` can be set by a trusted project only.

Trust the proxy's single address, not its subnet. The network's gateway is inside the subnet, and Docker's userland
proxy relays an IPv6 visitor to a container as the gateway. Trusting the subnet would make those visitors
"proxies": they would be exempt from the per-client limits and could forge `X-Forwarded-For`.

The setups below pin the proxy to `172.30.0.2` on a network whose `ip_range` keeps other containers away from that
address. For IPv6 visitors to get their own address, give the network `enable_ipv6: true` and an IPv6 subnet, or set
`"userland-proxy": false` in the Docker daemon; otherwise all of them share the gateway's address and its limits.

## Reverse proxies with Docker

Each folder under `deploy/` is a compose project: azazel with no published port on the network `azazel-edge`, the
proxy at `172.30.0.2`, HTTPS from Let's Encrypt, `AZAZEL_SERVE__PUBLIC_URL=https://$AZAZEL_DOMAIN` and
`AZAZEL_SERVE__TRUSTED_PROXIES=["172.30.0.2"]`. Copy `.env.example` to `.env` in the folder, set
`AZAZEL_ADMIN_USER`, `AZAZEL_ADMIN_PASSWORD`, `AZAZEL_DOMAIN` and (Caddy, Traefik) `ACME_EMAIL`, point the domain's
DNS at the machine, and run `docker compose up -d`. Ports 80 and 443 must reach it. Azazel sends HSTS
itself, so leave it off in the proxy.

- **Caddy** (`deploy/caddy`): a 13-line Caddyfile. WebSockets, the `Host` header and the redirect from http need no
  setting; Caddy ignores client `X-Forwarded-*` headers unless told otherwise, so do not set its `trusted_proxies`.
- **Traefik** (`deploy/traefik`): configuration through labels on the `azazel` service. Traefik reads the Docker
  socket (mounted read-only; a socket proxy is safer). The compose file raises the `websecure` read timeout to 300
  seconds as a precaution against cutting quiet WebSockets; the server pings every 25 seconds.
- **Nginx Proxy Manager** (`deploy/nginx-proxy-manager`): the proxy host is made in its admin page, which is bound
  to `127.0.0.1:81`; reach it through an SSH tunnel. Version 2.13 and later have no default login: finish the setup
  wizard at once or set `NPM_ADMIN_EMAIL` and `NPM_ADMIN_PASSWORD`. Turn Websockets Support on, HSTS off, and add
  `proxy_read_timeout 1d;` and `proxy_send_timeout 1d;` under Advanced. The steps are in its README.

## The account

There is one account. It is created at start from `AZAZEL_ADMIN_USER` and `AZAZEL_ADMIN_PASSWORD`, or the first
line of the file named by `AZAZEL_ADMIN_PASSWORD_FILE` (for Docker secrets), only when none exists. Once it does,
changing the variables changes nothing. The password has 12 to 256 characters. Without an account the server does
not start and says which variables to set. Setting both the password and the file is refused.

Prefer `AZAZEL_ADMIN_PASSWORD_FILE`, with a file that the server deletes after it starts or that is mounted
read-only where only the server needs it: an environment variable shows in `docker inspect` and to anything that
can read the process's environment. Do not reuse this password anywhere else.

The three variables are not passed on to the sessions the server starts, so the commands an agent runs do not
inherit them. That is not a wall: a session runs as the server's user, so it can read the files that user can read
(and `/proc/<pid>/environ` of the server on Linux).

The account and its sessions are two files, `account.json` and `sessions.json`, under `<home>/serve/`, readable by
their owner only (on Unix; Windows has no owner-only file mode, so protect the directory with its folder
permissions). The password is stored as argon2id; a session token is stored only as its SHA-256. Every change of
the two files is made under a lock file (`lock`, beside them), so `azazel serve password` or a second server never
loses another process's write.

| Command | Does |
|---|---|
| `azazel serve password` | Reads a new password from the first line of standard input and signs every session out; in a container, `docker exec -i <name> azazel serve password` |
| `azazel serve sessions` | Lists the signed-in sessions |
| `azazel serve sessions --revoke-all` | Signs every session out; a running server notices within a few seconds and closes their sockets |

A session lasts `[serve] session_days` (30, at most 365) after its last use. Use moves the end forward at most once
a day and at least twice in a lifetime, and the server sends the cookie again with the new lifetime. An open socket
follows the new end, but traffic on a socket is not a use: a session that only keeps a socket open ends on
schedule, and the page's requests are what extend it.

Changing the password from the page signs every session out and gives the page that asked a new one;
`azazel serve password` signs all out. The page's password change and session list use the account routes in
[remote](remote.md#routes).

## Two-step sign-in

The security page can ask for a code from an authenticator app as well as the password. Choose "Turn on…", enter
your password, scan the QR code (or type the key), and enter the code the app shows within 10 minutes. The page then
shows 10 recovery codes once; each works once, in place of the app's code (the sign-in page has a "Use a recovery
code" switch), and they cannot be shown again. "Turn off…" asks for the password and a current code or a recovery
code. Turning it on or off signs every other session out, because they signed in under the old rule.

Routes (all need a signed-in session, `X-Azazel: 1` and an `Origin`): `POST /api/account/totp` with `{"password"}`
starts and returns `secret`, `uri` and `qr`; `POST /api/account/totp/confirm` with `{"code"}` turns it on and returns
`recovery`; `DELETE /api/account/totp` with `{"password", "code"}` turns it off. `POST /api/login` takes `totp` or
`recovery`.

How it is kept safe: the secret is stored in `account.json`, which is readable by its owner only on Unix (on Windows
it inherits the folder's permissions, so protect the folder); recovery codes are stored as SHA-256 only and compared
in constant time. A code works once: the step that signed in, or confirmed, is remembered, so a code seen in transit
cannot be replayed (one step of clock drift either way is accepted). Wrong codes and wrong passwords at every step
count against the address like wrong passwords at sign-in, and repeated wrong codes delay codes for the whole
account. A secret that was handed out but not confirmed is kept for 10 minutes and replaced by the next start.
Two-step sign-in covers the account sign-in only.

If you lose both the app and the recovery codes, `azazel serve password` on the machine (`docker exec -i <name>
azazel serve password`) sets a new password and also turns two-step sign-in off.

## Limits on guessing

- 5 sign-in attempts a minute per client address (an IPv6 client counts as its /64). Checking the old password when
  you change it counts against the same limits as a sign-in.
- After 10 failures in a row from one address, that address is turned away for 15 minutes. The account itself is
  never locked, so somebody guessing cannot keep you out.
- At most 64 connections at once from one client address (an IPv6 client counts as its /64, a proxy of yours is not
  counted), and 1024 in all. An open WebSocket counts as a connection.
- A connection whose client does not read what the server wrote is dropped after 30 seconds, so a client that asks
  and never reads cannot hold a place.
- At most 4 passwords are checked at once, whoever asks, so a flood of guesses cannot use up the machine's memory.
- A wrong user name and a wrong password get the same answer, and the password is checked either way.

Every request that changes something must say where it comes from with `Origin` (a program that sends a Bearer
token needs none), and so must every WebSocket upgrade.

## Run it with Docker

Each release publishes the image `ghcr.io/sinnafuls/azazel` for linux/amd64 and linux/arm64, tagged `<version>`,
`<major>.<minor>` and `latest` (a pre-release only gets its version tag). It is made from the release's own Linux
archive, so it holds the binary the archive ships. The repository's `compose.yaml` pulls it; to build the image
yourself, the `Dockerfile` builds the web page and `azazel serve`, on
Debian 12, and runs as an unprivileged user (uid 1000). It has `git`, `gh`, `ssh`, `rg` and `fd`, which agents use;
`--build-arg VARIANT=full` adds Chromium, Python, Node.js and a C toolchain. Everything azazel, git and `gh` keep
is under `/data`, a volume: sessions, sign-ins, the account, `gh` and git settings and the workspaces in
`/data/workspaces`. Nothing secret is in the image: the account comes from the environment when the container
starts.

```sh
cp .env.example .env
# edit .env: AZAZEL_ADMIN_USER, AZAZEL_ADMIN_PASSWORD and AZAZEL_SERVE__PUBLIC_URL
docker compose up -d
docker compose ps
```

`compose.yaml` publishes the page on `127.0.0.1:7420` only, over plain HTTP (it starts
`azazel serve --insecure-http`), so nothing is reachable from other machines until you change it. To serve other
people, put a reverse proxy with HTTPS in front: see [reverse proxies with Docker](#reverse-proxies-with-docker).
Set `AZAZEL_SERVE__PUBLIC_URL` to the `https://` address and `AZAZEL_SERVE__TRUSTED_PROXIES` to the proxy's address
(see [behind a reverse proxy](#behind-a-reverse-proxy)), and remove `--insecure-http`. Without a proxy and without
`--insecure-http`, the container refuses to start and says what is missing.

The image sets `AZAZEL_HOME=/data/azazel`, `AZAZEL_SERVE__BIND=0.0.0.0`,
`AZAZEL_SERVE__WORKSPACES=/data/workspaces` and `AZAZEL_IN_CONTAINER=1`; any `[serve]` key can be set the same way
as `AZAZEL_SERVE__<KEY>`. A health check asks `/health` every 30 seconds (every 2 seconds during the first 10), and
`docker ps` shows `healthy` once the server is up.

The same without compose:

Set `AZAZEL_ADMIN_PASSWORD` in your shell first (`read -rs AZAZEL_ADMIN_PASSWORD; export AZAZEL_ADMIN_PASSWORD`);
`-e` without a value passes it on without putting it in the command line.

```sh
docker build -t azazel .   # or skip this and use ghcr.io/sinnafuls/azazel:latest below
docker run -d --name azazel -p 127.0.0.1:7420:7420 \
  -v azazel-data:/data \
  -e AZAZEL_ADMIN_USER=owner -e AZAZEL_ADMIN_PASSWORD \
  -e AZAZEL_SERVE__PUBLIC_URL=http://localhost:7420 \
  azazel \
  azazel serve --insecure-http
```

Every compose file here is the project `azazel`, so the data volume is `azazel_azazel-data` in all of them
(`docker volume ls`). Back it up to keep the account, the sign-ins and the work. To change the password, run
`docker exec -i azazel azazel serve password`.

The agents run inside the container as the same user as the server, so they can read everything under `/data`,
`gh`'s token and your provider credentials included; give `gh` a fine-grained token limited to the repositories
they need. The Docker socket is never mounted.

`bash tests/docker/smoke.sh <image>` is what CI runs against every build of the image: it starts a container with a
throwaway account, waits for it to be healthy, signs in over HTTP and checks `/api/me`.

## Lost sessions

Sessions are background processes. When the container restarts or a process crashes, the session's entry stays on the volume and the page lists it as **Lost**, with a **Resume** button that starts it again from its saved session. Nothing restarts by itself.

## Updating

`azazel update` is refused when `AZAZEL_IN_CONTAINER` is set. Pull the new image and start
it again with `docker compose pull && docker compose up -d` (to build your own, `docker build -t azazel:local .` and set `AZAZEL_IMAGE=azazel:local`); `/data` keeps everything. The page shows a notice when a newer release exists (the server asks GitHub at most once a day; off with `update.check = false` or `AZAZEL_NO_UPDATE_CHECK`). In a container it says to pull the new image; elsewhere, to run `azazel update`.

## Model providers

The page sets up model providers (an API key, or a browser sign-in finished by pasting the code) through `/api/providers`; see [Signing in on a server](models-and-logins.md#signing-in-on-a-server). Keys go into `auth.json` of `/data` and are never sent back.

## GitHub

The page signs in to GitHub with a personal access token (a fine-grained token with Contents and Pull requests access is enough). `PUT /api/github/token` pipes it on standard input to `gh auth login --with-token`, then runs `gh auth setup-git`, so `git` uses `gh` as its credential helper. `gh` keeps the token in its own configuration folder, `gh/` in azazel's home (`GH_CONFIG_DIR` is set to it for these calls), so the host user's `gh` and `~/.gitconfig` are not touched; `gh auth setup-git` is not run, and the panel's git commands get `gh auth git-credential` as their credential helper for that one command. Azazel keeps no other copy and never puts the token in an argument, a log or a response. An agent session on the same machine can still read the token if it reads that folder. `DELETE /api/github` signs out. `gh` and `git` run without prompts and with a 30 s (`gh`) or 120 s (`git`) limit; a `git` that changes the repository (stage, commit, switch, fetch, pull, push) has 600 s, so that it is not killed mid-write. Hooks of a repository run as they do in a terminal.

## Projects

Every folder under `[serve] workspaces` (and each `owner/repo` one level below) is a project with an opaque id. The page can clone `owner/repo` into `<workspaces>/<owner>/<repo>` (only that form: no URLs, paths or `file:`), make an empty folder, and use the Git panel in a project: status, diff, stage, unstage, commit, branches, create branch, switch, fetch, pull (`--ff-only`), push (`-u origin HEAD` when the branch has no upstream) and open a pull request. Cloning runs `git clone` of `https://github.com/<owner>/<repo>.git` into a temporary folder that is renamed on success, so a failed clone leaves nothing; `<owner>` must be a plain folder of clones (not a link, not a repository, no loose files). Switching, creating a branch, pull, commit and push are refused while a session works in the project. File names from the page are resolved through links and must stay inside the project; secret files (`.env`, keys) are never staged. A cloned repository is not trusted: its first session asks for trust on the page. All of these need a control device.

### Terminal and files

Each project card has **Files** and **Terminal**. Files lists one folder at a time (at most 1,000 entries) and opens a text file read-only (at most 1 MiB; binary files, secret files such as `.env`, `..` and links out of the project are refused); quick open filters the project's file list by letters in order. Terminal is up to 3 shells (tabs Shell 1 to 3) in the project folder, started as for a session's terminal and kept per device: it outlives the page, and a reconnect replays the last 256 KiB of its output. The terminal's shell is the user's own on macOS and Linux (`$SHELL`, when it is an absolute path to an executable file; otherwise `bash`, then `sh`), and on Windows the shell azazel resolves for the `shell` tool (`bash.exe`, then `pwsh`, then `powershell`). The `shell` tool is not affected. It needs a control device on a server with `remote.full_access` (always so for `azazel serve`). File access here follows only the server's own secret rules, read relative to the server's working folder, not any rules in the project. Projects on a connected PC have both, through the PC: Files list and read through the connector, with the same limits and refusals, confined to the shared folder; Terminal runs on the PC in that folder (or a folder under it) and needs the PC's `allow = "full"` (at `read` or `edit` the PC refuses it, even if the server asks). The PC drops its own pairing secret and the server's sign-in from the shell's environment, allows at most 4 terminals at once (all shells of all projects on it), and keeps a closed page's terminal for the same time as a server shell.

## Connecting your PCs

A PC can connect to the server so that sessions started on the page work on that PC's files and run commands there. The model, its keys and the session stay on the server; only tool calls travel to the PC, over a WebSocket the PC opens, so the PC needs no open port.

1. In `config.toml` on the PC, share folders: `[connect] folders = ["~/projects"]`. Nothing is shared without it.
2. On the page, open **Settings > Machines** and choose **Connect a PC** (or `POST /api/machines/code`): it shows the `azazel connect` command with a one-time code that works for 10 minutes, with a **Copy** button, and waits until the PC connects.
3. On the PC run `azazel connect https://your-server --code <code>`. It keeps the pairing in `connect.json` in its home and reconnects by itself, so later `azazel connect` needs no code. Plain `http://` is accepted only for this machine. `connect.json` (and the server's `serve/machines.json`) holds a secret: on Linux and macOS it is created readable by its owner only; on Windows it relies on the permissions of your home folder, which normally admit only you. The server's local socket for each machine is open to other processes of the same user, so a session must also present a secret the server gave it when it started it; on Windows the pipe has the default access list, not a current-user-only one. The pipe is also not created with the first-instance flag, so another local user could take its name before the server does.
4. In **New chat**, pick the PC under **Where**, then one of the folders it shares. A PC that is offline or shares no folder is listed with the reason and cannot be picked. Open a shared folder to go into its subfolders (`GET /api/folders?machine=<id>&path=<folder>`; at most 1,000, secrets and protected names such as `.git` are hidden, paths outside the shared folders are refused).

Settings > Machines lists each PC with whether it is online (or when it was last seen), its system, the folders it shares, what the server may do there and how many sessions work on it; the list refreshes while it is open. A session that works on a PC shows the PC's name on its row in the sidebar and beside its title.

What the server can do on the PC depends on `[connect] allow` (default `edit`) or `azazel connect --allow read|edit|full`:

| `allow` | The server's sessions can |
|---|---|
| `read` | Read files and search them (`read`, `glob`, `grep`) inside the shared folders. |
| `edit` | Also create and change files there (`write`, `edit`, `patch`, `ast_grep`). The session gets no shell. |
| `full` | Also run any command (`shell`, `job`, `pty`). A command starts in a shared folder but can touch anything your user can; the folder limit applies to the file tools, not to commands. |

File tools refuse any path outside the shared folders, after resolving links. The PC prints each call it runs and each it refuses. Memory, the code index, language-server checks and worktrees for sub-agents are off in these sessions; sub-agents share the lead's folder. If the PC is offline, a call waits `[serve] machine_wait_secs` for it to return and then fails; a call cut off mid-run is reported as possibly unfinished. **Revoke** on Settings > Machines asks first, then disconnects the PC, and the PC deletes its pairing. Wrong codes are limited like sign-in guesses. Needs `remote.full_access` and a control device.

On the PC, run `git config --global safe.bareRepository explicit`: a file tool with `allow = "edit"` refuses to plant a bare repository, but this also stops git from using one it finds by accident.

## Settings

The `[serve]` keys are in [configuration](configuration.md#features).


## The Projects page

On `azazel serve` the web page has a **Projects** link in the sidebar. It lists the folders of the workspaces, the most recently changed first, with a search field. **Clone from GitHub** signs GitHub in first when it is not (a personal access token, typed into a masked field and never shown back), then lists your repositories by owner and name; a name typed as `owner/repo` can be cloned too. **New folder** makes an empty folder; its name follows the same rules as the server's. A project's card opens New chat on its folder; a clone nobody trusted yet asks first.

In a session whose folder is a project, the Git panel adds a branch switcher with **New branch**, and **Fetch**, **Pull**, **Push** and **Open pull request**. The commit box has **Write message**, which asks the server's `smol` model (else `default`) for a message from the staged changes, or from all changes when nothing is staged; text already typed is replaced only after you confirm. Push and the pull request ask for confirmation, since both change GitHub. While a session works in the project, the server refuses switching, pulling and pushing and the panel shows why. Settings > Providers shows the signed-in GitHub account with **Sign out**.
