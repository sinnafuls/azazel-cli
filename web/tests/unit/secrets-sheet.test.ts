import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import SecretsSheet from '$lib/components/SecretsSheet.svelte';

const request = {
	kind: 'ui' as const,
	id: 'ui_1',
	agent: 'lead',
	frame: {
		type: 'ui_request' as const,
		request_id: 'ui_1',
		kind: 'secrets' as const,
		purpose: 'Call the billing API',
		path: '/work/project/.env',
		fields: [
			{ name: 'BILLING_KEY', description: 'From the dashboard', redact: true },
			{ name: 'BILLING_ID', redact: false }
		],
		warnings: ['git does not ignore this file: it could be committed by accident']
	}
};
/** Built at run time: nothing that looks like a secret is written down. */
const typed = ['value', Date.now().toString(36)].join('-');

afterEach(() => {
	// Closing a sheet that was sent starts a timer that reads `document`: run it now, not after the
	// environment is gone.
	vi.useFakeTimers();
	cleanup();
	vi.runAllTimers();
	vi.useRealTimers();
	localStorage.clear();
	sessionStorage.clear();
});

function mount() {
	const onanswer = vi.fn(async () => {});
	render(SecretsSheet, { request, canControl: true, onanswer });
	const input = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
	return { onanswer, input };
}

describe('the credentials form', () => {
	it('hides what is typed until asked, sends one value per field and keeps none', async () => {
		const { onanswer, input } = mount();
		expect(screen.getByText('/work/project/.env')).toBeTruthy();
		expect(screen.getByText(/does not ignore this file/)).toBeTruthy();
		const key = input('BILLING_KEY');
		expect(key.type).toBe('password');
		expect(key.getAttribute('autocomplete')).toBe('new-password');

		const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save to file' });
		await fireEvent.input(key, { target: { value: typed } });
		expect(save.disabled).toBe(true);
		await fireEvent.input(input('BILLING_ID'), { target: { value: 'two' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Show BILLING_KEY' }));
		expect(input('BILLING_KEY').type).toBe('text');
		await fireEvent.click(screen.getByRole('button', { name: 'Hide BILLING_KEY' }));
		expect(input('BILLING_KEY').type).toBe('password');

		await fireEvent.click(save);
		expect(onanswer).toHaveBeenCalledWith([typed, 'two']);
		expect(input('BILLING_KEY').value).toBe('');
		expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(typed);
		expect(document.body.innerHTML).not.toContain(typed);
	});

	it('shows the path before what the model wrote, and which value is not hidden', () => {
		mount();
		const shown = document.body.textContent ?? '';
		expect(shown.indexOf('/work/project/.env')).toBeLessThan(shown.indexOf(request.frame.purpose));
		expect(screen.getAllByText(/Not hidden: the model may see/)).toHaveLength(1);
	});

	it('answers null when cancelled', async () => {
		const { onanswer } = mount();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(onanswer).toHaveBeenCalledWith(null);
	});
});
