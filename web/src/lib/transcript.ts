// How the transcript is cut into turns, and which of them the renderer may skip while they are off
// screen (`content-visibility: auto`). Nothing here touches the DOM.
import type { Item, ToolItem } from '$lib/session/reduce';

/** Tool calls that follow one another are told as one run. */
export type Part = Exclude<Item, ToolItem> | { kind: 'steps'; id: string; tools: ToolItem[] };

/** A message of the person and what follows it, up to the next message of the person. */
export interface Turn {
	/** The id of its first part, as it was when the turn first appeared. */
	id: string;
	/** Where its first part stands among all parts. */
	start: number;
	parts: Part[];
}

/**
 * Runs of tool calls become one `steps` part. `cache` keeps the groups of the last call, so that a
 * delta in one run hands every other run back as the same object.
 */
export function groupParts(items: Item[], cache = new Map<string, Part>()): Part[] {
	const out: Part[] = [];
	const kept = new Map<string, Part>();
	let run: ToolItem[] = [];
	const flush = () => {
		if (run.length === 0) return;
		const id = `steps-${run[0].id}`;
		const old = cache.get(id);
		const same =
			old?.kind === 'steps' &&
			old.tools.length === run.length &&
			old.tools.every((t, i) => t === run[i]);
		const part: Part = same ? old : { kind: 'steps', id, tools: run };
		kept.set(id, part);
		out.push(part);
		run = [];
	};
	for (const item of items) {
		if (item.kind === 'tool') run.push(item);
		else {
			flush();
			out.push(item);
		}
	}
	flush();
	cache.clear();
	for (const [id, part] of kept) cache.set(id, part);
	return out;
}

/**
 * Cuts parts into turns. `cache` holds the turns of the last call: a turn that already existed keeps
 * its id, even when older messages were added in front of its first part (the page of history that
 * opened in the middle of a turn), so that the DOM of its open cards is kept; and it is handed back
 * as the same object when nothing in it changed.
 */
export function groupTurns(parts: Part[], cache = new Map<string, Turn>()): Turn[] {
	const turns: Turn[] = [];
	parts.forEach((part, at) => {
		const last = turns[turns.length - 1];
		if (part.kind === 'user' || !last) turns.push({ id: part.id, start: at, parts: [part] });
		else last.parts.push(part);
	});
	const out = turns.map((turn) => {
		const id = turn.parts.find((p) => cache.has(p.id))?.id ?? turn.id;
		const old = cache.get(id);
		const same =
			old &&
			old.start === turn.start &&
			old.parts.length === turn.parts.length &&
			old.parts.every((p, i) => p === turn.parts[i]);
		return same ? old : { ...turn, id };
	});
	cache.clear();
	for (const t of out) cache.set(t.id, t);
	return out;
}

// What a turn is expected to measure before it was ever drawn. `contain-intrinsic-size: auto` keeps
// the real height once it was, so this only has to be near.
const ROW_BASE_PX = 48;
const ROW_LINE_PX = 23;
const BUCKET_PX = 24;
const USER_MAX_LINES = 15;
const STEPS_PX = 36;
/** The average width of a character of the page's sans face, in ems. */
const CHAR_EM = 0.55;

/** How many characters of body text fit a line of a column `width` px wide, set at `fontPx`. */
export function charsPerLine(width: number, fontPx: number): number {
	return Math.max(10, Math.floor(width / (fontPx * CHAR_EM)));
}

/** `perLine` comes from `charsPerLine` of the measured column; 44 is a phone's. */
export function estimateTurnHeight(turn: Turn, perLine = 44): number {
	const linesOf = (text: string, per = perLine) => Math.max(1, Math.ceil(text.length / per));
	let lines = 0;
	let steps = 0;
	for (const p of turn.parts) {
		// A bubble is at most 86% of the column, less its padding.
		if (p.kind === 'user')
			lines += Math.min(linesOf(p.text, Math.floor(perLine * 0.8)), USER_MAX_LINES);
		else if (p.kind === 'assistant') for (const b of p.blocks) lines += linesOf(b.text);
		else if (p.kind === 'steps') steps++;
		else lines += 1;
	}
	// A run of tools is one closed row, however many calls are in it.
	const px = ROW_BASE_PX + lines * ROW_LINE_PX + steps * STEPS_PX;
	return Math.ceil(px / BUCKET_PX) * BUCKET_PX;
}

/** What a turn weighs when the live tail is chosen: the height it is expected to take. */
export const turnWeight = estimateTurnHeight;

/**
 * The first turn of the live tail, which is never skipped. Turns are taken from the end until they
 * weigh `budget`, at least `min` and at most `max` of them: a turn with pages of text is heavy, and a
 * count of turns would not tell.
 */
export function liveTailStart(turns: Turn[], budget = 4000, min = 2, max = 6): number {
	let weight = 0;
	for (let n = 1; n <= turns.length; n++) {
		const i = turns.length - n;
		weight += turnWeight(turns[i]);
		if (n >= max || (n >= min && weight >= budget)) return i;
	}
	return 0;
}

/** A turn is over: nothing in it streams, runs or waits for an approval. */
export function isQuiet(turn: Turn): boolean {
	return turn.parts.every((p) =>
		p.kind === 'assistant'
			? !p.streaming
			: p.kind === 'steps'
				? p.tools.every((t) => t.status !== 'running' && t.status !== 'pending')
				: true
	);
}

/** How long after a wheel, touch or pointer a scroll still counts as the reader's own. */
export const INTENT_MS = 350;
/**
 * A reader who comes down to within this of the bottom follows it again: about a line, for what
 * streamed in while they got there. More would take a finger's tremor for coming back.
 */
export const BOTTOM_PX = 24;

export interface Follow {
	/** Whether the view follows the bottom. */
	pinned: boolean;
	/** `scrollTop` as it was last seen or written. */
	top: number;
	/** When the reader last did something that scrolls. */
	inputAt: number;
}

export interface View {
	top: number;
	/** How far the bottom of the view is from the end of the content. */
	gap: number;
	/** A finger is down. */
	touching: boolean;
	now: number;
}

/**
 * What a new scroll position means. Any move of the reader's away from the bottom lets go of it at
 * once; the view follows again when it comes back down. Content that shrinks moves `top` up too, but
 * leaves no gap, and without input nothing lets go, so content changing height never unpins a reader
 * who is following. Momentum scrolls on long after the last touch: as long as it keeps moving, it is
 * still the reader's.
 */
export function followScroll(f: Follow, view: View): Follow {
	// Past the end is the bounce of a touch screen: settling back from it is not a move up.
	const top = view.top + Math.min(0, view.gap);
	const moved = top - f.top;
	const reading = view.touching || view.now - f.inputAt <= INTENT_MS;
	let pinned = f.pinned;
	if (reading && moved < 0 && view.gap > 1) pinned = false;
	else if (moved > 0 && (view.gap <= 1 || (reading && view.gap < BOTTOM_PX))) pinned = true;
	return { pinned, top, inputAt: reading && moved !== 0 ? view.now : f.inputAt };
}
