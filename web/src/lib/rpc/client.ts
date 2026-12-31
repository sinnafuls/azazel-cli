// The WebSocket side of the page. One client is one connection to one session: it keeps command ids
// and the table of commands waiting for their response, attaches with the position of the last frame
// it saw (`since`) and, when the socket drops, comes back with backoff.
import type { AnyFrame, AttachedRemote, Command } from '$lib/protocol';

export type Status =
	| 'connecting'
	| 'open'
	| 'reconnecting'
	| 'offline' // retries keep failing: the page says so and offers Reconnect; retries go on
	| 'ended' // the session ended (1000)
	| 'unauthorized' // 4401: pair again
	| 'missing' // 4404: no such session; 4403: not one this device may open
	| 'closed'; // closed by the page

export interface SocketLike {
	onopen: ((ev?: unknown) => void) | null;
	onmessage: ((ev: { data: unknown }) => void) | null;
	onclose: ((ev: { code: number; reason?: string }) => void) | null;
	onerror: ((ev?: unknown) => void) | null;
	send(data: string): void;
	close(code?: number, reason?: string): void;
}
export type SocketFactory = (url: string) => SocketLike;

export interface Timers {
	setTimeout(fn: () => void, ms: number): unknown;
	clearTimeout(handle: unknown): void;
	/** Milliseconds on a clock that only moves forward. */
	now(): number;
}

export interface ClientOptions {
	url: string;
	/** `at` of the last frame the page has seen and the `epoch` it was numbered under; asked again on every connect. */
	since: () => { at: number; epoch?: string } | null;
	onFrame: (frame: AnyFrame) => void;
	/** Called after `attach` succeeded. `resync` is true when the page must rebuild from the snapshot. */
	onAttached: (attached: AttachedRemote, resync: boolean) => void;
	/** The version the host announced in its first frame, on every connection. */
	onHello?: (version: string) => void;
	onStatus: (status: Status, detail?: string) => void;
	factory?: SocketFactory;
	timers?: Timers;
	/** Milliseconds before reconnect attempt `n` (0-based). */
	backoff?: (n: number) => number;
	/** Reconnects after a 4408 do not wait. */
	random?: () => number;
}

export class CommandError extends Error {
	constructor(
		message: string,
		/** Why the command failed, when the server says: `refused` is the access of this device. */
		readonly code?: string
	) {
		super(message);
	}
}

/** The `code` of a command that failed because the socket went away: the host may have carried on. */
export const DISCONNECTED = 'disconnected';

/** Retries stop climbing here; after the banner they go on at this pace (`steadyMs`). */
const MAX_BACKOFF_MS = 15_000;
/** A socket that stayed open this long was a real connection: the ladder starts over. */
const STABLE_OPEN_MS = 5_000;
/** No successful `attach` within this long: the socket is dead or stuck. */
const ATTACH_TIMEOUT_MS = 10_000;
/** Failed attempts in a row after which the retries settle at a steady pace (`steadyMs`). */
const STEADY_AFTER = 6;
/**
 * The page says "offline" only after this many failed attempts and `GRACE_MS`, or after
 * `GRACE_MAX_MS` whatever the attempts did: a phone that wakes up fails a few times in a second
 * before its radio is back, and that is not news.
 */
const GRACE_ATTEMPTS = 3;
const GRACE_MS = 5_000;
const GRACE_MAX_MS = 15_000;
/** Nothing heard for this long on a visible page: ask the host whether it is there. */
const QUIET_MS = 30_000;
/** Probes this close together are one probe. */
const PROBE_SHARE_MS = 1_000;

/** Whether `attempts` failures over `elapsedMs` since the first of them mean the host is out of reach. */
export function offlineNow(attempts: number, elapsedMs: number): boolean {
	return (attempts >= GRACE_ATTEMPTS && elapsedMs >= GRACE_MS) || elapsedMs >= GRACE_MAX_MS;
}

/** After the banner the retries are steady: 15 s, give or take a fifth, so pages do not line up. */
export function steadyMs(random: () => number = Math.random): number {
	return Math.round(MAX_BACKOFF_MS * (0.8 + 0.4 * random()));
}

