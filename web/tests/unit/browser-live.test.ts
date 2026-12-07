import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import BrowserPanel from '$lib/components/BrowserPanel.svelte';
import {
	BrowserLive,
	HOLD_HEARTBEAT_MS,
	ROOM_SETTLE_MS,
	type BrowserCommand
} from '$lib/browser/live.svelte';
import { CommandError } from '$lib/rpc/client';
import { toasts } from '$lib/toasts.svelte';
import type { BrowserState, FrameOf } from '$lib/protocol';
import type { Session } from '$lib/session/session.svelte';

const OPEN: BrowserState = {
	running: true,
	tab: 't1',
	url: 'https://example.com/',
	title: 'Example Domain'
};
const FRAME: FrameOf<'browser_frame'> = {
	type: 'browser_frame',
	tab: 't1',
	data: 'AAAA',
	width: 1280,
	height: 720,
	seq: 1
};

/** A host that answers every command with its state, and remembers what it was sent. */
function host(initial: BrowserState = OPEN, refuse?: (c: BrowserCommand) => Error | undefined) {
	let state = initial;
	const sent: BrowserCommand[] = [];
	const send = vi.fn(async (c: BrowserCommand) => {
		sent.push(c);
		const no = refuse?.(c);
		if (no) throw no;
		if (c.type === 'browser_take') state = { ...state, held: c.on, held_by_you: c.on };
		if (c.type === 'browser_open' && !state.running)
			state = { running: true, tab: 'tab-1', url: 'about:blank', title: '' };
		return state;
	});
	const live = new BrowserLive(send);
	const watches = () => sent.filter((c) => c.type === 'browser_watch').map((c) => c.on);
	/** Every `browser_watch` as it was sent, without its `type`. */
	const asked = () =>
		sent.filter((c) => c.type === 'browser_watch').map(({ type: _type, ...rest }) => rest);
	return { live, sent, watches, asked, set: (s: BrowserState) => (state = s) };
}
const settle = () => new Promise((r) => setTimeout(r, 0));

/** Just what the panel reads of a session. */
const session = (live: BrowserLive, busy = false) =>
	({ browser: live, busy }) as unknown as Session;

function setVisible(visible: boolean) {
	Object.defineProperty(document, 'visibilityState', {
		configurable: true,
		get: () => (visible ? 'visible' : 'hidden')
	});
	document.dispatchEvent(new Event('visibilitychange'));
}

afterEach(() => {
	cleanup();
	toasts.items = [];
	setVisible(true);
});

describe('holding the browser', () => {
	it('tells the host now and then that it is still there, only while it holds', async () => {
		vi.useFakeTimers();
		try {
			const { live, sent } = host();
			live.attached();
			await vi.advanceTimersByTimeAsync(0);
			const takes = () => sent.filter((c) => c.type === 'browser_take').length;
			await vi.advanceTimersByTimeAsync(HOLD_HEARTBEAT_MS * 2);
			expect(takes()).toBe(0);
			await live.take(true);
			expect(takes()).toBe(1);
			await vi.advanceTimersByTimeAsync(HOLD_HEARTBEAT_MS);
			expect(takes()).toBe(2);
			await vi.advanceTimersByTimeAsync(HOLD_HEARTBEAT_MS);
			expect(takes()).toBe(3);
			await live.take(false);
			await vi.advanceTimersByTimeAsync(HOLD_HEARTBEAT_MS * 3);
			expect(takes()).toBe(4);
		} finally {
			vi.useRealTimers();
		}
	});
});

