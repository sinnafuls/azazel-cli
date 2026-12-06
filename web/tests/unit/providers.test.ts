import { describe, expect, it } from 'vitest';
import {
	KEY_LIMIT,
	Turns,
	beginSignIn,
	cleanKey,
	finishSignIn,
	saveKey,
	signOut,
	status
} from '$lib/components/settings/providers';

/** The server's calls, recording what each was sent. */
function server(url = 'https://example.test/authorize?state=1') {
	const sent: unknown[][] = [];
	return {
		sent,
		setProviderKey: async (...a: unknown[]) => void sent.push(['key', ...a]),
		removeProvider: async (...a: unknown[]) => void sent.push(['remove', ...a]),
		providerLogin: async (...a: unknown[]) => (sent.push(['login', ...a]), { id: 'L1', url }),
		providerLoginFinish: async (...a: unknown[]) => void sent.push(['finish', ...a]),
		providerLoginStatus: async (...a: unknown[]) => (
			sent.push(['status', ...a]),
			{ status: 'pending' as const }
		)
	};
}

describe('the providers pane', () => {
	it('says who is signed in, and never which key', () => {
		expect(status({ id: 'a', name: 'A', signed_in: false })).toBe('Not signed in');
		expect(status({ id: 'a', name: 'A', signed_in: true })).toBe('Signed in');
		expect(status({ id: 'a', name: 'A', signed_in: true, account: 'work' })).toBe(
			'Signed in as work'
		);
	});

	it('sends a pasted key without the spaces and the line end around it', async () => {
		const s = server();
		await saveKey('openrouter', '  sk-abc123\n', s);
		expect(s.sent).toEqual([['key', 'openrouter', 'sk-abc123']]);
	});

	it('sends nothing for a key that is empty, broken in two or too long', async () => {
		const s = server();
		await expect(saveKey('p', '   ', s)).rejects.toThrow('Paste the key first.');
		await expect(saveKey('p', 'sk-a bc', s)).rejects.toThrow(/no spaces/);
		await expect(saveKey('p', 'k'.repeat(KEY_LIMIT + 1), s)).rejects.toThrow(/too long/);
		expect(s.sent).toEqual([]);
		// The limit is the server's, in bytes: the longest key it takes passes.
		expect(cleanKey('k'.repeat(KEY_LIMIT))).toEqual({ key: 'k'.repeat(KEY_LIMIT) });
		expect(cleanKey('é'.repeat(KEY_LIMIT / 2 + 1))).toEqual({ error: 'That key is too long.' });
	});

	it('finishes a sign-in under the provider and the id it began with', async () => {
		const s = server();
		const begun = await beginSignIn('anthropic', s);
		expect(begun).toEqual({
			provider: 'anthropic',
			loginId: 'L1',
			url: 'https://example.test/authorize?state=1'
		});
		await finishSignIn(begun, ' http://localhost:1455/callback?code=xyz \n', s);
		expect(s.sent).toEqual([
			['login', 'anthropic'],
			['finish', 'anthropic', 'L1', 'http://localhost:1455/callback?code=xyz']
		]);
		await expect(finishSignIn(begun, '  ', s)).rejects.toThrow(/Paste the code/);
		expect(s.sent).toHaveLength(2);
	});

	it('opens only a web address as the sign-in page', async () => {
		for (const url of ['javascript:alert(1)', 'data:text/html,x', 'not an address', ''])
			await expect(beginSignIn('p', server(url))).rejects.toThrow(/cannot be opened/);
	});

	it('refuses an id that would leave the route, before anything is sent', async () => {
		const s = server();
		for (const id of ['', '.', '..']) {
			await expect(saveKey(id, 'sk-abc', s)).rejects.toThrow('That is not a provider id.');
			await expect(beginSignIn(id, s)).rejects.toThrow('That is not a provider id.');
			await expect(signOut(id, s)).rejects.toThrow('That is not a provider id.');
			await expect(
				finishSignIn({ provider: id, loginId: 'L1', url: 'https://x.test/' }, 'code', s)
			).rejects.toThrow('That is not a provider id.');
		}
		expect(s.sent).toEqual([]);
		// A dot inside an id is the server's to judge.
		await signOut('a.b', s);
		expect(s.sent).toEqual([['remove', 'a.b']]);
	});

	it('keeps an answer only for the sheet that asked', () => {
		const turns = new Turns();
		turns.start('anthropic');
		const forA = turns.ticket();
		expect(turns.current(forA)).toBe(true);
		// The sheet moved to another provider while the call for the first was out.
		turns.start('openai');
		expect(turns.current(forA)).toBe(false);
		const forB = turns.ticket();
		expect(turns.current(forB)).toBe(true);
		// Closed, then opened again for the same provider: an answer from before is still old.
		turns.start();
		expect(turns.current(forB)).toBe(false);
		turns.start('openai');
		expect(turns.current(forB)).toBe(false);
		expect(turns.current(turns.ticket())).toBe(true);
		// A closed sheet takes no answer at all.
		turns.start();
		expect(turns.current(turns.ticket())).toBe(false);
	});
});