/** Full jitter: anywhere between nothing and the ladder's step, but never a hammering retry. */
export function backoffMs(n: number, random: () => number = Math.random): number {
	return Math.max(250, Math.round(random() * Math.min(MAX_BACKOFF_MS, 300 * 2 ** n)));
}

const defaultFactory: SocketFactory = (url) => new WebSocket(url) as unknown as SocketLike;
const defaultTimers: Timers = {
	setTimeout: (fn, ms) => setTimeout(fn, ms),
	clearTimeout: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
	now: () => performance.now()
};

interface Pending {
	resolve: (data: unknown) => void;
	reject: (err: Error) => void;
}

export class RpcClient {
	status: Status = 'connecting';
	private socket: SocketLike | null = null;
	private nextId = 1;
	private pending = new Map<number, Pending>();
	private attempts = 0;
	private timer: unknown = null;
	private watchdog: unknown = null;
	private attachId: number | null = null;
	private quiet: unknown = null;
	private grace: unknown = null;
	/** When the failures began (null: the connection was good, or has not been tried yet). */
	private failingSince: number | null = null;
	/** Commands that died with a socket: their error waits until the page is offline or back. */
	private held: Pending[] = [];
	private stopped = false;
	private ready = false;
	private openedAt = 0;
	private heardAt = 0;
	private probing: { at: number; result: Promise<boolean> } | null = null;
	private readonly o: ClientOptions;

	constructor(options: ClientOptions) {
		this.o = options;
	}

	private get timers() {
		return this.o.timers ?? defaultTimers;
	}

	private set(status: Status, detail?: string) {
		this.status = status;
		// A command lost with the socket says so only once the page knows how it stands: back
		// (the caller sends it again) or out of reach.
		if (status !== 'connecting' && status !== 'reconnecting') this.flushHeld();
		this.o.onStatus(status, detail);
	}

	connect() {
		if (this.stopped) return;
		this.clearTimer();
		this.ready = false;
		this.set(this.failing());
		this.armGrace();
		const socket = (this.o.factory ?? defaultFactory)(this.o.url);
		this.socket = socket;
		socket.onmessage = (ev) => this.onMessage(socket, ev.data);
		socket.onclose = (ev) => this.onClose(socket, ev.code, ev.reason);
		socket.onerror = () => {};
		// A socket that never gets to `attach` (a proxy that accepts and says nothing) would hang.
		this.watchdog = this.timers.setTimeout(() => {
			this.watchdog = null;
			if (socket !== this.socket || this.ready) return;
			this.socket = null;
			if (this.attachId !== null) this.pending.delete(this.attachId);
			this.attachId = null;
			socket.close(4000, 'no attach');
			this.retryLater();
		}, ATTACH_TIMEOUT_MS);
	}

	/** The status of a connection that is not up: "connecting" at first, then "reconnecting", then "offline". */
	private failing(): Status {
		if (this.failingSince === null) return 'connecting';
		return offlineNow(this.attempts, this.timers.now() - this.failingSince)
			? 'offline'
			: 'reconnecting';
	}

	/** Sets a timer for the moment the grace ends, so the page says "offline" without waiting for a socket event. */
	private armGrace() {
		if (this.grace !== null) this.timers.clearTimeout(this.grace);
		this.grace = null;
		if (this.failingSince === null || this.status === 'offline') return;
		const need = this.attempts >= GRACE_ATTEMPTS ? GRACE_MS : GRACE_MAX_MS;
		const wait = Math.max(0, need - (this.timers.now() - this.failingSince));
		this.grace = this.timers.setTimeout(() => {
			this.grace = null;
			if (this.stopped || this.ready || this.failingSince === null) return;
			if (this.failing() === 'offline') this.set('offline');
			else this.armGrace();
		}, wait);
	}

	private flushHeld() {
		const held = this.held;
		this.held = [];
		for (const p of held) p.reject(new CommandError('Connection lost', DISCONNECTED));
	}

