// What the Providers pane does with the server's routes (docs/models-and-logins.md, "Signing in on
// a server"), apart from drawing it: what a row says, and the checks before a key or a code is sent.
import { api, type ProviderRow } from '$lib/api';

/** The line under a provider's name. It never says which key: the server never sends one back. */
export function status(p: ProviderRow): string {
	if (!p.signed_in) return 'Not signed in';
	return p.account ? `Signed in as ${p.account}` : 'Signed in';
}

/** The longest key the server stores, in bytes. */
export const KEY_LIMIT = 4096;

/** The key as it is sent, or why it is not: pasting often brings spaces and a line end. */
export function cleanKey(text: string): { key: string } | { error: string } {
	const key = text.trim();
	if (!key) return { error: 'Paste the key first.' };
	if (/\s/.test(key)) return { error: 'A key has no spaces or line breaks in it.' };
	if (new TextEncoder().encode(key).length > KEY_LIMIT) return { error: 'That key is too long.' };
	return { key };
}

/**
 * The id as it goes into a path. `.` and `..` would be read as parts of the path and send the call
 * to another route, so they and an empty id are refused before anything is sent.
 */
export function checkId(id: string): string {
	if (!id || id === '.' || id === '..') throw new Error('That is not a provider id.');
	return id;
}

/** A sign-in that was started: where to go, and what finishes it. */
export interface SignIn {
	provider: string;
	loginId: string;
	url: string;
}

type Calls = Pick<
	typeof api,
	| 'setProviderKey'
	| 'removeProvider'
	| 'providerLogin'
	| 'providerLoginFinish'
	| 'providerLoginStatus'
>;

/** Stores a key. The caller forgets what was typed whether or not this succeeds. */
export async function saveKey(id: string, text: string, calls: Calls = api): Promise<void> {
	const clean = cleanKey(text);
	if ('error' in clean) throw new Error(clean.error);
	await calls.setProviderKey(checkId(id), clean.key);
}

/**
 * Starts a browser sign-in. The address comes from the server and is opened by a click, so it is
 * held to a web address: nothing else can be the target of a link.
 */
export async function beginSignIn(id: string, calls: Calls = api): Promise<SignIn> {
	const begun = await calls.providerLogin(checkId(id));
	if (begun.kind === 'device') throw new Error('This sign-in shows a code: use the code button.');
	let url: URL;
	try {
		url = new URL(begun.url);
	} catch {
		throw new Error('The computer sent a sign-in address that cannot be opened.');
	}
	if (url.protocol !== 'https:' && url.protocol !== 'http:')
		throw new Error('The computer sent a sign-in address that cannot be opened.');
	return { provider: id, loginId: begun.id, url: url.href };
}

/** A device sign-in: the code to enter on `url`, until `expires` (ms since the epoch). */
export interface DeviceSignIn {
	provider: string;
	loginId: string;
	code: string;
	url: string;
	expires: number;
	interval: number;
}

/** Starts a device sign-in; the page address is held to a web address like the browser one. */
export async function beginDevice(
	id: string,
	device: boolean,
	calls: Calls = api,
	now = Date.now()
): Promise<DeviceSignIn | SignIn> {
	const begun = await calls.providerLogin(checkId(id), device ? { device: true } : {});
	if (begun.kind !== 'device') return beginUrl(id, begun);
	const url = webAddress(begun.verification_uri);
	return {
		provider: id,
		loginId: begun.id,
		code: begun.user_code,
		url,
		expires: now + begun.expires_in * 1000,
		interval: Math.max(1, begun.interval)
	};
}

function webAddress(text: string): string {
	try {
		const url = new URL(text);
		if (url.protocol === 'https:' || url.protocol === 'http:') return url.href;
	} catch {
		/* falls through */
	}
	throw new Error('The computer sent a sign-in address that cannot be opened.');
}

function beginUrl(id: string, begun: { id: string; url: string }): SignIn {
	return { provider: id, loginId: begun.id, url: webAddress(begun.url) };
}

/** Finishes it with what the browser ended up at: a code, or the whole address. */
export async function finishSignIn(s: SignIn, text: string, calls: Calls = api): Promise<void> {
	const code = text.trim();
	if (!code) throw new Error('Paste the code, or the address the sign-in page ended at.');
	await calls.providerLoginFinish(checkId(s.provider), s.loginId, code);
}

/** How a device sign-in stands; the page asks every `interval` seconds. */
export const checkDevice = (d: DeviceSignIn, calls: Calls = api) =>
	calls.providerLoginStatus(checkId(d.provider), d.loginId);

export const signOut = async (id: string, calls: Calls = api): Promise<void> =>
	calls.removeProvider(checkId(id));

/** What a call that was made for the sheet gets back: whether the sheet still waits for it. */
export interface Ticket {
	turn: number;
	provider: string;
}

/**
 * The sheet's turns. Opening it for a provider, or closing it, starts a new one; an answer that
 * comes back in an older turn belongs to a sheet that is gone, so a sign-in begun for one provider
 * never shows in the sheet of another.
 */
export class Turns {
	private turn = 0;
	private provider = '';
	/** A new turn: the sheet opened for `provider`, or closed ('' ). */
	start(provider = '') {
		this.turn++;
		this.provider = provider;
	}
	ticket(): Ticket {
		return { turn: this.turn, provider: this.provider };
	}
	/** Whether the sheet is still the one the call was made from. */
	current(t: Ticket): boolean {
		return t.turn === this.turn && t.provider === this.provider && t.provider !== '';
	}
}
