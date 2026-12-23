import { describe, expect, it } from 'vitest';
import type { AssistantItem, Item, ToolItem, UserItem } from '$lib/session/reduce';
import {
	charsPerLine,
	estimateTurnHeight,
	followScroll,
	groupParts,
	groupTurns,
	isQuiet,
	liveTailStart,
	turnWeight,
	type Follow,
	type Part,
	type Turn,
	type View
} from '$lib/transcript';

const user = (id: string, text = id): UserItem => ({
	kind: 'user',
	id,
	agent: 'lead',
	text,
	via: 'prompt',
	images: 0
});
const reply = (id: string, text: string, streaming = false): AssistantItem => ({
	kind: 'assistant',
	id,
	agent: 'lead',
	blocks: [{ index: 0, type: 'text', text }],
	streaming
});
const tool = (id: string, status: ToolItem['status'] = 'done'): ToolItem => ({
	kind: 'tool',
	id,
	agent: 'lead',
	callId: id,
	name: 'shell',
	input: {},
	argsText: '',
	status,
	live: '',
	output: '',
	imageCount: 0
});
const turnsOf = (items: Item[]) => groupTurns(groupParts(items));

describe('turns', () => {
	it('starts a turn at each message of the person, keyed by its first item', () => {
		const turns = turnsOf([
			user('u1'),
			reply('a1', 'hi'),
			tool('t1'),
			tool('t2'),
			user('u2'),
			reply('a2', 'ok')
		]);
		expect(turns.map((t) => t.id)).toEqual(['u1', 'u2']);
		expect(turns[0].parts.map((p) => p.kind)).toEqual(['user', 'assistant', 'steps']);
		expect(turns.map((t) => t.start)).toEqual([0, 3]);
	});

	it('holds what comes before the first message in a turn of its own', () => {
		const turns = turnsOf([reply('a0', 'earlier'), user('u1')]);
		expect(turns.map((t) => t.id)).toEqual(['a0', 'u1']);
	});

	it('keeps the group of tools it made when none of them changed', () => {
		const a = tool('t1');
		const b = tool('t2');
		const cache = new Map<string, Part>();
		const first = groupParts([user('u1'), a, b, user('u2'), tool('t3')], cache);
		const next = groupParts([user('u1'), a, b, user('u2'), tool('t3', 'running')], cache);
		expect(next[1]).toBe(first[1]);
		expect(next[3]).not.toBe(first[3]);
	});
});

describe('turns that older messages join', () => {
	it('keep their key when the page opened on the middle of one, so its open cards stay open', () => {
		const turns = new Map<string, Turn>();
		const tools = tool('t1');
		const a1 = reply('a1', 'later part');
		const first = groupTurns(groupParts([a1, tools, user('u2'), reply('a2', 'x')]), turns);
		expect(first.map((t) => t.id)).toEqual(['a1', 'u2']);
		const next = groupTurns(
			groupParts([
				user('u1'),
				reply('a0', 'earlier part'),
				a1,
				tools,
				user('u2'),
				reply('a2', 'x')
			]),
			turns
		);
		expect(next.map((t) => t.id)).toEqual(['a1', 'u2']);
		expect(next[0].parts.map((p) => p.id)).toEqual(['u1', 'a0', 'a1', 'steps-t1']);
	});
	it('are handed back as the same object while their parts are', () => {
		const turns = new Map<string, Turn>();
		const items: Item[] = [user('u1'), reply('a1', 'x'), user('u2'), reply('a2', 'y', true)];
		const first = groupTurns(groupParts(items), turns);
		const next = groupTurns(groupParts([...items.slice(0, 3), reply('a2', 'yy', true)]), turns);
		expect(next[0]).toBe(first[0]);
		expect(next[1]).not.toBe(first[1]);
	});
});

describe('how tall a turn is expected to be', () => {
	it('is 48 px and 23 per line, in steps of 24, and a user message stops at 15 lines', () => {
		expect(estimateTurnHeight(turnsOf([user('u', 'x')])[0])).toBe(72);
		// A bubble is narrower than the column: 35 characters to a line at 44 in the column.
		expect(estimateTurnHeight(turnsOf([user('u', 'x'.repeat(35 * 3))])[0])).toBe(120);
		const huge = estimateTurnHeight(turnsOf([user('u', 'x'.repeat(44 * 500))])[0]);
		expect(huge).toBe(Math.ceil((48 + 15 * 23) / 24) * 24);
	});
	it('grows with a reply and with each run of tools', () => {
		const small = estimateTurnHeight(turnsOf([user('u'), reply('a', 'hi')])[0]);
		const long = estimateTurnHeight(turnsOf([user('u'), reply('a', 'y'.repeat(4400))])[0]);
		const tooled = estimateTurnHeight(turnsOf([user('u'), reply('a', 'hi'), tool('t')])[0]);
		expect(long).toBeGreaterThan(small + 2000);
		expect(tooled).toBeGreaterThan(small);
	});
});