describe('the subscription to pictures', () => {
	it('asks for pictures only once the socket is attached', async () => {
		const h = host();
		h.live.watch(true);
		await settle();
		expect(h.watches()).toEqual([]);
		h.live.attached();
		await settle();
		expect(h.watches()).toEqual([true]);
		expect(h.live.watching).toBe(true);
		expect(h.live.state).toEqual(OPEN);
	});

	it('stops when nobody looks, and forgets the picture', async () => {
		const h = host();
		h.live.attached();
		h.live.watch(true);
		await settle();
		h.live.onFrame(FRAME);
		expect(h.live.picture).toMatchObject({ width: 1280, height: 720, seq: 1 });
		expect(h.live.picture?.src).toBe('data:image/jpeg;base64,AAAA');
		h.live.watch(false);
		await settle();
		expect(h.watches()).toEqual([true, false]);
		expect(h.live.watching).toBe(false);
		expect(h.live.picture).toBeNull();
		// A picture that was on its way is not shown.
		h.live.onFrame({ ...FRAME, seq: 2 });
		expect(h.live.picture).toBeNull();
	});

	it('sends nothing when it is asked for what it already has', async () => {
		const h = host();
		h.live.attached();
		h.live.watch(true);
		h.live.watch(true);
		await settle();
		h.live.watch(false);
		h.live.watch(false);
		await settle();
		expect(h.watches()).toEqual([true, false]);
	});

	it('ends in what was asked for last, however fast it changed', async () => {
		const h = host();
		h.live.attached();
		h.live.watch(true);
		h.live.watch(false);
		h.live.watch(true);
		await settle();
		expect(h.live.watching).toBe(true);
		expect(h.watches().at(-1)).toBe(true);
	});

	it('watches while at least one part of the page shows the browser', async () => {
		const h = host();
		h.live.attached();
		const a = h.live.want();
		const b = h.live.want();
		await settle();
		a();
		a();
		await settle();
		expect(h.watches()).toEqual([true]);
		b();
		await settle();
		expect(h.watches()).toEqual([true, false]);
	});

	it('asks again after a reconnect, since the new socket has no subscription', async () => {
		const h = host();
		h.live.attached();
		h.live.watch(true);
		await settle();
		h.live.detached();
		expect(h.live.watching).toBe(false);
		h.live.attached();
		await settle();
		expect(h.watches()).toEqual([true, true]);
	});

	it('lets go of a take-over when the socket goes, as the host does', async () => {
		const h = host();
		h.live.attached();
		await h.live.take(true);
		expect(h.live.state?.held_by_you).toBe(true);
		h.live.detached();
		expect(h.live.state).toMatchObject({ running: true, held: false, held_by_you: false });
	});

	it('knows a device that may not watch, and does not ask over and over', async () => {
		const h = host(OPEN, (c) =>
			c.type === 'browser_watch'
				? new CommandError('A view link cannot watch.', 'refused')
				: undefined
		);
		h.live.attached();
		h.live.watch(true);
		await settle();
		expect(h.live.denied).toBe(true);
		expect(h.live.error).toBeNull();
		h.live.watch(true);
		await settle();
		expect(h.watches()).toEqual([true]);
	});

	it('says why a command failed, and clears it when the next one works', async () => {
		let fail = true;
		const h = host(OPEN, (c) =>
			c.type === 'browser_take' && fail ? new CommandError('another device has it') : undefined
		);
		h.live.attached();
		expect(await h.live.take(true)).toBe(false);
		expect(h.live.error).toBe('another device has it');
		expect(h.live.working).toBe(false);
		fail = false;
		expect(await h.live.take(true)).toBe(true);
		expect(h.live.error).toBeNull();
	});

	it('drops the picture when the browser closes, and keeps only the state of a state frame', () => {
		const h = host();
		h.live.watch(true);
		h.live.onFrame(FRAME);
		h.live.onState({ type: 'browser_state', at: 12, running: false } as BrowserState);
		expect(h.live.picture).toBeNull();
		expect(h.live.state).toEqual({ running: false });
	});
});

