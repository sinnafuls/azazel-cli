// What needs the reader, from one rule: the session list's status icon, the attention inbox and the
// badge on the sidebar all read it, and so can push later. Pure, so it can be tested.
import type { SessionInfo } from '$lib/protocol';

/** The one mark a session shows, most urgent first. */
export type Mark = 'error' | 'waiting' | 'agents' | 'running' | 'unread';

/** What the reader hears for each mark. */
export const MARK_LABEL: Record<Mark, string> = {
	error: 'Failed',
	waiting: 'Needs you',
	agents: 'Sub-agents running',
	running: 'Working',
	unread: 'Finished, not read yet'
};

export interface Extra {
	/** Sub-agents at work, when the page knows better than the list does (the session on screen). */
	agents?: number;
	/** The session finished while nobody was looking. */
	unread?: boolean;
}

export function markOf(
	s: Pick<SessionInfo, 'state' | 'error' | 'agents'>,
	extra: Extra = {}
): Mark | null {
	if (
		s.state === 'interrupted' ||
		s.state === 'lost' ||
		s.state === 'failed' ||
		(s.state === 'idle' && s.error)
	)
		return 'error';
	if (s.state === 'waiting for you') return 'waiting';
	if (s.state === 'working') return (extra.agents ?? s.agents) ? 'agents' : 'running';
	return extra.unread ? 'unread' : null;
}

/** Marks that ask something of the reader (a run still going does not). */
const ASKS = new Set<Mark>(['error', 'waiting', 'unread']);

export interface Attention {
	session: SessionInfo;
	mark: Mark;
}

/** Sessions waiting on the reader, most urgent first, the oldest first within a mark. */
export function inbox(list: SessionInfo[], unread: ReadonlySet<string>): Attention[] {
	const rank = (m: Mark) => ['error', 'waiting', 'unread'].indexOf(m);
	return list
		.flatMap((session) => {
			const mark = markOf(session, { unread: unread.has(session.id) });
			return mark && ASKS.has(mark) ? [{ session, mark }] : [];
		})
		.sort(
			(a, b) =>
				rank(a.mark) - rank(b.mark) || Date.parse(a.session.started) - Date.parse(b.session.started)
		);
}

/**
 * The sessions that finished since the last look: one that was working or waiting and is idle now,
 * and that the reader is not looking at. Opening a session clears it; one that ended is forgotten.
 */
export function nextUnread(
	before: ReadonlyMap<string, string>,
	list: SessionInfo[],
	unread: ReadonlySet<string>,
	viewing: string | null
): Set<string> {
	const out = new Set<string>();
	for (const s of list) {
		if (s.id === viewing || s.state !== 'idle') continue;
		const was = before.get(s.id);
		if (unread.has(s.id) || was === 'working' || was === 'waiting for you') out.add(s.id);
	}
	return out;
}

const UNREAD_KEY = 'azazel.unread';

/** The unread ids kept by this browser, so a reload or another tab sees the same marks. */
export function loadUnread(store: Pick<Storage, 'getItem'>): Set<string> {
	try {
		const ids: unknown = JSON.parse(store.getItem(UNREAD_KEY) ?? '[]');
		return new Set(Array.isArray(ids) ? ids.filter((i) => typeof i === 'string') : []);
	} catch {
		return new Set();
	}
}

export function saveUnread(store: Pick<Storage, 'setItem'>, unread: ReadonlySet<string>) {
	try {
		store.setItem(UNREAD_KEY, JSON.stringify([...unread]));
	} catch {
		// Storage is full or blocked: the marks then last until the page is reloaded.
	}
}

export const UNREAD_STORAGE_KEY = UNREAD_KEY;
