// The HTTP half of the remote API (docs/remote.md): pairing, who am I, the session list, links,
// starting a session in a folder, and going on with an earlier one.
import type {
	FileRange,
	Folders,
	Me,
	NewSession,
	SavedSession,
	SessionHit,
	SessionInfo,
	TreeList
} from '$lib/protocol';

/** A row of `GET /api/devices`: a short label, never a token. */
export interface DeviceRow {
	id: string;
	access: 'view' | 'control';
	paired: string;
	expires: string;
	current: boolean;
	/** When this device last opened a terminal, and how many it has opened; absent if none. */
	terminal_opened?: string;
	terminals_opened?: number;
}

/** A row of `GET /api/providers`: a name and whether it is signed in, never a key or a token. */
export interface ProviderRow {
	id: string;
	name: string;
	signed_in: boolean;
	/** The account of a sign-in that is not the default one. */
	account?: string;
}

/** `GET /api/setup`: only a server with an account (`azazel serve`) answers it. */
export interface Setup {
	accounts: true;
	exists: boolean;
	version: string;
}

/** A row of `GET /api/account/sessions`. */
export interface AccountSession {
	id: string;
	created: string;
	last_used: string;
	expires: string;
	agent: string;
	address: string;
	current: boolean;
}

/** A row of the sign-in history in the same answer. */
export interface SignInRecord {
	at: string;
	ok: boolean;
	address: string;
	agent: string;
	why: string;
}

/** A row of `GET /api/projects` (`azazel serve`): a folder under the workspaces, by an opaque id. */
export interface ProjectRow {
	id: string;
	/** The folder's path under the workspaces, `/` between its parts (`octo/hello`). */
	name: string;
	git: boolean;
	/** Seconds since 1970 of the folder's last change. */
	modified: number;
}

/** `GET /api/github`: whether GitHub is signed in on the server, and as whom. Never a token. */
export interface GitHubState {
	signed_in: boolean;
	login?: string | null;
}

/** A row of `GET /api/github/repos`. */
export interface RepoRow {
	full_name: string;
	private: boolean;
	description?: string | null;
	pushed_at?: string | null;
}

/** `GET /api/projects/<id>/git/branches`. */
export interface Branches {
	current: string | null;
	branches: string[];
}

/** A row of `GET /api/machines` (`azazel serve`): a connected PC, never its token. */
export interface MachineRow {
	id: string;
	name: string;
	/** As the PC's azazel names its system: `windows`, `macos`, `linux`. */
	os: string;
	online: boolean;
	/** RFC 3339: when it was last connected or heard from. */
	last_seen: string | null;
	/** What the server may do there: `read`, `edit` or `full`. */
	allow: string;
	/** The folders the PC shares, as paths of the PC. */
	folders: string[];
}

/** `POST /api/machines/code`: a one-time pairing code and when it stops working. */
export interface MachineCode {
	code: string;
	/** RFC 3339. */
	expires: string;
}

/** `POST /api/transcribe`: a WAV recording in, its text out. */
export async function transcribe(wav: Blob): Promise<string> {
	const res = await fetch('/api/transcribe', {
		method: 'POST',
		headers: { 'X-Azazel': '1' },
		body: wav
	});
	const body = (await res.json().catch(() => ({}))) as { text?: string; error?: string };
	if (!res.ok || typeof body.text !== 'string')
		throw new ApiError(res.status, body.error ?? `${res.status} ${res.statusText}`);
	return body.text;
}

/** An upload in flight: `done` settles with the saved file, `cancel` stops it. */
export interface Upload {
	done: Promise<{ path: string; name: string; size: number }>;
	cancel(): void;
}

/** `POST /api/uploads`: the body is the file; progress is 0 to 1. XHR, because fetch cannot report it. */
export function upload(
	session: string,
	file: Blob,
	name: string,
	onProgress: (fraction: number) => void
): Upload {
	const xhr = new XMLHttpRequest();
	const done = new Promise<{ path: string; name: string; size: number }>((resolve, reject) => {
		xhr.open(
			'POST',
			`/api/uploads?session=${encodeURIComponent(session)}&name=${encodeURIComponent(name)}`
		);
		xhr.setRequestHeader('X-Azazel', '1');
		xhr.upload.onprogress = (e) => e.lengthComputable && onProgress(e.loaded / e.total);
		xhr.onload = () => {
			let body: { error?: string; path?: string; name?: string; size?: number } = {};
			try {
				body = JSON.parse(xhr.responseText);
			} catch {
				/* no body */
			}
			if (xhr.status === 200 && body.path)
				resolve({ path: body.path, name: body.name ?? name, size: body.size ?? 0 });
			else reject(new ApiError(xhr.status, body.error ?? `${xhr.status} ${xhr.statusText}`));
		};
		xhr.onerror = () =>
			reject(new ApiError(0, 'Cannot reach the azazel server. Is it still running?'));
		xhr.onabort = () => reject(new ApiError(0, 'Upload cancelled.'));
		xhr.send(file);
	});
	return { done, cancel: () => xhr.abort() };
}

