// The transcript follows a streaming reply, and lets go the moment the reader moves up. The host is
// the mock one (scripts/mock-host.ts), which streams on demand and serves web/build.
import { spawn, type ChildProcess } from 'node:child_process';
import { resolve } from 'node:path';
import { test, expect, type Page } from '@playwright/test';

let host: ChildProcess;
let origin: string;

// One per test: the session must be idle for a prompt to start a reply.
test.beforeEach(async () => {
	host = spawn('bun', ['scripts/mock-host.ts', '0'], {
		cwd: resolve(import.meta.dirname, '../..'),
		// Slowed down, so that the reply still streams when the reader is done moving.
		env: { ...process.env, PORT: '0', MOCK_SPEED: '0.1' }
	});
	origin = await new Promise<string>((ok, no) => {
		let out = '';
		host.stdout!.on('data', (d) => {
			out += d;
			const m = out.match(/control link: (http:\/\/127\.0\.0\.1:\d+\/)#pair=ctl-demo/);
			if (m) ok(m[1]);
		});
		host.on('exit', () => no(new Error(`the mock host stopped: ${out}`)));
	});
});
test.afterEach(() => void host.kill());

/** The replayed tool calls fold into one row, so the page stops growing for a while. */
const STILL = { timeout: 30_000 };

const box = (page: Page) => page.locator('[data-transcript]');
const gap = (page: Page) =>
	box(page).evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight);
const height = (page: Page) => box(page).evaluate((el) => el.scrollHeight);

/** Where the newest turn starts on the screen: what the reader sees stays put while it grows. */
const place = (page: Page) =>
	box(page).evaluate(
		(el) => [...el.querySelectorAll('[data-turn]')].at(-1)!.getBoundingClientRect().top
	);

/** Moves the view as a finger does: with the touch events around it, a few px a step. */
const drag = (page: Page, by: number, lift = true) =>
	box(page).evaluate(
		async (el, [by, lift]) => {
			const frame = () => new Promise((ok) => requestAnimationFrame(() => ok(null)));
			const send = (type: string) =>
				el.dispatchEvent(
					Object.assign(new Event(type, { bubbles: true }), {
						touches: type === 'touchend' ? [] : [{}]
					})
				);
			send('touchstart');
			for (let i = 0; i < 5; i++) {
				send('touchmove');
				el.scrollTop += (by as number) / 5;
				await frame();
				await frame();
			}
			if (lift) send('touchend');
		},
		[by, lift] as const
	);

/** Momentum: the view moves on well after the last touch, with no input of its own. */
const coast = (page: Page, by: number) =>
	box(page).evaluate(async (el, by) => {
		for (let i = 0; i < 8; i++) {
			await new Promise((ok) => setTimeout(ok, 100));
			el.scrollTop += by / 8;
		}
	}, by);

/** A phone-sized page whose conversation is followed to the bottom of a reply that streams. */
async function streaming(page: Page) {
	await page.setViewportSize({ width: 390, height: 600 });
	// A touch device would be offered the install sheet, over the composer.
	await page.addInitScript(() => localStorage.setItem('azazel-install-seen', '1'));
	await page.goto(`${origin}#pair=ctl-demo`);
	await expect(page.locator('[data-session-list]').first()).toBeAttached();
	await page.goto(`${origin}s/showcase`);
	const composer = page.getByRole('combobox', { name: 'Message' });
	await composer.fill('again');
	const before = await height(page);
	// Enter is a new line on a touch screen.
	await page.getByRole('button', { name: /^Send/ }).click();
	await expect.poll(() => height(page)).toBeGreaterThan(before + 40);
	await expect.poll(() => gap(page)).toBeLessThanOrEqual(1);
}

for (const anchoring of [true, false])
	test(`a small move up while a reply streams stays${anchoring ? '' : ', without scroll anchoring'}`, async ({
		page
	}) => {
		if (!anchoring)
			// As Safari: no `overflow-anchor`, so the page keeps the reader's place itself.
			await page.addInitScript(() => {
				const supports = CSS.supports.bind(CSS);
				CSS.supports = ((a: string, b?: string) =>
					a !== 'overflow-anchor' &&
					(b === undefined ? supports(a) : supports(a, b))) as typeof CSS.supports;
			});
		await streaming(page);

		// Well within the 80 px that used to count as the bottom.
		await drag(page, -30);
		await coast(page, -30);
		const left = await place(page);
		const seen = await height(page);
		await expect.poll(() => height(page), STILL).toBeGreaterThan(seen + 40);
		expect(Math.abs((await place(page)) - left)).toBeLessThanOrEqual(1);
		const latest = page.getByRole('button', { name: 'Scroll to the latest message' });
		await expect(latest).toBeVisible();

		// Back down to the bottom by hand: it follows again.
		await drag(page, 100_000);
		await expect(latest).toHaveCount(0);
		const again = await height(page);
		await expect.poll(() => height(page), STILL).toBeGreaterThan(again);
		await expect.poll(() => gap(page)).toBeLessThanOrEqual(1);
	});

test('nothing scrolls to the bottom under a finger that is down', async ({ page }) => {
	await streaming(page);
	await drag(page, 0, false);
	const top = () => box(page).evaluate((el) => el.scrollTop);
	const held = await top();
	await expect.poll(() => gap(page)).toBeGreaterThan(40);
	// The browser may still move the view up by itself, when content shrinks.
	expect(await top()).toBeLessThanOrEqual(held);
	// Lifted without having moved: still following.
	await drag(page, 0);
	await expect.poll(() => gap(page)).toBeLessThanOrEqual(1);
});