	/** Connects again at once, whatever the ladder says: the user asked. */
	retryNow() {
		if (this.stopped) return;
		this.attempts = 0;
		this.failingSince = null;
		this.reset();
	}

	/**
	 * Sends a `ping`. When the host does not answer in time the socket is replaced and this
	 * resolves false. Calls close together share one probe.
	 */
	probe(timeoutMs = 4000): Promise<boolean> {
		const now = this.timers.now();
		if (this.probing && now - this.probing.at < PROBE_SHARE_MS) return this.probing.result;
		if (!this.ready) return Promise.resolve(false);
		const result = new Promise<boolean>((resolve) => {
			const timer = this.timers.setTimeout(() => {
				resolve(false);
				this.reset();
			}, timeoutMs);
			this.send({ type: 'ping' }).then(
				() => {
					this.timers.clearTimeout(timer);
					resolve(true);
				},
				() => {
					// The socket went away: whoever dropped it is already reconnecting.
					this.timers.clearTimeout(timer);
					resolve(false);
				}
			);
		});
		this.probing = { at: now, result };
		return result;
	}

	/** While the page is visible and the host has said nothing for a while, probe once. */
	private watchQuiet(after = QUIET_MS) {
		this.quiet = this.timers.setTimeout(() => {
			this.quiet = null;
			if (!this.ready) return;
			const silent = this.timers.now() - this.heardAt;
			// Look again when the silence will have lasted QUIET_MS, not a whole period later.
			if (silent < QUIET_MS) return this.watchQuiet(QUIET_MS - silent);
			const visible = typeof document === 'undefined' || document.visibilityState === 'visible';
			if (visible) void this.probe();
			this.watchQuiet();
		}, after);
	}

	/** Schedules the next attempt, `delay` ms from now or where the ladder says. */
	private retryLater(delay?: number) {
		this.clearTimer();
		const n = this.attempts++;
		this.failingSince ??= this.timers.now();
		const wait =
			delay ??
			(this.attempts >= STEADY_AFTER
				? steadyMs(this.o.random)
				: (this.o.backoff ?? ((i) => backoffMs(i, this.o.random)))(n));
		this.set(this.failing());
		this.armGrace();
		this.timer = this.timers.setTimeout(() => this.connect(), wait);
	}

	/** A socket that stayed open long enough was a real connection: the ladder starts over. */
	private settle() {
		if (this.ready && this.timers.now() - this.openedAt >= STABLE_OPEN_MS) this.attempts = 0;
	}

	/**
	 * Reconnect now if the connection is down (the page became visible or focused again, or the
	 * network came back). The ladder and the grace before "offline" start over: what failed while
	 * the phone slept says nothing about now.
	 */
	nudge() {
		if (this.stopped || this.ready || this.timer === null) return;
		this.attempts = 0;
		this.failingSince = this.timers.now();
		this.connect();
	}

	/** Sends a command and resolves with the response's `data`. */
	send<T = unknown>(command: Command): Promise<T> {
		const socket = this.socket;
		if (!socket || !this.ready) return Promise.reject(new CommandError('Not connected'));
		return new Promise<T>((resolve, reject) => {
			const id = this.nextId++;
			this.pending.set(id, { resolve: resolve as (d: unknown) => void, reject });
			try {
				socket.send(JSON.stringify({ ...command, id }));
			} catch (e) {
				this.pending.delete(id);
				reject(new CommandError(String(e)));
			}
		});
	}

	/** Drops a socket that may be dead (a phone woke up) and connects again at once. */
	reset() {
		if (this.stopped) return;
		const s = this.socket;
		this.settle();
		this.socket = null;
		this.ready = false;
		this.failPending('Connection reset', DISCONNECTED);
		s?.close(4000, 'reset');
		this.clearTimer();
		this.connect();
	}

	close() {
		this.stopped = true;
		this.clearTimer();
		this.failPending('Closed');
		const s = this.socket;
		this.socket = null;
		this.ready = false;
		s?.close(1000, 'page closed');
		this.set('closed');
	}