describe('the room the picture has', () => {
	it('is told with the watch, and again when it changes', async () => {
		const h = host();
		h.live.attached();
		h.live.fit({ width: 360, height: 1300 });
		// Nobody watches yet: there is nothing to lay out for.
		await settle();
		expect(h.asked()).toEqual([]);
		h.live.watch(true);
		await settle();
		expect(h.asked()).toEqual([{ on: true, width: 360, height: 1300 }]);
		// The same room is not told twice; another one is, in whole CSS pixels.
		h.live.fit({ width: 360, height: 1300 });
		await settle();
		expect(h.asked()).toHaveLength(1);
		h.live.fit({ width: 359.6, height: 1251.2 });
		await settle();
		expect(h.asked().at(-1)).toEqual({ on: true, width: 360, height: 1251 });
		expect(h.asked()).toHaveLength(2);
		expect(h.live.watching).toBe(true);
	});

	it('is told once more to a new socket, and never with a watch that stops', async () => {
		const h = host();
		h.live.attached();
		h.live.fit({ width: 800, height: 500 });
		h.live.watch(true);
		await settle();
		h.live.detached();
		h.live.attached();
		await settle();
		h.live.watch(false);
		await settle();
		expect(h.asked()).toEqual([
			{ on: true, width: 800, height: 500 },
			{ on: true, width: 800, height: 500 },
			{ on: false }
		]);
		// Watching again says it again: the host forgot it with the watch.
		h.live.watch(true);
		await settle();
		expect(h.asked().at(-1)).toEqual({ on: true, width: 800, height: 500 });
	});

	it('is taken back with a watch that names none, and a room with no size is none', async () => {
		const h = host();
		h.live.attached();
		h.live.watch(true);
		h.live.fit({ width: 800, height: 500 });
		await settle();
		h.live.fit({ width: 0, height: 500 });
		await settle();
		h.live.fit(null);
		await settle();
		expect(h.asked()).toEqual([{ on: true }, { on: true, width: 800, height: 500 }, { on: true }]);
	});

	describe('as the panel measures it', () => {
		/** A `ResizeObserver` the test fires, and the size the boxes it observes then have. */
		let fire: (() => void)[] = [];
		const size = { width: 0, height: 0 };
		const sized = (width: number, height: number) => {
			Object.assign(size, { width, height });
			for (const f of fire) f();
		};
		const real = {
			observer: globalThis.ResizeObserver,
			width: Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth'),
			height: Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
		};
		beforeEach(() => {
			fire = [];
			Object.assign(size, { width: 0, height: 0 });
			globalThis.ResizeObserver = class {
				private readonly run: () => void;
				constructor(cb: ResizeObserverCallback) {
					this.run = () => cb([], this as unknown as ResizeObserver);
				}
				observe() {
					fire.push(this.run);
				}
				unobserve() {}
				disconnect() {
					fire = fire.filter((f) => f !== this.run);
				}
			} as unknown as typeof ResizeObserver;
			for (const side of ['width', 'height'] as const)
				Object.defineProperty(
					HTMLElement.prototype,
					side === 'width' ? 'clientWidth' : 'clientHeight',
					{
						configurable: true,
						get(this: HTMLElement) {
							return this.hasAttribute('data-browser-picture') ? size[side] : 0;
						}
					}
				);
			vi.useFakeTimers();
		});
		afterEach(() => {
			vi.useRealTimers();
			globalThis.ResizeObserver = real.observer;
			if (real.width) Object.defineProperty(HTMLElement.prototype, 'clientWidth', real.width);
			if (real.height) Object.defineProperty(HTMLElement.prototype, 'clientHeight', real.height);
		});
		const flush = () => vi.advanceTimersByTimeAsync(0);

		it('tells the first size at once and a later one when it has settled', async () => {
			const h = host();
			h.live.attached();
			render(BrowserPanel, { session: session(h.live), canControl: true, fill: true });
			await flush();
			expect(h.asked()).toEqual([{ on: true }]);
			// A box that is not laid out yet says nothing.
			sized(0, 0);
			await flush();
			expect(h.asked()).toHaveLength(1);
			sized(360, 1252);
			await flush();
			expect(h.asked().at(-1)).toEqual({ on: true, width: 360, height: 1252 });
			// A pane that is dragged: only where it stops is told.
			sized(400, 1252);
			await vi.advanceTimersByTimeAsync(ROOM_SETTLE_MS - 50);
			sized(520, 1252);
			await vi.advanceTimersByTimeAsync(ROOM_SETTLE_MS - 50);
			expect(h.asked()).toHaveLength(2);
			await vi.advanceTimersByTimeAsync(50);
			expect(h.asked()).toHaveLength(3);
			expect(h.asked().at(-1)).toEqual({ on: true, width: 520, height: 1252 });
		});

		it('says no size from a device that may only watch', async () => {
			const h = host();
			h.live.attached();
			render(BrowserPanel, { session: session(h.live), canControl: false, fill: true });
			await flush();
			sized(360, 1252);
			await vi.advanceTimersByTimeAsync(ROOM_SETTLE_MS);
			expect(h.asked()).toEqual([{ on: true }]);
		});
	});
});

