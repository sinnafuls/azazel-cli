import { expect, test } from 'vitest';
import type { Member } from '$lib/protocol';
import { liveAgents } from './reduce';

const m = (id: string, state: string) => ({ id, state }) as Member;

test('liveAgents counts working sub-agents and never the lead', () => {
	const live = liveAgents([
		m('lead', 'running'),
		m('a', 'running'),
		m('b', 'queued'),
		m('c', 'waiting for approval'),
		m('d', 'done'),
		m('e', 'failed')
	]);
	expect(live.map((x) => x.id)).toEqual(['a', 'b', 'c']);
});