export class ApiError extends Error {
	constructor(
		readonly status: number,
		message: string,
		/**
		 * The server's reason codes: `needs_totp`, `no_account`, `needs_trust`; `retryAfter` is seconds
		 * (429).
		 */
		readonly extra: {
			needsTotp?: boolean;
			noAccount?: boolean;
			needsTrust?: boolean;
			retryAfter?: number;
		} = {}
	) {
		super(message);
	}
}

/** Called on a 401 of any call but the sign-in itself; set by the app in accounts mode. */
let onUnauthorized: (() => void) | null = null;
export function setUnauthorizedHandler(fn: (() => void) | null) {
	onUnauthorized = fn;
}

async function call<T>(path: string, init: RequestInit = {}): Promise<T> {
	const headers: Record<string, string> = { Accept: 'application/json' };
	if (init.method && init.method !== 'GET') {
		headers['X-Azazel'] = '1';
		if (init.body) headers['Content-Type'] = 'application/json';
	}
	let res: Response;
	try {
		res = await fetch(path, { credentials: 'same-origin', cache: 'no-store', ...init, headers });
	} catch {
		throw new ApiError(0, 'Cannot reach the azazel server. Is it still running?');
	}
	if (!res.ok) {
		let message = `${res.status} ${res.statusText}`;
		const extra: ApiError['extra'] = {};
		try {
			const body = (await res.json()) as {
				error?: string;
				needs_totp?: boolean;
				no_account?: boolean;
				needs_trust?: boolean;
			};
			if (body.error) message = body.error;
			if (body.needs_totp) extra.needsTotp = true;
			if (body.no_account) extra.noAccount = true;
			if (body.needs_trust) extra.needsTrust = true;
		} catch {
			/* no body */
		}
		const wait = Number(res.headers.get('Retry-After'));
		if (res.status === 429 && wait > 0) extra.retryAfter = wait;
		if (res.status === 401 && path !== '/api/login') onUnauthorized?.();
		throw new ApiError(res.status, message, extra);
	}
	if (res.status === 204) return undefined as T;
	return (await res.json()) as T;
}