describe('the panel and the visibility of the page', () => {
	it('watches while its tab is shown and the page is visible, and stops otherwise', async () => {
		const h = host();
		h.live.attached();
		const view = render(BrowserPanel, { session: session(h.live), canControl: true, active: true });
		await vi.waitFor(() => expect(h.watches()).toEqual([true]));

		// The phone is locked, or another tab of the device's browser is in front.
		setVisible(false);
		await vi.waitFor(() => expect(h.watches()).toEqual([true, false]));
		setVisible(true);
		await vi.waitFor(() => expect(h.watches()).toEqual([true, false, true]));

		// Another tab of the right pane is chosen.
		await view.rerender({ active: false });
		await vi.waitFor(() => expect(h.watches()).toEqual([true, false, true, false]));
		// Coming back to a hidden page does not start it.
		setVisible(false);
		await view.rerender({ active: true });
		await settle();
		expect(h.watches()).toEqual([true, false, true, false]);
		setVisible(true);
		await vi.waitFor(() => expect(h.watches()).toEqual([true, false, true, false, true]));
	});

	it('never asks for pictures while its tab is not the one shown', async () => {
		const h = host();
		h.live.attached();
		render(BrowserPanel, { session: session(h.live), canControl: true, active: false });
		await settle();
		expect(h.watches()).toEqual([]);
	});

	it('stops watching when it leaves the page', async () => {
		const h = host();
		h.live.attached();
		const view = render(BrowserPanel, { session: session(h.live), canControl: true });
		await vi.waitFor(() => expect(h.watches()).toEqual([true]));
		view.unmount();
		await vi.waitFor(() => expect(h.watches()).toEqual([true, false]));
	});
});

