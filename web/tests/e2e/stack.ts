import { chromium, test as base, expect, type Page } from '@playwright/test';
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import {
	cpSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const root = resolve(import.meta.dirname, '../../..');
const exe = process.platform === 'win32' ? 'azazel.exe' : 'azazel';
// A build with `--features test-support,remote`; AZAZEL_BIN points at another one.
const binary =
	process.env.AZAZEL_BIN ??
	join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'debug', exe);

// The browser the agents of a session drive (the `browser` tool): the Chromium Playwright downloaded,
// the same build on every machine. On Linux that build does not start without `--no-sandbox` where
// user namespaces are restricted (the CI runners), so there the host looks for an installed browser
// itself, as the Rust tests of the browser do. AZAZEL_BROWSER names another one.
const agentBrowser =
	process.env.AZAZEL_BROWSER ??
	(process.platform === 'linux' ? undefined : chromium.executablePath());

/**
 * Whether the agents have a browser to drive on this machine. Where the host looks for one itself
 * (Linux), these are the names it tries on PATH; with none of them the `browser` tool fails, and a
 * test of the agents' browser has nothing to show.
 */
export const agentBrowserFound =
	agentBrowser !== undefined ||
	[
		'google-chrome',
		'google-chrome-stable',
		'chromium',
		'chromium-browser',
		'microsoft-edge',
		'microsoft-edge-stable',
		'brave-browser',
		'brave'
	].some((name) => spawnSync('which', [name]).status === 0);

/**
 * Serves `html` as the only page of a web server on this machine, for the agents' browser to open
 * (the `browser` tool opens http and https addresses only).
 */