	private clearTimer() {
		for (const name of ['timer', 'watchdog', 'quiet', 'grace'] as const) {
			if (this[name] !== null) this.timers.clearTimeout(this[name]);
			this[name] = null;
		}
	}

	private failPending(why: string, code?: string) {
		for (const p of this.pending.values()) {
			if (code === DISCONNECTED && !this.stopped) this.held.push(p);
			else p.reject(new CommandError(why, code));
		}
		this.pending.clear();
	}

	private rawSend(socket: SocketLike, command: object): number {
		const id = this.nextId++;
		socket.send(JSON.stringify({ ...command, id }));
		return id;
	}

	private onMessage(socket: SocketLike, data: unknown) {
		if (socket !== this.socket || typeof data !== 'string') return;
		this.heardAt = this.timers.now();
		let frame: AnyFrame & {
			id?: number;
			success?: boolean;
			error?: string;
			code?: string;
			data?: unknown;
		};
		try {
			frame = JSON.parse(data);
		} catch {
			return;
		}
		if (frame.type === 'hello') {
			this.o.onHello?.(frame.version);
			this.attach(socket);
			return;
		}
		if (frame.type === 'response') {
			const p = typeof frame.id === 'number' ? this.pending.get(frame.id) : undefined;
			if (!p) return;
			this.pending.delete(frame.id as number);
			if (frame.success) p.resolve(frame.data);
			else p.reject(new CommandError(frame.error ?? 'The command failed', frame.code));
			return;
		}
		// Frames meant for this page were dropped because it fell behind: attach again with `since`.
		if (frame.type === 'gap') return this.reset();
		this.o.onFrame(frame);
	}

	private attach(socket: SocketLike) {
		const since = this.o.since();
		const id = this.nextId++;
		this.attachId = id;
		this.pending.set(id, {
			resolve: (data) => {
				if (socket !== this.socket) return;
				const attached = data as AttachedRemote;
				// A host that does not know `since` answers without a cursor: rebuild from the snapshot.
				// A host with another epoch numbers its frames differently: `since` means nothing there.
				const resync =
					since === null ||
					attached.gap === true ||
					attached.cursor === undefined ||
					(since.epoch !== undefined && attached.epoch !== since.epoch);
				this.ready = true;
				this.failingSince = null;
				this.openedAt = this.heardAt = this.timers.now();
				// `attempts` starts over when the socket proves stable (see `settle`), not here: a socket
				// that attaches and dies at once would otherwise retry at full speed for ever.
				if (this.watchdog !== null) this.timers.clearTimeout(this.watchdog);
				this.watchdog = null;
				this.watchQuiet();
				this.set('open');
				this.o.onAttached(attached, resync);
			},
			reject: (err) => {
				if (socket !== this.socket) return;
				// Refused: no later "offline" may replace the reason shown.
				for (const name of ['watchdog', 'grace'] as const) {
					if (this[name] !== null) this.timers.clearTimeout(this[name]);
					this[name] = null;
				}
				this.set('closed', err.message);
			}
		});
		// The snapshot gives the state at attach time, so nothing needs replaying; `since` closes the
		// gap of a reconnect without it.
		const cmd: Record<string, unknown> = { type: 'attach', replay: 'none', id };
		if (since !== null) {
			cmd.since = since.at;
			if (since.epoch !== undefined) cmd.epoch = since.epoch;
		}
		socket.send(JSON.stringify(cmd));
	}

	private onClose(socket: SocketLike, code: number, reason?: string) {
		if (socket !== this.socket) return;
		this.settle();
		this.socket = null;
		this.ready = false;
		this.clearTimer();
		this.failPending('Connection lost', DISCONNECTED);
		if (this.stopped) return;
		if (code === 4401) return this.set('unauthorized', reason);
		if (code === 4403 || code === 4404) return this.set('missing', reason);
		if (code === 1000) return this.set('ended', reason);
		if (code === 1003 || code === 1009) return this.set('closed', reason);
		// 4408: the host closed us for being slow; resume at once. Anything else: back off.
		this.retryLater(code === 4408 ? 0 : undefined);
	}
}