describe('how many characters fit a line', () => {
	it('follows the width of the column and the size of the type', () => {
		// 13px type in the sans face is about 7.2px a character; 15px on a phone is wider.
		expect(charsPerLine(704, 13)).toBeGreaterThan(charsPerLine(358, 13));
		expect(charsPerLine(358, 15)).toBeLessThan(charsPerLine(358, 13));
		expect(charsPerLine(358, 15)).toBeGreaterThan(30);
	});
	it('is at least 10 for a column that has not been measured', () => {
		expect(charsPerLine(0, 13)).toBe(10);
	});
	it('makes a turn on a wide column shorter than on a narrow one', () => {
		const t = turnsOf([user('u'), reply('a', 'y'.repeat(2000))])[0];
		expect(estimateTurnHeight(t, charsPerLine(704, 13))).toBeLessThan(
			estimateTurnHeight(t, charsPerLine(358, 15))
		);
	});
});

describe('which turns stay drawn', () => {
	const light = (n: number) =>
		turnsOf(Array.from({ length: n }, (_, i) => [user(`u${i}`), reply(`a${i}`, 'ok')]).flat());

	it('keeps at least the last 2 turns however small', () => {
		expect(liveTailStart(light(1))).toBe(0);
		expect(liveTailStart(light(2))).toBe(0);
	});
	it('keeps at most the last 6', () => {
		expect(liveTailStart(light(40))).toBe(34);
	});
	it('stops earlier when the last turns are heavy: weight, not a count', () => {
		const heavy = (i: number) => [
			user(`u${i}`),
			reply(`a${i}`, 'z'.repeat(6000)),
			tool(`t${i}a`),
			tool(`t${i}b`)
		];
		const turns = turnsOf([
			...light(10).flatMap((t) => t.parts as Item[]),
			...heavy(10),
			...heavy(11),
			...heavy(12)
		]);
		expect(turnWeight(turns.at(-1)!)).toBeGreaterThan(turnWeight(light(1)[0]) * 10);
		expect(turns.length - liveTailStart(turns)).toBe(2);
	});
});

describe('a turn that is not over', () => {
	it('is not quiet while a reply streams or a tool runs or waits for approval', () => {
		expect(isQuiet(turnsOf([user('u'), reply('a', 'x')])[0])).toBe(true);
		expect(isQuiet(turnsOf([user('u'), reply('a', 'x', true)])[0])).toBe(false);
		expect(isQuiet(turnsOf([user('u'), tool('t', 'running')])[0])).toBe(false);
		expect(isQuiet(turnsOf([user('u'), tool('t', 'pending')])[0])).toBe(false);
	});
});

describe('pinning to the bottom', () => {
	const at = (top: number, pinned = true, inputAt = -Infinity): Follow => ({
		pinned,
		top,
		inputAt
	});
	/** Content 1000 px tall in a view of 400: the bottom is at `top` 600. */
	const view = (top: number, now = 1000, touching = false, height = 1000): View => ({
		top,
		gap: height - top - 400,
		touching,
		now
	});

	it('lets go at the first move up of a slow drag, well within 80 px of the bottom', () => {
		const f = followScroll(at(600), view(597, 1000, true));
		expect(f.pinned).toBe(false);
		// Going on up, or being held still, does not take it back.
		expect(followScroll(f, view(590, 3000, true)).pinned).toBe(false);
		expect(followScroll(f, view(597, 3000, true)).pinned).toBe(false);
	});

	it('takes momentum after the finger lifted as the reader, however long it runs', () => {
		let f = at(600, true, 1000);
		for (let i = 1; i <= 5; i++) f = followScroll(f, view(600, 1000 + i * 300));
		// Nothing moved, so the window was not drawn out: a later move is not the reader's.
		expect(followScroll(f, view(550, 2500)).pinned).toBe(true);
		f = at(600, false, 1000);
		for (let i = 1; i <= 10; i++) f = followScroll(f, view(600 - i * 5, 1000 + i * 300));
		expect(f.pinned).toBe(false);
		expect(followScroll({ ...f, pinned: true }, view(540, 4200)).pinned).toBe(false);
	});

	it('keeps following when content shrinks or grows without input', () => {
		// Shrunk by 100: the browser clamps `top`, and there is no gap.
		expect(followScroll(at(600), view(500, 1000, false, 900)).pinned).toBe(true);
		// A skipped turn above trades its height while the reply grows: up, with a gap.
		expect(followScroll(at(600), view(560)).pinned).toBe(true);
		// Grown below.
		expect(followScroll(at(600), view(600, 1000, false, 1300)).pinned).toBe(true);
		// Even right after a tap, a clamp is not a scroll up.
		expect(followScroll(at(600, true, 990), view(500, 1000, false, 900)).pinned).toBe(true);
	});

	it('takes the bounce past the end as no move up', () => {
		const past = followScroll(at(600, true, 990), view(630));
		// Settling back while the reply grows.
		expect(followScroll(past, view(600, 1010, false, 1020)).pinned).toBe(true);
	});

	it('follows again only when the view comes down to the bottom', () => {
		const up = at(300, false, 900);
		expect(followScroll(up, view(400)).pinned).toBe(false);
		expect(followScroll(up, view(540)).pinned).toBe(false);
		expect(followScroll(up, view(580)).pinned).toBe(true);
		expect(followScroll(at(300, false), view(600)).pinned).toBe(true);
		// Moved down by the page, not by the reader, and short of the bottom.
		expect(followScroll(at(300, false), view(580)).pinned).toBe(false);
		// Content shrinking under a reader a little way up is not coming back.
		expect(followScroll(at(570, false), view(500, 1000, false, 900)).pinned).toBe(false);
	});
});