export const api = {
	me: () => call<Me>('/api/me'),
	/** Accounts mode (`azazel serve`): whether an account exists. A pairing server answers 404. */
	setup: () => call<Setup>('/api/setup'),
	login: (user: string, password: string, totp?: string, recovery?: boolean) =>
		call<{ user: string; expires: string }>('/api/login', {
			method: 'POST',
			body: JSON.stringify(
				totp ? { user, password, [recovery ? 'recovery' : 'totp']: totp } : { user, password }
			)
		}),
	account: () => call<{ user: string; session: string; totp: boolean }>('/api/account'),
	totpStart: (password: string) =>
		call<{ secret: string; uri: string; qr: boolean[][] }>('/api/account/totp', {
			method: 'POST',
			body: JSON.stringify({ password })
		}),
	totpConfirm: (code: string) =>
		call<{ recovery: string[] }>('/api/account/totp/confirm', {
			method: 'POST',
			body: JSON.stringify({ code })
		}),
	totpStop: (password: string, code: string) =>
		call<void>('/api/account/totp', {
			method: 'DELETE',
			body: JSON.stringify({ password, code })
		}),
	changePassword: (old: string, next: string) =>
		call<{ expires: string }>('/api/account/password', {
			method: 'POST',
			body: JSON.stringify({ old, new: next })
		}),
	accountSessions: () =>
		call<{ sessions: AccountSession[]; history: SignInRecord[] }>('/api/account/sessions'),
	revokeSession: (id: string) =>
		call<void>(`/api/account/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' }),
	revokeAllSessions: () => call<void>('/api/account/sessions', { method: 'DELETE' }),
	/** The paired devices (a control device only; an older server answers 404). */
	devices: async () => (await call<{ devices: DeviceRow[] }>('/api/devices')).devices,
	/** Signs every device out, this one included. */
	signOutAll: () => call<void>('/api/devices', { method: 'DELETE' }),
	/** The model providers that take a key or a sign-in (a control device with full access only). */
	providers: async () => (await call<{ providers: ProviderRow[] }>('/api/providers')).providers,
	/** Stores an API key on the computer; the answer never holds it. */
	setProviderKey: (id: string, key: string) =>
		call<void>(`/api/providers/${encodeURIComponent(id)}/key`, {
			method: 'PUT',
			body: JSON.stringify({ key })
		}),
	/** Forgets the stored key or sign-in of a provider. */
	removeProvider: (id: string) =>
		call<void>(`/api/providers/${encodeURIComponent(id)}`, { method: 'DELETE' }),
	/** Starts a sign-in: a browser one (the address to open, and the id to finish it with) or a device one (a code to enter on another page; the computer polls the provider itself). */
	providerLogin: (id: string, options: { device?: boolean } = {}) =>
		call<
			| { id: string; url: string; kind?: undefined }
			| {
					kind: 'device';
					id: string;
					user_code: string;
					verification_uri: string;
					expires_in: number;
					interval: number;
			  }
		>(`/api/providers/${encodeURIComponent(id)}/login`, {
			method: 'POST',
			body: JSON.stringify(options)
		}),
	/** How a device sign-in stands. */
	providerLoginStatus: (id: string, login_id: string) =>
		call<{ status: 'pending' | 'done' | 'expired' | 'error'; error?: string }>(
			`/api/providers/${encodeURIComponent(id)}/login/status?id=${encodeURIComponent(login_id)}`
		),
	/** Finishes it with the code, or the address the browser ended up at. */
	providerLoginFinish: (id: string, login_id: string, code_or_url: string) =>
		call<unknown>(`/api/providers/${encodeURIComponent(id)}/login/finish`, {
			method: 'POST',
			body: JSON.stringify({ login_id, code_or_url })
		}),
	sessions: async () => (await call<{ sessions: SessionInfo[] }>('/api/sessions')).sessions,
	pair: (secret: string) =>
		call<Me>('/api/pair', { method: 'POST', body: JSON.stringify({ secret }) }),
	link: (access: 'view' | 'control') =>
		call<{ url: string; access: string; expires: string }>('/api/links', {
			method: 'POST',
			body: JSON.stringify({ access })
		}),
	logout: () => call<void>('/api/logout', { method: 'POST', body: '{}' }),
	pushState: () => call<{ key: string; subscribed: boolean }>('/api/push'),
	pushSubscribe: (endpoint: string) =>
		call<void>('/api/push', { method: 'POST', body: JSON.stringify({ endpoint }) }),
	pushUnsubscribe: () => call<void>('/api/push', { method: 'DELETE' }),
	/** The folders a session may start in, or the folders inside `under`. */
	folders: (under?: string) =>
		call<Folders>('/api/folders', { method: 'POST', body: JSON.stringify(under ? { under } : {}) }),
	/** Starts a background session; it may wait while the computer is asked to allow it. */
	/** Earlier sessions a browser may go on with, the most recent first; `query` narrows them. */
	history: async (query?: string) =>
		(
			await call<{ sessions: SavedSession[] }>('/api/history', {
				method: 'POST',
				body: JSON.stringify(query?.trim() ? { query: query.trim() } : {})
			})
		).sessions,
	/** The key bindings kept on the server: action id to combo ('' is unbound). */
	keys: async () => (await call<{ keys: Record<string, string> }>('/api/keys')).keys,
	/** Changes some bindings: a combo sets one, '' leaves it without a key, null puts back its default. */
	setKeys: async (keys: Record<string, string | null>) =>
		(
			await call<{ keys: Record<string, string> }>('/api/keys', {
				method: 'PUT',
				body: JSON.stringify({ keys })
			})
		).keys,
	/** The messages of the earlier sessions a browser may go on with that contain the words. */
	searchMessages: async (query: string) =>
		(
			await call<{ hits: SessionHit[] }>('/api/search', {
				method: 'POST',
				body: JSON.stringify({ query })
			})
		).hits,
	/** The projects of `azazel serve`, the most recently changed first. */
	projects: async () => (await call<{ projects: ProjectRow[] }>('/api/projects')).projects,
	/** One directory of a project (at most 1000 entries); `path` is relative to it. */
	projectFiles: (id: string, path: string) =>
		call<TreeList>(
			`/api/projects/${encodeURIComponent(id)}/files?path=${encodeURIComponent(path)}`
		),
	/** A text file of a project, up to 1 MiB; refused when binary. */
	projectFile: (id: string, path: string) =>
		call<FileRange>(
			`/api/projects/${encodeURIComponent(id)}/file?path=${encodeURIComponent(path)}`
		),
	/** Clones `owner/repo` from GitHub into the workspaces. */
	cloneProject: (repo: string) =>
		call<ProjectRow>('/api/projects/clone', { method: 'POST', body: JSON.stringify({ repo }) }),
	/** Makes an empty folder in the workspaces. */
	makeFolder: (name: string) =>
		call<ProjectRow>('/api/projects/mkdir', { method: 'POST', body: JSON.stringify({ name }) }),
	projectBranches: (id: string) =>
		call<Branches>(`/api/projects/${encodeURIComponent(id)}/git/branches`),
	/** A git operation of a project that changes something. */
	projectGit: <T = Record<string, unknown>>(
		id: string,
		op: 'message' | 'branch' | 'switch' | 'fetch' | 'pull' | 'push' | 'pr',
		args: Record<string, unknown> = {}
	) =>
		call<T>(`/api/projects/${encodeURIComponent(id)}/git/${op}`, {
			method: 'POST',
			body: JSON.stringify(args)
		}),
	github: () => call<GitHubState>('/api/github'),
	/** Signs GitHub in on the server; the answer never holds the token. */
	githubSignIn: (token: string) =>
		call<GitHubState>('/api/github/token', { method: 'PUT', body: JSON.stringify({ token }) }),
	githubSignOut: () => call<void>('/api/github', { method: 'DELETE' }),
	githubRepos: async (query?: string) =>
		(
			await call<{ repos: RepoRow[] }>(
				`/api/github/repos${query?.trim() ? `?query=${encodeURIComponent(query.trim())}` : ''}`
			)
		).repos,
	/** The connected PCs (`azazel serve`, full access). */
	machines: async () => (await call<{ machines: MachineRow[] }>('/api/machines')).machines,
	/** A one-time code that pairs a PC with `azazel connect`. */
	machineCode: () => call<MachineCode>('/api/machines/code', { method: 'POST', body: '{}' }),
	/** Disconnects a PC; it deletes its pairing. */
	revokeMachine: (id: string) =>
		call<void>(`/api/machines/${encodeURIComponent(id)}`, { method: 'DELETE' }),
	/** The folders a PC shares, to start a session in. */
	machineFolders: (id: string, path?: string) =>
		call<Folders>(
			`/api/folders?machine=${encodeURIComponent(id)}${path ? `&path=${encodeURIComponent(path)}` : ''}`
		),
	/** Starts a lost session again from its saved session; answers with the id to open. */
	resumeLost: async (id: string) =>
		(
			await call<{ id: string }>(`/api/sessions/${encodeURIComponent(id)}/resume`, {
				method: 'POST'
			})
		).id,
	start: async (body: NewSession) =>
		(await call<{ id: string }>('/api/sessions', { method: 'POST', body: JSON.stringify(body) })).id
};

/** The secret in `#pair=<secret>`, or null. */
export function pairSecret(hash: string): string | null {
	const m = /^#?pair=([A-Za-z0-9_-]+)$/.exec(hash);
	return m ? m[1] : null;
}

/** The terminal socket of a session, or with `project` of a project's folder (`azazel serve`). */
export function termUrl(
	id: string,
	size: { rows: number; cols: number },
	loc: Pick<Location, 'protocol' | 'host'> = location,
	project = false,
	shell = ''
): string {
	const path = project
		? `/api/projects/${encodeURIComponent(id)}/terminal`
		: `/api/term/${encodeURIComponent(id)}`;
	return `${loc.protocol === 'https:' ? 'wss:' : 'ws:'}//${loc.host}${path}?rows=${size.rows}&cols=${size.cols}${shell ? `&shell=${encodeURIComponent(shell)}` : ''}`;
}

export function wsUrl(id: string, loc: Pick<Location, 'protocol' | 'host'> = location): string {
	return `${loc.protocol === 'https:' ? 'wss:' : 'ws:'}//${loc.host}/api/ws/${encodeURIComponent(id)}`;
}