describe('what the panel shows', () => {
	const shown = async (state: BrowserState, canControl: boolean, busy = false) => {
		const h = host(state);
		h.live.attached();
		render(BrowserPanel, { session: session(h.live, busy), canControl });
		await vi.waitFor(() => expect(h.live.state).not.toBeNull());
		await settle();
		return h;
	};
	const status = () => screen.getByRole('status').textContent?.trim();
	/** What a field is asked before it is edited; false when the field refused the edit. */
	const beforeInput = (el: Element, init: InputEventInit) =>
		fireEvent(el, new InputEvent('beforeinput', { bubbles: true, cancelable: true, ...init }));

	it('opens the browser on a blank page from the empty state', async () => {
		const h = await shown({ running: false }, true);
		await fireEvent.click(screen.getByRole('button', { name: 'Open' }));
		await vi.waitFor(() =>
			expect(screen.getByRole('heading', { name: 'Blank page' })).toBeTruthy()
		);
		expect(h.sent).toContainEqual({ type: 'browser_open' });
		expect(status()).toBe('Watching');
		expect(screen.queryByRole('button', { name: 'Open' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Take over' })).toBeTruthy();
	});

	it('says why the browser did not open, beside the button', async () => {
		const h = host({ running: false }, (c) =>
			c.type === 'browser_open'
				? new CommandError('no Chromium-based browser found; set [browser] path')
				: undefined
		);
		h.live.attached();
		render(BrowserPanel, { session: session(h.live), canControl: true });
		await vi.waitFor(() => expect(h.live.state).not.toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: 'Open' }));
		await vi.waitFor(() =>
			expect(screen.getByRole('alert').textContent).toContain('no Chromium-based browser found')
		);
		expect((screen.getByRole('button', { name: 'Open' }) as HTMLButtonElement).disabled).toBe(
			false
		);
	});

	it('says that no browser is open, and still offers the sign-in', async () => {
		await shown({ running: false }, true);
		expect(screen.getByRole('button', { name: 'Open' })).toBeTruthy();
		expect(screen.queryByRole('status')).toBeNull();
		expect(screen.getByText('The agent has no browser open')).toBeTruthy();
		// Nothing stands in for a picture there is none of.
		expect(screen.queryByText('Waiting for the first picture…')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Take over' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Sign in' })).toBeTruthy();
	});

	it('shows the title, the address and the picture of the page the agent is on', async () => {
		const h = await shown(OPEN, true, true);
		expect(status()).toBe('Working');
		expect(screen.getByRole('heading', { name: 'Example Domain' })).toBeTruthy();
		expect(screen.getByText('https://example.com/')).toBeTruthy();
		// Until the first picture arrives its place says so.
		expect(screen.queryByRole('img')).toBeNull();
		expect(screen.getByText('Waiting for the first picture…')).toBeTruthy();
		h.live.onFrame(FRAME);
		await vi.waitFor(() => expect(screen.getByRole('img')).toBeTruthy());
		expect(screen.queryByText('Waiting for the first picture…')).toBeNull();
		expect((screen.getByRole('img') as HTMLImageElement).alt).toContain('Example Domain');
	});

	it('calls a tab that has gone nowhere a blank page, not an untitled one', async () => {
		// A browser that was opened to sign in before the agent opened a page.
		await shown({ running: true, tab: 'tab-1', url: 'about:blank', title: '' }, true, false);
		expect(screen.getByRole('heading', { name: 'Blank page' })).toBeTruthy();
		expect(screen.getByText('about:blank')).toBeTruthy();
		expect(screen.getByText('Waiting for the first picture…')).toBeTruthy();
	});

	it('says watching when the agent is idle', async () => {
		await shown(OPEN, true, false);
		expect(status()).toBe('Watching');
	});

	it('hides taking over and signing in from a device that may only view', async () => {
		await shown(OPEN, false);
		expect(status()).toBe('Watching');
		expect(screen.queryByRole('button', { name: 'Take over' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Hand back' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Sign in' })).toBeNull();
		expect(screen.queryByRole('textbox', { name: 'Address' })).toBeNull();
		expect(screen.queryByRole('application')).toBeNull();
	});

	it('hides them from a view device when no browser is open too', async () => {
		await shown({ running: false }, false);
		expect(screen.queryByRole('button')).toBeNull();
	});

	it('tells a view device that may not watch why it sees nothing', async () => {
		const h = host(OPEN, () => new CommandError('A view link cannot watch.', 'refused'));
		h.live.attached();
		render(BrowserPanel, { session: session(h.live), canControl: false });
		await vi.waitFor(() => expect(screen.getByText('Watching needs a control link')).toBeTruthy());
		expect(screen.queryByRole('button')).toBeNull();
		expect(screen.queryByRole('status')).toBeNull();
	});

	it('takes over and hands back, with the address field only while holding', async () => {
		const h = await shown(OPEN, true);
		await fireEvent.click(screen.getByRole('button', { name: 'Take over' }));
		await vi.waitFor(() => expect(status()).toBe('Holding'));
		expect(h.sent).toContainEqual({ type: 'browser_take', on: true });
		expect(screen.queryByRole('button', { name: 'Take over' })).toBeNull();
		// The keyboard is on a field inside the picture, so that a phone shows its keyboard.
		const picture = screen.getByRole('application');
		const keys = screen.getByRole('textbox', { name: "Type into the agent's page" });
		expect(picture.contains(keys)).toBe(true);
		await vi.waitFor(() => expect(document.activeElement).toBe(keys));
		expect((screen.getByRole('textbox', { name: 'Address' }) as HTMLInputElement).value).toBe(
			'https://example.com/'
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Hand back' }));
		await vi.waitFor(() => expect(status()).toBe('Watching'));
		expect(h.sent).toContainEqual({ type: 'browser_take', on: false });
		expect(screen.queryByRole('application')).toBeNull();
		expect(screen.queryByRole('textbox')).toBeNull();
	});

	it('cannot take over what another device holds', async () => {
		await shown({ ...OPEN, held: true, held_by_you: false }, true);
		expect(status()).toBe('Held elsewhere');
		expect((screen.getByRole('button', { name: 'Take over' }) as HTMLButtonElement).disabled).toBe(
			true
		);
	});

	it('sends keys over the picture to the page while holding, and none before', async () => {
		const h = await shown(OPEN, true);
		const inputs = () => h.sent.filter((c) => c.type === 'browser_input').map((c) => c.input);
		await fireEvent.click(screen.getByRole('button', { name: 'Take over' }));
		const keys = (await vi.waitFor(() =>
			screen.getByRole('textbox', { name: "Type into the agent's page" })
		)) as HTMLInputElement;
		// A character goes as the text the field is given for its key, once, and stays out of the field.
		for (const ch of 'hi') {
			await fireEvent.keyDown(keys, { key: ch });
			const entered = await beforeInput(keys, { inputType: 'insertText', data: ch });
			expect(entered, 'the field refuses the character').toBe(false);
		}
		await fireEvent.keyDown(keys, { key: 'Enter' });
		await vi.waitFor(() =>
			expect(inputs()).toEqual([
				{ kind: 'text', text: 'hi' },
				{ kind: 'key', keys: 'Enter' }
			])
		);
		expect(keys.value).toBe('');
		// Shift+Escape leaves the picture for the button that hands back, and is not sent.
		await fireEvent.keyDown(keys, { key: 'Escape', shiftKey: true });
		expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Hand back' }));
		expect(inputs()).toHaveLength(2);
	});

	it('sends what a dead key, an input method and a keyboard without keys type, once each', async () => {
		const h = await shown(OPEN, true);
		const inputs = () => h.sent.filter((c) => c.type === 'browser_input').map((c) => c.input);
		await fireEvent.click(screen.getByRole('button', { name: 'Take over' }));
		const keys = (await vi.waitFor(() =>
			screen.getByRole('textbox', { name: "Type into the agent's page" })
		)) as HTMLInputElement;

		// A dead key is no key of its own; the key after it types the letter with its accent.
		await fireEvent.keyDown(keys, { key: 'Dead' });
		await fireEvent.keyDown(keys, { key: 'e' });
		await beforeInput(keys, { inputType: 'insertText', data: 'é' });
		await vi.waitFor(() => expect(inputs()).toEqual([{ kind: 'text', text: 'é' }]));

		// An input method: its keys and what it shows while composing are not sent; what it made is.
		await fireEvent.compositionStart(keys);
		await fireEvent.keyDown(keys, { key: 'Process', keyCode: 229, isComposing: true });
		await beforeInput(keys, { inputType: 'insertCompositionText', data: 'にほ' });
		keys.value = 'にほ';
		await fireEvent.input(keys, { inputType: 'insertCompositionText', isComposing: true });
		await fireEvent.keyDown(keys, { key: 'Enter', keyCode: 229, isComposing: true });
		expect(inputs()).toHaveLength(1);
		keys.value = '日本';
		await fireEvent.compositionEnd(keys, { data: '日本' });
		expect(keys.value).toBe('');
		// Some browsers report the composed text once more, as an edit of the field that now has it.
		keys.value = '日本';
		await fireEvent.input(keys, { inputType: 'insertCompositionText', data: '日本' });
		expect(keys.value).toBe('');
		await vi.waitFor(() =>
			expect(inputs()).toEqual([
				{ kind: 'text', text: 'é' },
				{ kind: 'text', text: '日本' }
			])
		);

		// A phone's keyboard: no key that says what it is, only the edit it would make.
		await fireEvent.keyDown(keys, { key: 'Unidentified', keyCode: 229 });
		await beforeInput(keys, { inputType: 'insertText', data: 'ok' });
		await beforeInput(keys, { inputType: 'deleteContentBackward' });
		await beforeInput(keys, { inputType: 'insertLineBreak' });
		// Text that got into the field past `beforeinput` goes to the page too, and out of the field.
		keys.value = 'x';
		await fireEvent.input(keys, { inputType: 'insertText', data: 'x' });
		expect(keys.value).toBe('');
		// An edit the field cannot refuse is sent once, though the field reports it twice.
		const entered = await beforeInput(keys, {
			inputType: 'insertText',
			data: 'y',
			cancelable: false
		});
		expect(entered, 'the field could not refuse it').toBe(true);
		keys.value = 'y';
		await fireEvent.input(keys, { inputType: 'insertText', data: 'y' });
		expect(keys.value).toBe('');
		await vi.waitFor(() =>
			expect(inputs().slice(2)).toEqual([
				{ kind: 'text', text: 'ok' },
				{ kind: 'key', keys: 'Backspace' },
				{ kind: 'key', keys: 'Enter' },
				{ kind: 'text', text: 'xy' }
			])
		);
		// Nothing of it is anywhere on this page: not in the field, not in the note for the agent.
		expect(document.body.textContent).not.toMatch(/é|日本|ok/);
	});

	it('opens what is typed into the address field, and refuses what is no address', async () => {
		const h = await shown(OPEN, true);
		await fireEvent.click(screen.getByRole('button', { name: 'Take over' }));
		const field = (await vi.waitFor(() =>
			screen.getByRole('textbox', { name: 'Address' })
		)) as HTMLInputElement;
		const form = field.closest('form') as HTMLFormElement;
		await fireEvent.input(field, { target: { value: 'two words' } });
		await fireEvent.submit(form);
		expect(screen.getByRole('alert').textContent).toContain('Enter a web address');
		expect(h.sent.some((c) => c.type === 'browser_input')).toBe(false);

		await fireEvent.input(field, { target: { value: 'example.org/docs' } });
		await fireEvent.submit(form);
		await vi.waitFor(() =>
			expect(h.sent).toContainEqual({
				type: 'browser_input',
				input: { kind: 'navigate', url: 'https://example.org/docs' }
			})
		);
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('lists the tabs and switches, closes and opens them', async () => {
		const tabs = [
			{ name: 'tab-1', title: 'Docs', url: 'https://example.com/' },
			{ name: 'tab-2', url: 'https://example.org/x' }
		];
		const h = await shown({ ...OPEN, tab: 'tab-1', tabs }, true);
		expect(screen.getByRole('tab', { name: 'Docs' }).getAttribute('aria-selected')).toBe('true');
		await fireEvent.click(screen.getByRole('tab', { name: 'example.org' }));
		await vi.waitFor(() =>
			expect(h.sent).toContainEqual({ type: 'browser_tab', action: 'switch', tab: 'tab-2' })
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Close tab Docs' }));
		await vi.waitFor(() =>
			expect(h.sent).toContainEqual({ type: 'browser_tab', action: 'close', tab: 'tab-1' })
		);
		await fireEvent.click(screen.getByRole('button', { name: 'New tab' }));
		await vi.waitFor(() => expect(h.sent).toContainEqual({ type: 'browser_tab', action: 'new' }));
	});

	it('opens the sign-in window on the host and says where it is', async () => {
		const h = await shown(OPEN, true);
		await fireEvent.click(screen.getByRole('button', { name: 'Sign in' }));
		await vi.waitFor(() => expect(toasts.items).toHaveLength(1));
		expect(h.sent).toContainEqual({ type: 'browser_sign_in' });
		expect(toasts.items[0].text).toContain('window on the computer that runs azazel');
	});
});

import { tabLabel } from '$lib/browser/input';
describe('tabLabel', () => {
	it('prefers the title, then the host, then the name', () => {
		expect(tabLabel({ name: 'tab-1', title: ' Docs ' })).toBe('Docs');
		expect(tabLabel({ name: 'tab-1', title: '', url: 'https://example.com/a' })).toBe(
			'example.com'
		);
		expect(tabLabel({ name: 'tab-2', url: 'about:blank' })).toBe('tab-2');
	});
});