export async function serve(html: string): Promise<{ url: string; close: () => Promise<void> }> {
	const server = createServer((_, res) => {
		res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
		res.end(html);
	});
	await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
	return {
		url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/`,
		close: () =>
			new Promise((done) => {
				server.close(() => done());
				server.closeAllConnections();
			})
	};
}

/** A script whose lead opens `url` in the agents' browser and then says `text`. */
export const browses = (url: string, text: string) => ({
	lead: [
		{
			reply: {
				tool_calls: [{ id: 'b1', name: 'browser', input: { action: 'open', url } }]
			}
		},
		{ reply: { text } }
	]
});

/** `azazel remote` in front of one scripted background session, in a home and project of their own. */
export class Stack {
	private child: ChildProcess | null = null;
	private lines: string[] = [];
	private waiters: { wanted: string; resolve: (line: string) => void }[] = [];
	readonly dir = mkdtempSync(join(tmpdir(), 'azazel-e2e-'));
	/** The folder the scripted session works in. */
	get project() {
		return join(this.dir, 'project');
	}

	/**
	 * What the scripted run wrote. The script's closing text says the file was written whatever
	 * happened, so a test that waits for it checks the file as well. The project is new for every
	 * stack (see `start`), so the file is there only when this run's `write` succeeded.
	 */
	hello(dir = this.project) {
		return readFileSync(join(dir, 'hello.txt'), 'utf8');
	}

	/** The first pairing link, `http://127.0.0.1:<port>/#pair=<secret>`. */
	pair = '';
	port = 0;
	sessionId = '';
	/** Offers the sessions started from now on the tool `test_wait`, a call that takes as long as it is told to. */
	mockTools = false;
	/** The `config.toml` of the home, written before the first session starts: profiles, say. */
	config = '';

	private azazel(args: string[], cwd = this.project) {
		return [
			'--set',
			'session.auto_name=false',
			'--no-memory',
			'--set',
			'notify.desktop="off"',
			'--cwd',
			cwd,
			...args
		];
	}

	private env() {
		return {
			...process.env,
			AZAZEL_HOME: join(this.dir, 'home'),
			AZAZEL_MOCK_SCRIPT: join(this.dir, 'script.json'),
			...(agentBrowser ? { AZAZEL_BROWSER: agentBrowser } : {}),
			...(this.mockTools ? { AZAZEL_MOCK_TOOLS: '1' } : {})
		};
	}

	private run(args: string[], cwd = this.project) {
		const out = spawnSync(binary, this.azazel(args, cwd), { env: this.env(), encoding: 'utf8' });
		if (out.status !== 0) throw new Error(`azazel ${args.join(' ')}: ${out.stdout}${out.stderr}`);
		return out.stdout;
	}

	/** The state `azazel ps` reports for every session of this home. */
	private states(): Map<string, string> {
		return new Map(
			this.run(['ps', '--json'])
				.split('\n')
				.filter((l) => l.startsWith('{'))
				.map((l) => JSON.parse(l) as { id: string; state: string })
				.map((r) => [r.id, r.state])
		);
	}

	/** Waits until every session of `ids` is in the state named for it. */
	async until(ids: Record<string, string>) {
		const deadline = Date.now() + 30_000;
		for (;;) {
			const now = this.states();
			if (Object.entries(ids).every(([id, state]) => now.get(id) === state)) return;
			if (Date.now() > deadline)
				throw new Error(`sessions never were ${JSON.stringify(ids)}: ${JSON.stringify([...now])}`);
			await new Promise((r) => setTimeout(r, 100));
		}
	}

	/**
	 * Starts one more scripted session and returns its id, without waiting for it (see `until`).
	 * Every session reads the script from its first step, so `script` is what this one is answered
	 * with. `cwd` is a folder of this stack's directory, made when it is missing.
	 */
	session(
		prompt: string,
		script: unknown,
		mode: 'manual' | 'auto' | 'plan' = 'auto',
		cwd = this.project
	) {
		mkdirSync(join(cwd, '.git'), { recursive: true });
		writeFileSync(join(this.dir, 'script.json'), JSON.stringify(script));
		return this.run(['--mode', mode, 'bg', prompt], cwd).trim();
	}

	/** Ends a session: it stays on disk as an earlier session. */
	end(id: string) {
		this.run(['kill', id]);
	}

	/**
	 * Starts the session (in `mode`: `manual` waits for approvals) and the server, with `remote` added
	 * to its arguments. `script` answers the session in place of tests/fixtures/scripts/web_session.json.
	 */
	async start(
		mode: 'manual' | 'auto',
		failure = false,
		remote: string[] = [],
		script: unknown = null
	) {
		if (!existsSync(binary))
			throw new Error(`${binary} is missing: build it with --features test-support,remote`);
		// A file left over from an earlier run would make `write` fail while the script still claims it worked.
		if (existsSync(join(this.project, 'hello.txt')))
			throw new Error('the project is not new: hello.txt exists before the run');
		mkdirSync(join(this.project, '.git'), { recursive: true });
		mkdirSync(join(this.dir, 'home'), { recursive: true });
		if (this.config) writeFileSync(join(this.dir, 'home', 'config.toml'), this.config);
		cpSync(join(root, 'tests/fixtures/scripts/web_session.json'), join(this.dir, 'script.json'));
		if (failure) {
			writeFileSync(
				join(this.dir, 'script.json'),
				JSON.stringify({
					lead: [
						{
							events: [
								{
									type: 'error',
									error: { kind: 'invalid_request', detail: 'Test account has no quota' }
								}
							]
						}
					]
				})
			);
		}
		if (script) writeFileSync(join(this.dir, 'script.json'), JSON.stringify(script));
		this.sessionId = this.run(['--mode', mode, 'bg', 'create hello']).trim();
		await this.until({ [this.sessionId]: mode === 'manual' ? 'waiting for you' : 'idle' });
		this.child = spawn(binary, this.azazel(['remote', '--port', '0', '--json', ...remote]), {
			env: this.env(),
			stdio: ['pipe', 'pipe', 'pipe']
		});
		const out = createInterface({ input: this.child.stdout! });
		const first = new Promise<string>((res, rej) => {
			out.once('line', res);
			this.child!.once('exit', () =>
				rej(new Error('azazel remote ended before it printed a link'))
			);
		});
		// The server writes its prompts and links to standard error; keep reading so the pipe never fills.
		createInterface({ input: this.child.stderr! }).on('line', (line) => this.heard(line));
		const info = JSON.parse(await first);
		this.pair = info.pair;
		this.port = info.port;
	}

	private heard(line: string) {
		this.lines.push(line);
		for (const w of this.waiters.filter((w) => line.includes(w.wanted))) w.resolve(line);
		this.waiters = this.waiters.filter((w) => !line.includes(w.wanted));
	}

	/** How many lines the server has printed so far. */
	heardSoFar() {
		return this.lines.length;
	}

	/** The first line the server prints after the first `since`, that contains `wanted`. */
	heardLine(wanted: string, since = 0) {
		const already = this.lines.slice(since).find((l) => l.includes(wanted));
		if (already) return Promise.resolve(already);
		return new Promise<string>((res) => this.waiters.push({ wanted, resolve: res }));
	}

	/** Types `text` + Enter on the server's stdin. */
	type(text: string) {
		this.child!.stdin!.write(`${text}\n`);
	}

	/** Types `key` + Enter on the server's stdin (`l` makes a control link) and returns the next link it prints. */
	async newLink(key = 'l') {
		const seen = this.lines.length;
		const next = new Promise<string>((res) => {
			this.waiters.push({ wanted: '#pair=', resolve: res });
			// A link printed between the write and the waiter is still found.
			setTimeout(() => {
				const late = this.lines.slice(seen).find((l) => l.includes('#pair='));
				if (late) res(late);
			}, 500);
		});
		this.child!.stdin!.write(`${key}\n`);
		const line = await next;
		return line.slice(line.indexOf('http'));
	}

	/** Ends the session the stack started with: it stays on disk as an earlier session. */
	endSession() {
		this.end(this.sessionId);
	}

	/**
	 * Ends the session the stack started with and appends `turns` turns to its file on disk: a
	 * message, a reply with a command that printed `lines` lines, and a closing reply each. The
	 * session that resumes it has a long transcript to load. Returns the text of the last reply.
	 */
	writeLongSession(turns: number, lines = 3) {
		this.endSession();
		const found = (dir: string): string[] =>
			readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
				e.isDirectory()
					? found(join(dir, e.name))
					: e.name.endsWith('.jsonl') && dir.endsWith('sessions')
						? [join(dir, e.name)]
						: []
			);
		const [file] = found(join(this.dir, 'home', 'projects'));
		const rows = readFileSync(file, 'utf8').trimEnd().split('\n');
		let parent: string = JSON.parse(rows[rows.length - 1]).id;
		let n = 0;
		const add = (message: unknown) => {
			const id = `long${(n++).toString(16).padStart(6, '0')}`;
			rows.push(
				JSON.stringify({
					id,
					parentId: parent,
					timestamp: new Date(Date.UTC(2026, 10, 28, 9, 0, n)).toISOString(),
					type: 'message',
					message
				})
			);
			parent = id;
		};
		const text = (t: string) => [{ type: 'text', text: t }];
		for (let i = 1; i <= turns; i++) {
			add({ role: 'user', content: text(`Question number ${i}`) });
			add({
				role: 'assistant',
				content: [
					{ type: 'text', text: `Looking at it, step ${i}.` },
					{
						type: 'tool_call',
						id: `long-call-${i}`,
						name: 'shell',
						input: { command: `echo ${i}` }
					}
				]
			});
			add({
				role: 'tool',
				content: [
					{
						type: 'tool_result',
						call_id: `long-call-${i}`,
						content: text(Array.from({ length: lines }, (_, k) => `out ${i}.${k}`).join('\n')),
						is_error: false
					}
				]
			});
			add({ role: 'assistant', content: text(`Answer number ${i}.`) });
		}
		writeFileSync(file, rows.join('\n') + '\n');
		return `Answer number ${turns}.`;
	}

	async stop() {
		if (this.child) {
			this.child.stdin!.write('q\n');
			this.child.kill();
		}
		// The session it started with, and every one a browser started.
		try {
			for (const id of new Set([this.sessionId, ...this.states().keys()]))
				spawnSync(binary, this.azazel(['kill', id]), { env: this.env() });
		} catch {
			// Already gone.
		}
		// On Windows a process that was just killed can hold a file in it for a few seconds more. A
		// scratch directory left in the temp folder is no reason to fail the test that used it.
		try {
			rmSync(this.dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
		} catch (e) {
			console.warn(`could not remove ${this.dir}: ${e}`);
		}
	}
}

/** The stand-in for `gh` (tests/fixtures/fake-gh), built beside the binary; AZAZEL_FAKE_GH names another. */
const fakeGh =
	process.env.AZAZEL_FAKE_GH ??
	join(dirname(binary), process.platform === 'win32' ? 'fake-gh.exe' : 'fake-gh');

/** `azazel serve --insecure-http` with one account, in a home and project of its own. */
export class ServeStack {
	readonly dir = mkdtempSync(join(tmpdir(), 'azazel-serve-e2e-'));
	readonly user = 'owner';
	readonly password = 'a long test password';
	url = '';
	private child: ChildProcess | null = null;
	private extraEnv: Record<string, string> = {};
	private pcs: ChildProcess[] = [];

	/**
	 * GitHub's device flow as a stand-in server plays it, which the server is pointed at
	 * (AZAZEL_TEST_OAUTH_BASE): the code is handed out at once and the token only after `approve()`.
	 * Call before `start`.
	 */
	async deviceStub() {
		let approved = false;
		const server = createServer((req, res) => {
			res.writeHead(200, { 'content-type': 'application/json' });
			if (req.url?.startsWith('/login/device/code'))
				res.end(
					JSON.stringify({
						device_code: 'dc-e2e',
						user_code: 'WDJB-MJHT',
						verification_uri: 'https://github.example/login/device',
						expires_in: 600,
						interval: 1
					})
				);
			else
				res.end(
					JSON.stringify(
						approved
							? { access_token: 'gho-e2e', token_type: 'bearer' }
							: { error: 'authorization_pending' }
					)
				);
		});
		await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
		this.stub = server;
		this.extraEnv = {
			...this.extraEnv,
			AZAZEL_TEST_OAUTH_MIN_INTERVAL: '1',
			AZAZEL_TEST_OAUTH_BASE: `http://127.0.0.1:${(server.address() as AddressInfo).port}`
		};
		return { approve: () => void (approved = true) };
	}
	private stub: ReturnType<typeof createServer> | null = null;

	/** The folder the PC of `connectPc` shares. */
	get pcShared() {
		return join(this.dir, 'pc', 'shared');
	}

	/**
	 * Runs `azazel connect` with `code` as a second computer would: a home of its own named `testpc`
	 * that shares one folder. It is stopped with the server.
	 */
	connectPc(code: string, allow: 'read' | 'edit' | 'full' = 'edit') {
		const home = join(this.dir, 'pc', 'home');
		mkdirSync(home, { recursive: true });
		mkdirSync(this.pcShared, { recursive: true });
		mkdirSync(join(this.dir, 'pc', 'cwd', '.azazel'), { recursive: true });
		writeFileSync(
			join(home, 'config.toml'),
			`[connect]\nfolders = [${JSON.stringify(this.pcShared)}]\nallow = "${allow}"\nname = "testpc"\n`
		);
		const env: Record<string, string | undefined> = { ...process.env, AZAZEL_HOME: home };
		delete env.AZAZEL_MOCK_SCRIPT;
		const child = spawn(
			binary,
			['--cwd', join(this.dir, 'pc', 'cwd'), 'connect', this.url, '--code', code],
			{ env, stdio: 'ignore' }
		);
		this.pcs.push(child);
		return child;
	}

	/**
	 * GitHub as `fake-gh` plays it, as `gh` first on PATH: the account `octo` with the repositories
	 * octo/hello and octo/other, octo/hello being a bare repository here that git clones in place of
	 * github.com. Call before `start`.
	 */
	fakeGitHub() {
		if (!existsSync(fakeGh))
			throw new Error(`${fakeGh} is missing: build it with cargo build -p fake-gh`);
		const bin = join(this.dir, 'bin');
		const data = join(bin, 'gh-data');
		mkdirSync(join(data, 'api'), { recursive: true });
		cpSync(fakeGh, join(bin, process.platform === 'win32' ? 'gh.exe' : 'gh'));
		writeFileSync(join(data, 'api', 'user.json'), '{"login":"octo"}');
		writeFileSync(
			join(data, 'api', 'user_repos.json'),
			JSON.stringify([
				{ full_name: 'octo/hello', private: true, description: 'Says hello', pushed_at: null },
				{ full_name: 'octo/other', private: false, description: null, pushed_at: null }
			])
		);
		writeFileSync(join(data, 'repo.json'), '{"defaultBranchRef":{"name":"main"}}');
		const gitconfig = join(this.dir, 'gitconfig');
		writeFileSync(gitconfig, '');
		const bare = join(this.dir, 'remote.git');
		const seed = join(this.dir, 'seed');
		const env: Record<string, string> = {
			GIT_CONFIG_NOSYSTEM: '1',
			GIT_CONFIG_GLOBAL: gitconfig,
			GIT_AUTHOR_NAME: 'T',
			GIT_AUTHOR_EMAIL: 't@example.invalid',
			GIT_COMMITTER_NAME: 'T',
			GIT_COMMITTER_EMAIL: 't@example.invalid'
		};
		const git = (cwd: string, ...args: string[]) => {
			const out = spawnSync('git', args, {
				cwd,
				env: { ...process.env, ...env },
				encoding: 'utf8'
			});
			if (out.status !== 0) throw new Error(`git ${args.join(' ')}: ${out.stderr}`);
		};
		git(this.dir, 'init', '-q', '--bare', '-b', 'main', bare);
		git(this.dir, 'clone', '-q', bare, seed);
		git(seed, 'checkout', '-q', '-B', 'main');
		writeFileSync(join(seed, 'README.md'), 'hello\n');
		git(seed, 'add', '.');
		git(seed, 'commit', '-q', '-m', 'first');
		git(seed, 'push', '-q', 'origin', 'main');
		// Windows names the variable Path; the copy of the environment keeps that name.
		const pathKey = Object.keys(process.env).find((k) => k.toUpperCase() === 'PATH') ?? 'PATH';
		const sep = process.platform === 'win32' ? ';' : ':';
		this.extraEnv = {
			...env,
			[pathKey]: `${bin}${sep}${process.env[pathKey] ?? ''}`,
			GIT_CONFIG_COUNT: '1',
			GIT_CONFIG_KEY_0: `url.${bare}.insteadOf`,
			GIT_CONFIG_VALUE_0: 'https://github.com/octo/hello.git'
		};
		return this;
	}

	/**
	 * Answers the sessions started from now on with `script` (the scripted provider, as `mock/lead`),
	 * and offers them `test_wait`. A `scout` queue answers the `smol` role (Write message). The server
	 * reads the script afresh for each request, so a queue's first step answers every such request.
	 * Call before `start`.
	 */
	script(script: object) {
		mkdirSync(join(this.dir, 'home'), { recursive: true });
		writeFileSync(join(this.dir, 'script.json'), JSON.stringify(script));
		writeFileSync(
			join(this.dir, 'home', 'config.toml'),
			`[roles]\ndefault = ["mock/lead"]\n${'scout' in script ? 'smol = ["mock/scout"]\n' : ''}`
		);
		this.extraEnv = {
			...this.extraEnv,
			AZAZEL_MOCK_SCRIPT: join(this.dir, 'script.json'),
			AZAZEL_MOCK_TOOLS: '1'
		};
		return this;
	}

	/** The background sessions of this server's home, by id, with their state. */
	states(): Map<string, string> {
		const out = spawnSync(binary, ['ps', '--json'], {
			env: { ...process.env, AZAZEL_HOME: join(this.dir, 'home') },
			encoding: 'utf8'
		});
		return new Map(
			(out.stdout ?? '')
				.split('\n')
				.filter((l) => l.startsWith('{'))
				.map((l) => JSON.parse(l) as { id: string; state: string })
				.map((r) => [r.id, r.state])
		);
	}

	async start() {
		if (!existsSync(binary))
			throw new Error(`${binary} is missing: build it with --features test-support,remote,serve`);
		mkdirSync(join(this.dir, 'home'), { recursive: true });
		mkdirSync(join(this.dir, 'project', '.git'), { recursive: true });
		mkdirSync(join(this.dir, 'workspaces'), { recursive: true });
		this.child = spawn(
			binary,
			[
				'--set',
				'session.auto_name=false',
				'--no-memory',
				'--cwd',
				join(this.dir, 'project'),
				'--set',
				`serve.workspaces=${JSON.stringify(join(this.dir, 'workspaces'))}`,
				'serve',
				'--port',
				'0',
				'--insecure-http'
			],
			{
				env: {
					...process.env,
					...this.extraEnv,
					AZAZEL_HOME: join(this.dir, 'home'),
					AZAZEL_ADMIN_USER: this.user,
					AZAZEL_ADMIN_PASSWORD: this.password
				},
				stdio: ['pipe', 'pipe', 'pipe']
			}
		);
		const child = this.child;
		const errors: string[] = [];
		createInterface({ input: child.stderr! }).on('line', (l) => errors.push(l));
		const out = createInterface({ input: child.stdout! });
		let timer: NodeJS.Timeout | undefined;
		try {
			this.url = await new Promise<string>((res, rej) => {
				out.on('line', (l) => {
					const m = /listening on (http[^\s]+)/.exec(l);
					if (m) res(m[1]);
				});
				child.once('error', rej);
				child.once('exit', () => rej(new Error('azazel serve ended before it listened')));
				timer = setTimeout(() => rej(new Error('azazel serve did not listen in 30 s')), 30_000);
			});
		} catch (e) {
			child.kill();
			throw new Error([e instanceof Error ? e.message : String(e), ...errors].join('\n'));
		} finally {
			clearTimeout(timer);
		}
	}

	async stop() {
		this.stub?.close();
		this.stub?.closeAllConnections();
		for (const pc of this.pcs) pc.kill();
		this.child?.kill();
		// The sessions a page started outlive the server; end them before their folder goes.
		try {
			for (const id of this.states().keys())
				spawnSync(binary, ['kill', id], {
					env: { ...process.env, AZAZEL_HOME: join(this.dir, 'home') }
				});
		} catch {
			// Already gone.
		}
		try {
			rmSync(this.dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
		} catch (e) {
			console.warn(`could not remove ${this.dir}: ${e}`);
		}
	}
}

/** Resumes the session that `stack.endSession()` left, from the sidebar, and waits for its transcript. */
export async function resumeEarlier(page: Page, stack: Stack) {
	await page.goto(stack.pair);
	// At 768px and below the sidebar is a sheet that has to be opened first.
	if ((page.viewportSize()?.width ?? 1440) <= 768)
		await page.getByRole('button', { name: 'Open the sidebar' }).click();
	await page.getByRole('button', { name: 'Resume a session' }).first().click();
	const sheet = page.getByRole('dialog', { name: 'Resume a session' });
	const seen = stack.heardSoFar();
	await sheet
		.getByRole('list', { name: 'Earlier sessions' })
		.getByRole('button', { name: /create hello/ })
		.click();
	// The folder of the earlier session is not trusted: the computer is asked, as for New chat.
	await stack.heardLine('which is not trusted', seen);
	stack.type('y');
	await page.waitForURL(/\/s\/[^/]+$/);
}

/** The panes of a session, by the names of their buttons. */
export type PaneName = 'Usage and agents' | 'Code' | 'Browser' | 'Terminal';

/**
 * Opens (or with `open: false` closes) a pane of the session on screen with its button of the
 * header, or, where the header has one Panes button in their place (1024px and below), with its
 * row of the panes menu. A pane that is as asked already is left alone.
 */
export async function openPane(page: Page, name: PaneName, open = true, timeout = 15_000) {
	// At 768px and below a pane lies over the chat and its header: the way back comes first.
	const cover = page.locator('[data-pane-cover]');
	if (await cover.isVisible()) {
		if (open && (await cover.getByRole('heading').first().innerText()) === name) return;
		await backToChat(page);
		if (!open) return;
	}
	const header = page.locator('[data-session-header]');
	const own = header.getByRole('button', { name, exact: true });
	const panes = header.getByRole('button', { name: 'Panes', exact: true });
	await expect(own.or(panes).first()).toBeVisible({ timeout });
	let button = own;
	const menu = page.locator('[data-panes-menu]');
	if (!(await own.isVisible())) {
		await panes.click({ timeout });
		// A row says more than its name: how full the context is, how many agents run.
		button = menu.getByRole('button', { name });
		await expect(button).toBeVisible({ timeout });
	}
	if (((await button.getAttribute('aria-pressed')) === 'true') !== open)
		await button.click({ timeout });
	else if (await menu.isVisible()) await page.keyboard.press('Escape');
	await expect(menu).toHaveCount(0, { timeout });
}

/** Leaves the pane that lies over the chat at 768px and below, when one does. */
export async function backToChat(page: Page) {
	const back = page.locator('[data-pane-back]');
	if (await back.isVisible()) await back.click();
	await expect(back).toHaveCount(0);
}

/**
 * Marks the install sheet as seen on a tab's first load only, so that a test of the sheet can clear
 * the mark and reload without this putting it back (and without depending on the order of scripts).
 */
export function seedInstallSeen() {
	if (sessionStorage.getItem('e2e-install-seeded')) return;
	sessionStorage.setItem('e2e-install-seeded', '1');
	localStorage.setItem('azazel-install-seen', '1');
}

export const test = base.extend<{
	manual: Stack;
	auto: Stack;
	hosted: ServeStack;
	hostedGitHub: ServeStack;
}>({
	// eslint-disable-next-line no-empty-pattern
	hosted: async ({}, use) => {
		const stack = new ServeStack();
		try {
			await stack.start();
			await use(stack);
		} finally {
			await stack.stop();
		}
	},
	// eslint-disable-next-line no-empty-pattern
	hostedGitHub: async ({}, use) => {
		const stack = new ServeStack();
		try {
			// A session that is started with a message works until it is killed.
			stack.fakeGitHub().script({
				lead: [
					{
						reply: {
							text: 'Working on it.',
							tool_calls: [{ id: 'w1', name: 'test_wait', input: { ms: 600_000 } }]
						}
					}
				],
				scout: [{ reply: { text: 'Add greeting file\n\nSay hi from greet.txt.' } }]
			});
			await stack.start();
			await use(stack);
		} finally {
			await stack.stop();
		}
	},
	// The install sheet opens once on a touch screen (headless Chromium reports a coarse pointer
	// everywhere) and would cover every test; the test of the sheet itself removes the mark. Contexts
	// a test makes by hand get the mark too.
	browser: [
		async ({ browser }, use) => {
			const make = browser.newContext.bind(browser);
			browser.newContext = async (options) => {
				const context = await make(options);
				await context.addInitScript(seedInstallSeen);
				return context;
			};
			await use(browser);
			browser.newContext = make;
		},
		{ scope: 'worker' }
	],
	context: async ({ context }, use) => {
		await context.addInitScript(seedInstallSeen);
		await use(context);
	},
	// Playwright reads the fixtures a function wants from its destructured argument.
	// eslint-disable-next-line no-empty-pattern
	manual: async ({}, use) => {
		const stack = new Stack();
		try {
			await stack.start('manual');
			await use(stack);
		} finally {
			await stack.stop();
		}
	},
	// eslint-disable-next-line no-empty-pattern
	auto: async ({}, use) => {
		const stack = new Stack();
		try {
			await stack.start('auto');
			await use(stack);
		} finally {
			await stack.stop();
		}
	}
});

export { expect, type Page };
