import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import RewindSheet from '$lib/components/RewindSheet.svelte';
import type { Session } from '$lib/session/session.svelte';
import type { TreeEntry } from '$lib/session/tree';
import { ui } from '$lib/ui.svelte';

const checkpoint = (id: string, resolved: boolean): TreeEntry => ({
	id,
	kind: 'checkpoint',
	resolved
});
const prompt = (id: string, text: string): TreeEntry => ({
	id,
	kind: 'message',
	role: 'user',
	text
});
const conversation = (done: boolean) => [
	checkpoint('c1', true),
	prompt('p1', 'The first prompt'),
	checkpoint('c2', done),
	prompt('p2', 'The second prompt')
];

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
	cleanup();
	ui.rewind = null;
	vi.useRealTimers();
});

it('adds a prompt to the open list once its snapshot is done, then stops asking', async () => {
	let done = false;
	const tree = vi.fn(async () => conversation(done));
	ui.rewind = {};
	render(RewindSheet, { session: { tree } as unknown as Session });
	await vi.advanceTimersByTimeAsync(0);
	expect(screen.queryByText('The first prompt')).not.toBeNull();
	expect(screen.queryByText('The second prompt')).toBeNull();

	done = true;
	await vi.advanceTimersByTimeAsync(1000);
	expect(screen.queryByText('The second prompt')).not.toBeNull();

	const asked = tree.mock.calls.length;
	await vi.advanceTimersByTimeAsync(60_000);
	expect(tree.mock.calls.length).toBe(asked);
});

it('stops asking for a snapshot that never comes', async () => {
	const tree = vi.fn(async () => conversation(false));
	ui.rewind = {};
	render(RewindSheet, { session: { tree } as unknown as Session });
	await vi.advanceTimersByTimeAsync(120_000);
	const asked = tree.mock.calls.length;
	await vi.advanceTimersByTimeAsync(120_000);
	expect(tree.mock.calls.length).toBe(asked);
	expect(screen.queryByText('The first prompt')).not.toBeNull();
});
