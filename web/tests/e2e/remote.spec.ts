import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { execSync } from 'node:child_process';
import type { Locator, WebSocketRoute } from '@playwright/test';
import {
	test,
	expect,
	Stack,
	agentBrowserFound,
	browses,
	resumeEarlier,
	serve,
	openPane,
	ServeStack,
	type Page
} from './stack';

const FINAL = 'Wrote and verified hello.txt.';

/**
 * The script's closing text claims success whatever the tools did, so a test that waits for it also
 * checks that no tool card failed and that the file is on disk (the project is new for every stack).
 */
async function ranCleanly(page: Page, stack: Stack, dir = stack.project) {
	await expect(page.getByRole('paragraph').filter({ hasText: FINAL })).toBeVisible();
	await expect(page.locator('[data-status="error"]')).toHaveCount(0);
	expect(stack.hello(dir)).toBe('hello from azazel\n');
}

test('joining after a failed run shows the error, including after reload', async ({ page }) => {
	const stack = new Stack();
	try {
		await stack.start('auto', true);
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible a').first().click();
		const error = page.getByText('invalid request: Test account has no quota', { exact: true });
		await expect(error).toBeVisible();
		await page.reload();
		await expect(error).toBeVisible();
	} finally {
		await stack.stop();
	}
});

test('pairing from the link signs the device in and lists the session', async ({ page, auto }) => {
	await page.goto(auto.pair);
	const list = page.locator('[data-session-list]:visible').first();
	await expect(list.getByRole('link')).toHaveCount(1);
	// The secret does not stay in the address bar.
	expect(page.url()).not.toContain('pair=');
	// A reload keeps the device signed in: the cookie, not the link, is what counts now.
	await page.reload();
	await expect(list.getByRole('link')).toHaveCount(1);
});

test('the chat shows the run and keeps streaming into it', async ({ page, manual }) => {
	await page.goto(manual.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await expect(page.locator('[data-request="approval"]')).toBeVisible();
	await page.getByRole('button', { name: 'Allow once' }).click();
	await ranCleanly(page, manual);
	await expect(page.locator('[data-request="approval"]')).toHaveCount(0);
	// The write and the read that follows it are told as one run, which opens in place in the
	// transcript into a card per call.
	const row = page.getByRole('button', { name: /Created a file, read a file/ });
	await expect(row).toHaveAttribute('aria-expanded', 'false');
	await row.click();
	await expect(row).toHaveAttribute('aria-expanded', 'true');
	const steps = page.locator('[data-transcript] [data-steps="2"]');
	const write = steps.locator('[data-tool="write"]');
	await expect(write).toHaveAttribute('data-status', 'done');
	// The card of the write names the file and shows what went into it, as an added line.
	await expect(write.getByRole('heading', { name: 'hello.txt' })).toBeVisible();
	await expect(write.locator('[data-line=add]')).toHaveCount(1);
	await expect(write.locator('[data-line=add]')).toContainText('hello from azazel');
	const read = steps.locator('[data-tool="read"]');
	await expect(read).toHaveAttribute('data-status', 'done');
	await expect(read.getByLabel('Output', { exact: true })).toContainText('hello from azazel');
	// Nothing of a tool call opens beside the chat any more.
	await expect(page.locator('[data-right-pane] [data-tool]')).toHaveCount(0);
	// The row closes its cards again.
	await row.click();
	await expect(row).toHaveAttribute('aria-expanded', 'false');
	await expect(write).toBeHidden();
});

test('answering the approval on one tab closes it on the other', async ({ browser, manual }) => {
	const context = await browser.newContext();
	const first = await context.newPage();
	await first.goto(manual.pair);
	await first.locator('[data-session-list]:visible a').first().click();
	// The click navigates inside the app: wait for the session's address before copying it.
	await first.waitForURL(/\/s\/[^/]+$/);
	// The second tab shares the device (the cookie) and opens the same session.
	const second = await context.newPage();
	await second.goto(first.url());
	for (const tab of [first, second]) {
		await expect(tab.locator('[data-request="approval"]')).toBeVisible();
	}
	await first.getByRole('button', { name: 'Allow once' }).click();
	await expect(second.locator('[data-request="approval"]')).toHaveCount(0);
	await ranCleanly(second, manual);
	await context.close();
});

test('a link works once', async ({ browser, auto }) => {
	const mine = await browser.newContext();
	const page = await mine.newPage();
	await page.goto(auto.pair);
	await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();

	const other = await browser.newContext();
	const stranger = await other.newPage();
	await stranger.goto(auto.pair);
	await expect(stranger.getByRole('heading', { name: 'That link did not work' })).toBeVisible();
	await expect(stranger.locator('[data-session-list]')).toHaveCount(0);

	// A new link from the server's own terminal does work, on the device that has none yet.
	await stranger.goto(await auto.newLink('l'));
	await expect(stranger.locator('[data-session-list]:visible').first()).toBeVisible();
	await mine.close();
	await other.close();
});

test('the model chip names the role the lead follows, and a role can be picked', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	// The scripted lead follows its role, which resolves to the scripted model.
	const chip = page.locator('[data-statusbar]').getByRole('button', { name: /^Model:/ });
	await expect(chip).toHaveAccessibleName(/^Model: @\w+ \(mock\/lead\)$/);
	await chip.click();
	// The picker is a Command list: its roles are the options of the group headed "Roles".
	const roles = page.getByRole('group', { name: 'Roles' });
	await expect(roles.getByRole('option', { name: /@default/ })).toBeVisible();
	await roles.getByRole('option', { name: /@default/ }).click();
	await expect(chip).toHaveAccessibleName('Model: @default (mock/lead)');
});

test('a new chat starts in a folder once the computer allows it', async ({ page }) => {
	const stack = new Stack();
	try {
		const work = join(stack.dir, 'work');
		mkdirSync(join(work, 'app', '.git'), { recursive: true });
		await stack.start('auto', false, ['--set', `remote.folders=['${work}']`]);
		await page.goto(stack.pair);
		await page.getByRole('button', { name: 'New chat', exact: true }).first().click();
		const sheet = page.getByRole('dialog', { name: 'New chat' });
		const folders = sheet.getByRole('list', { name: 'Folders' });
		await folders
			.getByRole('button', { name: /^Open / })
			.first()
			.click();
		await folders.getByRole('button', { name: /app/ }).first().click();
		await sheet.getByLabel('First message').fill('create hello');
		await sheet.getByRole('radio', { name: 'auto' }).click();
		await expect(sheet.getByText('This folder is not trusted')).toBeVisible();
		const seen = stack.heardSoFar();
		await sheet.getByRole('button', { name: 'Start', exact: true }).click();
		await expect(sheet.getByRole('button', { name: /Waiting for the computer/ })).toBeVisible();
		await stack.heardLine('which is not trusted', seen);
		stack.type('y');
		await page.waitForURL(/\/s\/[^/]+$/);
		await ranCleanly(page, stack, join(work, 'app'));
	} finally {
		await stack.stop();
	}
});

test('an earlier session is resumed from the sidebar and takes a message', async ({ page }) => {
	const stack = new Stack();
	try {
		// Earlier sessions are listed for the folders a browser may look into: the project is one.
		await stack.start('auto', false, ['--set', `remote.folders=['${join(stack.dir, 'project')}']`]);
		// The session ends and stays on disk; the one that continues it reads the script from its start.
		stack.endSession();
		writeFileSync(
			join(stack.dir, 'script.json'),
			JSON.stringify({ lead: [{ reply: { text: 'Picked up where we left off.' } }] })
		);
		await page.goto(stack.pair);
		await page.getByRole('button', { name: 'Resume a session' }).first().click();
		const sheet = page.getByRole('dialog', { name: 'Resume a session' });
		const seen = stack.heardSoFar();
		await sheet
			.getByRole('list', { name: 'Earlier sessions' })
			.getByRole('button', { name: /create hello/ })
			.click();
		// The folder of the earlier session is not trusted: the computer is asked, as for New chat.
		await stack.heardLine('which is not trusted', seen);
		stack.type('y');
		await page.waitForURL(/\/s\/[^/]+$/);
		await expect(page.getByRole('paragraph').filter({ hasText: FINAL })).toBeVisible();
		const box = page.getByRole('combobox', { name: 'Message' });
		await box.fill('are you still there?');
		await box.press('Enter');
		await expect(
			page.getByRole('paragraph').filter({ hasText: 'Picked up where we left off.' })
		).toBeVisible();
	} finally {
		await stack.stop();
	}
});

/** Pairs, opens the only session and waits until its message box is there. */
async function openSession(page: Page, stack: Stack) {
	await page.goto(stack.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await page.waitForURL(/\/s\/[^/]+$/);
	await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();
}

/** The settings window, opened with its shortcut. */
async function openSettings(page: Page) {
	await page.keyboard.press('Control+.');
	const win = page.locator('[role=dialog][data-settings]');
	await expect(win).toBeVisible();
	return win;
}

test('a profile is switched from its chip, and a view link only reads it', async ({
	browser,
	page
}) => {
	const stack = new Stack();
	// Two profiles for the scripted provider; the built-in ones need logins this home lacks.
	stack.config = [
		'[profiles.mine.roles]',
		'default = ["mock/lead"]',
		'smol = ["mock/scout"]',
		'',
		'[profiles.other.roles]',
		'default = ["mock/scout"]',
		''
	].join('\n');
	try {
		await stack.start('auto');
		await openSession(page, stack);
		const chip = page.locator('[data-statusbar]').getByRole('button', { name: /^Profile:/ });
		await expect(chip).toHaveAccessibleName('Profile: none');
		await chip.click();
		const menu = page.getByRole('menu');
		const item = (name: string) => menu.locator(`[role=menuitemradio][data-profile="${name}"]`);
		// Each row: the name, where it comes from, its models; one without a login cannot be chosen.
		await expect(item('mine')).toContainText('your config');
		await expect(item('mine')).toContainText('lead · scout');
		await expect(item('claude')).toContainText('built-in');
		await expect(item('claude')).toHaveAttribute('aria-disabled', 'true');
		await expect(item('claude')).toContainText('needs azazel login anthropic');
		await item('mine').click();
		await expect(menu).toHaveCount(0);
		await expect(chip).toHaveAccessibleName('Profile: mine');
		// A switch somebody chose says nothing.
		await expect(page.locator('[data-sonner-toast]')).toHaveCount(0);
		await chip.click();
		await expect(item('mine')).toHaveAttribute('aria-checked', 'true');
		await page.keyboard.press('Escape');

		// The settings list the same profiles; without full access nothing can be saved.
		const win = await openSettings(page);
		await win.getByRole('tab', { name: 'Models and roles', exact: true }).click();
		const card = win.locator('[data-profiles]');
		await expect(card.locator('[data-profile="mine"]')).toHaveAttribute('aria-current', 'true');
		await expect(win.getByLabel('Save current as…')).toHaveCount(0);
		await expect(win.locator('[data-profile-setting="on_reset"]')).toContainText('ask');
		await card.getByRole('button', { name: 'Switch to the profile other' }).click();
		await expect(card.locator('[data-profile="other"]')).toHaveAttribute('aria-current', 'true');
		await page.keyboard.press('Escape');
		await expect(chip).toHaveAccessibleName('Profile: other');
		// The computer keeps it: a reload reads the same profile back.
		await page.reload();
		await expect(chip).toHaveAccessibleName('Profile: other');

		// `/profile <name>` switches too, and never reaches the model.
		const box = page.getByRole('combobox', { name: 'Message' });
		await box.fill('/profile mine');
		await box.press('Enter');
		await expect(chip).toHaveAccessibleName('Profile: mine');
		await expect(page.getByRole('paragraph').filter({ hasText: FINAL })).toHaveCount(1);

		// A view device sees which profile the session is on, and cannot open the list.
		const view = await browser.newContext();
		try {
			const watcher = await view.newPage();
			await watcher.goto(await stack.newLink('v'));
			await watcher.locator('[data-session-list]:visible a').first().click();
			await watcher.waitForURL(/\/s\/[^/]+$/);
			const seen = watcher.locator('[data-statusbar]').getByRole('button', { name: /^Profile:/ });
			await expect(seen).toHaveAccessibleName('Profile: mine');
			await expect(seen).toBeDisabled();
		} finally {
			await view.close();
		}
	} finally {
		await stack.stop();
	}
});

test('a slash command runs in the browser and never reaches the model', async ({ page, auto }) => {
	await openSession(page, auto);
	const box = page.getByRole('combobox', { name: 'Message' });
	const card = page.locator('[data-item="command"][data-command="cost"]');
	await box.fill('/cost');
	// The Send button, not Enter: a pointer or a tap on it must submit as Enter does.
	await page.getByRole('button', { name: 'Send', exact: true }).click();
	await expect(card).toBeVisible();
	await expect(card).toContainText('requests:');
	// The script has no answer left: a message that reached the model would fail with an error.
	await expect(page.locator('[data-item="user"]', { hasText: '/' })).toHaveCount(0);
	await expect(page.getByText('mock script exhausted')).toHaveCount(0);

	// Typed the moment the page is there, before the list of commands has arrived.
	await page.reload();
	await box.fill('/cost');
	await box.press('Enter');
	await expect(card).toBeVisible();
	await expect(card).toContainText('requests:');
	await expect(page.locator('[data-item="user"]', { hasText: '/' })).toHaveCount(0);
	await expect(page.getByText('mock script exhausted')).toHaveCount(0);
	// The line left the box: it was run, not refused.
	await expect(box).toHaveValue('');
});

test('a lone /word that is no command is not sent', async ({ page, auto }) => {
	await openSession(page, auto);
	const box = page.getByRole('combobox', { name: 'Message' });
	await box.fill('/trust');
	await box.press('Escape');
	await box.press('Enter');
	await expect(
		page.locator('[data-sonner-toast]', { hasText: "/trust isn't a command" })
	).toBeVisible();
	await expect(box).toHaveValue('/trust');
	await expect(page.locator('[data-item="user"]', { hasText: '/' })).toHaveCount(0);
});

test('the settings window shows every pane, and a live change is kept for this session', async ({
	page,
	auto
}) => {
	await openSession(page, auto);
	const win = await openSettings(page);
	const tab = (name: string) => win.getByRole('tab', { name, exact: true });
	const pane = (id: string) => win.locator(`[data-pane="${id}"]`);

	await expect(tab('General')).toHaveAttribute('aria-selected', 'true');
	await expect(win.getByRole('heading', { name: 'Theme' })).toBeVisible();

	await tab('All settings').click();
	const search = win.getByRole('searchbox', { name: 'Search settings' });
	await expect(search).toBeVisible();
	// A background session applies only the theme for this session; other live settings are saved.
	await search.fill('tui.theme');
	const row = win.locator('[data-setting="tui.theme"]');
	await expect(row).toBeVisible();
	await expect(row.getByText('this session', { exact: true })).toHaveCount(0);
	const choice = row.locator('select');
	const next = await choice.evaluate((s: HTMLSelectElement) =>
		[...s.options].map((o) => o.value).find((v) => v !== s.value)
	);
	expect(next).toBeTruthy();
	await choice.selectOption(next!);
	await expect(row.getByText('this session', { exact: true })).toBeVisible();
	await expect(choice).toHaveValue(next!);

	await tab('Usage').click();
	await expect(pane('usage').locator('[data-cost]')).toBeVisible();
	await tab('Context').click();
	await expect(pane('context').locator('[data-context-used]')).toBeVisible();
	await tab('Devices and remote').click();
	const devices = pane('devices').getByRole('list', { name: 'Paired devices' });
	await expect(devices.getByText('this one', { exact: true })).toBeVisible();
	await expect(devices.getByText(/Full control/)).toBeVisible();
	await tab('About').click();
	await expect(pane('about').locator('[data-about]').first()).toBeVisible();

	await page.keyboard.press('Escape');
	await expect(win).toBeHidden();
});

test('the sidebar folds with its shortcut and its button, and stays folded after a reload', async ({
	page,
	auto
}) => {
	await openSession(page, auto);
	// The shadcn Sidebar says whether it is folded to its rail of icons in `data-state`.
	const side = page.locator('[data-slot="sidebar"][data-state]');
	await expect(side).toHaveAttribute('data-state', 'expanded');

	await page.keyboard.press('Control+Shift+S');
	await expect(side).toHaveAttribute('data-state', 'collapsed');
	await page.keyboard.press('Control+Shift+S');
	await expect(side).toHaveAttribute('data-state', 'expanded');

	await page.getByRole('button', { name: 'Hide the sidebar' }).click();
	await expect(side).toHaveAttribute('data-state', 'collapsed');
	await page.reload();
	await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();
	await expect(side).toHaveAttribute('data-state', 'collapsed');

	await side.getByRole('button', { name: 'Show the sidebar' }).click();
	await expect(side).toHaveAttribute('data-state', 'expanded');
	await page.reload();
	await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();
	await expect(side).toHaveAttribute('data-state', 'expanded');
});

// The panes menu is a popover from 769px and a drawer below; both give the focus back to what opened them.
for (const width of [900, 600])
	test(`focus that comes back to a button opens no tooltip, Tab and the pointer do (${width}px)`, async ({
		page,
		auto
	}) => {
		await page.setViewportSize({ width, height: 700 });
		await openSession(page, auto);
		const button = page.getByRole('button', { name: 'Panes', exact: true });
		const tip = page.locator('[data-slot=tooltip-content]');
		// The button before it in the header has a tooltip of its own, which Tab opens on the way.
		const own = tip.filter({ hasText: /^Panes/ });
		const sheet = page.locator('[data-panes-menu]');
		// The pointer rests where no tooltip opens: what opens one below is the focus alone.
		await page.mouse.move(2, 698);

		// Focus a script gave says nothing.
		await button.focus();
		await expect(button).toBeFocused();
		await expect(tip).toHaveCount(0);

		// The sheet, opened and closed from the keyboard: the focus is back on the button, silently.
		await page.keyboard.press('Enter');
		await expect(sheet).toBeVisible();
		await page.keyboard.press('Escape');
		await expect(sheet).toHaveCount(0);
		await expect(button).toBeFocused();
		await expect(button).toHaveAttribute('data-state', 'closed');
		await expect(tip).toHaveCount(0);

		// Closed with the pointer (a click beside the menu), the same.
		await page.keyboard.press('Enter');
		await expect(sheet).toBeVisible();
		await page.mouse.click(width / 2, 80);
		await expect(sheet).toHaveCount(0);
		await page.mouse.move(2, 698);
		await expect(button).toBeFocused();
		await expect(tip).toHaveCount(0);

		// Reached with Tab, the button is named by its tooltip, which leaves with the focus.
		await page.keyboard.press('Shift+Tab');
		await expect(button).not.toBeFocused();
		await expect(own).toHaveCount(0);
		await page.keyboard.press('Tab');
		await expect(button).toBeFocused();
		await expect(own).toBeVisible();
		await page.keyboard.press('Tab');
		await expect(button).not.toBeFocused();
		await expect(own).toHaveCount(0);

		// And so does the pointer.
		await button.hover();
		await expect(own).toBeVisible();
	});

/** A page that is one button: a click anywhere in it changes its title, its text and its colour. */
const CLICKABLE = `<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<title>Before the click</title>
		<style>
			html, body { height: 100%; margin: 0; }
			button { width: 100%; height: 100%; border: 0; background: #fff; font: 32px system-ui, sans-serif; }
		</style>
	</head>
	<body>
		<button onclick="document.title = 'Clicked'; this.textContent = 'Clicked'; this.style.background = '#bfdbfe'">
			Press anywhere
		</button>
	</body>
</html>`;

/**
 * A page with one small button in its lower right corner, at any size of the window: the title
 * says whether a click was on the button or beside it, and how large the window was then.
 */
const CORNER = `<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<title>Not clicked</title>
		<style>
			html, body { height: 100%; margin: 0; background: #fff; }
			button { position: fixed; right: 0; bottom: 0; width: 30vw; height: 20vh; border: 0; background: #2563eb; }
		</style>
	</head>
	<body onclick="document.title = (event.target.tagName === 'BUTTON' ? 'Hit ' : 'Missed ') + innerWidth + 'x' + innerHeight">
		<button aria-label="Corner"></button>
	</body>
</html>`;

/** A page that is one field: its title says what is in the field, and that Enter was pressed. */
const TYPABLE = `<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<title>Nothing typed</title>
		<style>
			html, body { height: 100%; margin: 0; }
			input { box-sizing: border-box; width: 100%; height: 100%; border: 0; font: 32px system-ui, sans-serif; }
		</style>
	</head>
	<body>
		<input
			aria-label="Name"
			oninput="document.title = 'typed:' + this.value"
			onkeydown="if (event.key === 'Enter') document.title = 'entered:' + this.value"
		/>
	</body>
</html>`;

test('taking over, what is typed and what an input method composes reaches the page and stays nowhere else', async ({
	page
}) => {
	test.skip(!agentBrowserFound, 'no Chromium-based browser on this machine for the agent to open');
	const site = await serve(TYPABLE);
	const stack = new Stack();
	try {
		await stack.start('auto', false, [], browses(site.url, 'Opened the page.'));
		await openSession(page, stack);
		await expect(page.getByRole('paragraph').filter({ hasText: 'Opened the page.' })).toBeVisible();

		await openPane(page, 'Browser');
		const pane = page.getByRole('complementary', { name: 'Browser' });
		const panel = pane.locator('[data-browser]');
		const title = panel.locator('[data-browser-title]');
		const picture = panel.locator('[data-browser-picture]');
		await expect(title).toHaveText('Nothing typed');
		await expect
			.poll(() => picture.getByRole('img').evaluate((el: HTMLImageElement) => el.naturalWidth))
			.toBeGreaterThan(0);

		await panel.getByRole('button', { name: 'Take over' }).click();
		await expect(panel.getByRole('status')).toHaveText('Holding');
		// The keyboard is on a field in the picture, which is a field so that a phone shows its
		// keyboard; it takes no room and nothing of it shows.
		const keys = picture.getByRole('textbox', { name: "Type into the agent's page" });
		await expect(keys).toBeFocused();
		const drawn = await keys.evaluate((el) => {
			const r = el.getBoundingClientRect();
			const s = getComputedStyle(el);
			return { width: r.width, height: r.height, opacity: s.opacity, position: s.position };
		});
		expect(drawn).toEqual({ width: 1, height: 1, opacity: '0', position: 'absolute' });

		// A click puts the caret in the page's field, and the keyboard stays on the picture.
		await picture.click();
		await expect(keys).toBeFocused();
		// Keys of the layout, and characters that come as text without a key of their own.
		await page.keyboard.type('héllo wörld');
		await expect(title).toHaveText('typed:héllo wörld');
		await expect(keys).toHaveValue('');
		// A key that is no character is still a key.
		await page.keyboard.press('Backspace');
		await expect(title).toHaveText('typed:héllo wörl');
		await page.keyboard.press('Enter');
		await expect(title).toHaveText('entered:héllo wörl');

		// An input method: nothing goes to the page while it composes, and what it made goes once.
		const cdp = await page.context().newCDPSession(page);
		await cdp.send('Input.imeSetComposition', { text: 'にほ', selectionStart: 2, selectionEnd: 2 });
		await expect(keys).toHaveValue('にほ');
		await cdp.send('Input.insertText', { text: '日本' });
		await expect(title).toHaveText('typed:héllo wörl日本');
		await expect(keys).toHaveValue('');

		// Nothing of it went anywhere else on this page: it shows only where the agent's page itself
		// says what its field holds, in its title.
		await expect(page.getByRole('combobox', { name: 'Message' })).toHaveText('');
		await panel.getByRole('button', { name: 'Hand back' }).click();
		await expect(panel.getByRole('status')).toHaveText('Watching');
		await expect(keys).toHaveCount(0);
		await expect(title).toHaveText('typed:héllo wörl日本');
		const elsewhere = await page.evaluate(() => {
			const copy = document.body.cloneNode(true) as HTMLElement;
			copy.querySelector('[data-browser-title]')?.remove();
			copy.querySelector('[data-browser-tabs]')?.remove();
			const fields = Array.from(document.querySelectorAll('input, textarea'));
			return [copy.textContent, ...fields.map((f) => (f as HTMLInputElement).value)].join('\n');
		});
		expect(elsewhere).not.toMatch(/héllo|wörl|日本|にほ/);
	} finally {
		await stack.stop();
		await site.close();
	}
});

test("the Browser tab shows the agent's browser; taking over, a click reaches its page", async ({
	page
}) => {
	test.skip(!agentBrowserFound, 'no Chromium-based browser on this machine for the agent to open');
	const site = await serve(CLICKABLE);
	const stack = new Stack();
	try {
		await stack.start('auto', false, [], browses(site.url, 'Opened the page.'));
		await openSession(page, stack);
		await expect(page.getByRole('paragraph').filter({ hasText: 'Opened the page.' })).toBeVisible();
		await expect(page.locator('[data-status="error"]')).toHaveCount(0);

		await openPane(page, 'Browser');
		const pane = page.getByRole('complementary', { name: 'Browser' });
		const panel = pane.locator('[data-browser]');
		const status = panel.getByRole('status');
		const title = panel.locator('[data-browser-title]');
		const picture = panel.locator('[data-browser-picture]');
		const img = picture.getByRole('img');

		// Watching: where the browser is, and a picture of it that has loaded.
		await expect(status).toHaveText('Watching');
		await expect(title).toHaveText('Before the click');
		await expect(panel.locator('[data-browser-url]')).toHaveText(site.url);
		await expect(img).toBeVisible();
		await expect
			.poll(() => img.evaluate((el: HTMLImageElement) => el.naturalWidth))
			.toBeGreaterThan(0);
		const before = await img.getAttribute('src');
		expect(before).toMatch(/^data:image\/jpeg;base64,/);

		// Taken over: the address can be typed, and a click on the picture is a click in the page.
		await panel.getByRole('button', { name: 'Take over' }).click();
		await expect(status).toHaveText('Holding');
		await expect(panel.getByRole('textbox', { name: 'Address' })).toHaveValue(site.url);
		await picture.click();
		await expect(title).toHaveText('Clicked');
		// The page changed colour, so the picture is another one.
		await expect.poll(() => img.getAttribute('src')).not.toBe(before);

		// Handed back: watching again, with nothing to type into.
		await panel.getByRole('button', { name: 'Hand back' }).click();
		await expect(status).toHaveText('Watching');
		await expect(panel.getByRole('textbox', { name: 'Address' })).toHaveCount(0);
		await expect(panel.getByRole('button', { name: 'Take over' })).toBeEnabled();
		await expect(title).toHaveText('Clicked');
	} finally {
		await stack.stop();
		await site.close();
	}
});

test('the picture fills its room at any size of the window, and a click lands where it points', async ({
	page
}) => {
	test.skip(!agentBrowserFound, 'no Chromium-based browser on this machine for the agent to open');
	const site = await serve(CORNER);
	const stack = new Stack();
	try {
		await stack.start('auto', false, [], browses(site.url, 'Opened the page.'));
		await openSession(page, stack);
		await expect(page.getByRole('paragraph').filter({ hasText: 'Opened the page.' })).toBeVisible();

		await openPane(page, 'Browser');
		const pane = page.getByRole('complementary', { name: 'Browser' });
		const panel = pane.locator('[data-browser]');
		const title = panel.locator('[data-browser-title]');
		const picture = panel.locator('[data-browser-picture]');
		const img = picture.getByRole('img');
		/** The room of the picture, and the bars a picture of another shape leaves in it. */
		const room = () =>
			picture.evaluate((el) => {
				const r = el.getBoundingClientRect();
				const i = el.querySelector('img');
				if (!i?.naturalWidth) return { width: r.width, height: r.height, bars: Infinity };
				const scale = Math.min(r.width / i.naturalWidth, r.height / i.naturalHeight);
				return {
					width: r.width,
					height: r.height,
					bars: Math.max(r.width - i.naturalWidth * scale, r.height - i.naturalHeight * scale)
				};
			});
		const filled = async () => {
			await expect
				.poll(async () => (await room()).bars, { timeout: 20_000 })
				.toBeLessThanOrEqual(2);
			return room();
		};
		/** Clicks the picture at fractions of its room, and returns what the page's title says. */
		const clickAt = async (fx: number, fy: number, said: RegExp) => {
			const r = await room();
			await picture.click({ position: { x: r.width * fx, y: r.height * fy } });
			await expect(title).toHaveText(said);
			return (await title.textContent()) ?? '';
		};
		/** The size the page of the agent has, as its title says after a click. */
		const sizeIn = (text: string) => text.split(' ')[1].split('x').map(Number);

		await expect(title).toHaveText('Not clicked');
		await expect(img).toBeVisible();
		await panel.getByRole('button', { name: 'Take over' }).click();
		await expect(panel.getByRole('status')).toHaveText('Holding');

		// The page is laid out for the room: it has the room's shape, and the button in its corner
		// is under the corner of the picture, the rest of the page under the rest.
		const first = await filled();
		const hit = await clickAt(0.9, 0.95, /^Hit /);
		const [w1, h1] = sizeIn(hit);
		expect(Math.abs(w1 / h1 - first.width / first.height)).toBeLessThan(0.02);
		await clickAt(0.5, 0.5, /^Missed /);
		await clickAt(0.9, 0.7, /^Missed /);

		// The window gets taller and narrower: the room does, and then the page. A click in the new
		// corner is on the button, and one where the button was before is beside it.
		await page.setViewportSize({ width: 1100, height: 1300 });
		await expect.poll(async () => (await room()).height).toBeGreaterThan(first.height + 200);
		const second = await filled();
		const again = await clickAt(0.9, 0.95, /^Hit /);
		const [w2, h2] = sizeIn(again);
		expect([w2, h2]).not.toEqual([w1, h1]);
		expect(Math.abs(w2 / h2 - second.width / second.height)).toBeLessThan(0.02);
		await clickAt(0.9, 0.78, /^Missed /);
		await clickAt(0.65, 0.95, /^Missed /);
		await clickAt(0.75, 0.85, /^Hit /);
	} finally {
		await stack.stop();
		await site.close();
	}
});

test('a view link watches: no way to send, and settings stay read-only', async ({
	browser,
	auto
}) => {
	const view = await browser.newContext();
	try {
		const page = await view.newPage();
		let asked = 0;
		page.on('websocket', (ws) =>
			ws.on('framesent', (f) => {
				if (typeof f.payload === 'string' && f.payload.includes('"get_settings"')) asked++;
			})
		);
		await page.goto(await auto.newLink('v'));
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		// The run is visible, the message box is there but shut.
		await expect(page.getByRole('paragraph').filter({ hasText: FINAL })).toBeVisible();
		const box = page.getByRole('combobox', { name: 'Message' });
		await expect(box).toBeDisabled();
		await expect(box).toHaveAccessibleDescription('Typing is off for view links');

		const win = await openSettings(page);
		await win.getByRole('tab', { name: 'All settings' }).click();
		const none = win.locator('[data-pane="all"] [data-unavailable]');
		await expect(none).toContainText('not available from this device');
		await expect(none).not.toContainText('view link');
		await expect(win.getByLabel('Where a change is saved')).toHaveCount(0);
		await win.getByRole('tab', { name: 'Devices and remote' }).click();
		const devices = win.locator('[data-pane="devices"] [data-unavailable]');
		await expect(devices).toContainText('not available from this device');
		await expect(devices).not.toContainText('view link');
		await expect(win.getByRole('button', { name: /Sign everyone out/ })).toHaveCount(0);
		// A refused read is not asked again when the pane is opened again.
		await win.getByRole('tab', { name: 'All settings' }).click();
		await expect(none).toBeVisible();
		expect(asked).toBeLessThanOrEqual(1);
	} finally {
		await view.close();
	}
});

/**
 * Lets the page's sockets through to the server until `cut` is called, which closes every open
 * one and refuses new ones until `restore`: a network that goes away and comes back.
 */
async function flaky(page: Page) {
	const open = new Set<WebSocketRoute>();
	let down = false;
	/** When set, the `hello` frame of every new connection announces this version. */
	let version: string | null = null;
	let hellos = 0;
	/** Connections refused since the cut, by address. */
	const refused = new Map<string, number>();
	await page.routeWebSocket(/\/api\/ws\//, (ws) => {
		if (down) {
			refused.set(ws.url(), (refused.get(ws.url()) ?? 0) + 1);
			void ws.close({ code: 1006 });
			return;
		}
		const server = ws.connectToServer();
		// Server to page only: the other direction keeps being forwarded as it was.
		server.onMessage((message) => {
			if (typeof message === 'string' && message.includes('"type":"hello"')) {
				hellos++;
				const frame = JSON.parse(message);
				if (version !== null) return ws.send(JSON.stringify({ ...frame, version }));
			}
			ws.send(message);
		});
		open.add(ws);
		ws.onClose(() => open.delete(ws));
	});
	return {
		async cut() {
			down = true;
			refused.clear();
			for (const ws of open) refused.set(ws.url(), 0);
			await Promise.all([...open].map((ws) => ws.close({ code: 1006 })));
		},
		restore() {
			down = false;
		},
		/** The fewest times any connection that was cut has been refused since. */
		refusals: () => Math.min(...refused.values()),
		/** From the next connection on, the host says it is this version (an upgrade and restart). */
		/** How many connections have said hello so far. */
		hellos: () => hellos,
		announce(v: string) {
			version = v;
		}
	};
}

test('a dropped connection resumes with nothing lost and nothing shown twice', async ({
	browser,
	manual
}) => {
	const context = await browser.newContext();
	const first = await context.newPage();
	const net = await flaky(first);
	await first.goto(manual.pair);
	await first.locator('[data-session-list]:visible a').first().click();
	await first.waitForURL(/\/s\/[^/]+$/);
	await expect(first.locator('[data-request="approval"]')).toBeVisible();
	await net.cut();
	// The run goes on while the first tab cannot hear it: another tab allows the write.
	const second = await context.newPage();
	await second.goto(first.url());
	await second.getByRole('button', { name: 'Allow once' }).click();
	await ranCleanly(second, manual);
	net.restore();
	await expect(first.getByRole('paragraph').filter({ hasText: FINAL })).toHaveCount(1, {
		timeout: 30_000
	});
	await expect(first.locator('[data-request="approval"]')).toHaveCount(0);
	await expect(first.locator('[data-status="error"]')).toHaveCount(0);
	const row = first.getByRole('button', { name: /Created a file, read a file/ });
	await expect(row).toHaveCount(1);
	await row.click();
	await expect(first.locator('[data-transcript] [data-tool="write"]')).toHaveCount(1);
	await expect(first.locator('[data-transcript] [data-tool="read"]')).toHaveCount(1);
	await context.close();
});

test('the page says when it cannot reach the computer, and Reconnect brings it back', async ({
	page,
	manual
}) => {
	const net = await flaky(page);
	await page.goto(manual.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await expect(page.locator('[data-request="approval"]')).toBeVisible();
	await net.cut();
	const banner = page.getByText("Can't reach the computer.");
	await expect(banner).toBeVisible({ timeout: 60_000 });
	const reconnect = page.getByRole('button', { name: 'Reconnect' });
	await expect(reconnect).toBeVisible();
	// The cut and five refusals are six failures, from which on the page's own retries are 12-18 s
	// apart. Earlier ones can be 250 ms apart, and one of those could reconnect before the click.
	await expect.poll(net.refusals, { timeout: 40_000 }).toBeGreaterThanOrEqual(5);
	// The network comes back only now, so the click is what reconnects within the 3 s allowed here.
	net.restore();
	await reconnect.click();
	await expect(banner).toBeHidden({ timeout: 3_000 });
	await expect(page.locator('[data-request="approval"]')).toBeVisible();
});

test('a read that returns 256 KB of a 20,000-line file shows its start and end, a click shows the rest, and Copy takes it all', async ({
	browser
}) => {
	const stack = new Stack();
	try {
		mkdirSync(join(stack.project, '.git'), { recursive: true });
		const lines = Array.from({ length: 20_000 }, (_, i) => `row ${i + 1}`);
		writeFileSync(join(stack.project, 'big.txt'), `${lines.join('\n')}\n`);
		await stack.start('auto', false, [], {
			lead: [
				{
					reply: {
						tool_calls: [{ id: 'r1', name: 'read', input: { path: 'big.txt', limit: 20_000 } }]
					}
				},
				{ reply: { text: 'Read it.' } }
			]
		});
		const context = await browser.newContext({
			permissions: ['clipboard-read', 'clipboard-write']
		});
		const page = await context.newPage();
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		await page.getByRole('button', { name: /^Read big.txt/ }).click();
		const output = page.locator('[data-tool="read"] [data-tool-output] pre');
		await expect(output).toHaveAttribute('data-clipped', 'true');
		const shown = async () => (await output.innerText()).split('\n').length;
		// Head, tail and the line the button stands on: no more than 320 lines and the button.
		expect(await shown()).toBeLessThanOrEqual(322);
		const more = page.getByRole('button', { name: /^Show [\d,]+ more lines$/ });
		await expect(more).toBeVisible();
		await page.getByRole('button', { name: 'Copy the output' }).click();
		const copied = await page.evaluate(() => navigator.clipboard.readText());
		// The read tool stops at 256 KB, so the page is handed the first few thousand lines of the file.
		const total = copied.trimEnd().split('\n').length;
		expect(total).toBeGreaterThan(2000);
		expect(copied).toContain('row 1000');
		await more.click();
		await expect(more).toHaveCount(0);
		expect((await output.innerText()).trimEnd().split('\n').length).toBe(total);
		await context.close();
	} finally {
		await stack.stop();
	}
});

test.describe('on a phone that has not installed the page', () => {
	test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
	test('the install sheet comes once, with steps, and not again after Got it', async ({
		page,
		auto
	}) => {
		await page.goto(auto.pair);
		await expect(page.locator('[data-session-list]:visible a').first()).toBeVisible();
		// The first load of the tab was seeded as seen; clear that and load again, as a new visitor.
		await page.evaluate(() => localStorage.removeItem('azazel-install-seen'));
		await page.reload();
		const sheet = page.getByRole('dialog', { name: 'Keep azazel on your home screen' });
		await expect(sheet).toBeVisible();
		await expect(sheet.getByRole('listitem').first()).toBeVisible();
		await sheet.getByRole('button', { name: 'Got it' }).click();
		await expect(sheet).toBeHidden();
		expect(await page.evaluate(() => localStorage.getItem('azazel-install-seen'))).toBe('1');
		await page.reload();
		await expect(page.locator('[data-session-list]:visible a').first()).toBeVisible();
		await expect(sheet).toHaveCount(0);
	});
});

test('a device that is signed out returns to the session it was opened on after pairing again', async ({
	browser,
	auto
}) => {
	const context = await browser.newContext();
	const page = await context.newPage();
	const origin = new URL(auto.pair).origin;
	// Not paired: the session address finds no cookie, and the page asks for a link.
	await page.goto(`${origin}/s/${auto.sessionId}`);
	await expect(page.locator('[data-welcome="needs-link"]')).toBeVisible();
	await expect(page.locator('[data-session-list]')).toHaveCount(0);
	await page.goto(auto.pair);
	await page.waitForURL(new RegExp(`/s/${auto.sessionId}$`));
	await context.close();
});

test('a return path that leaves the site is not followed', async ({ browser, auto }) => {
	const context = await browser.newContext();
	const page = await context.newPage();
	const origin = new URL(auto.pair).origin;
	// One link that carries both the hostile `next` and the pairing secret.
	await page.goto(`${origin}/?next=//evil.example/${new URL(auto.pair).hash}`);
	await expect(page.locator('[data-session-list]:visible a').first()).toBeVisible();
	expect(new URL(page.url()).origin).toBe(origin);
	await context.close();
});

/** The files of the routes are gone, as after an upgrade; the layout and the error page are kept. */
async function dropRoutes(page: Page) {
	await page.route(/\/_app\/immutable\/nodes\/(?![01]\.).*\.js$/, (route) =>
		route.fulfill({ status: 404, body: 'gone' })
	);
}

test('a file of the page that is gone on a new build reloads the page, which then works', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await expect(page.locator('[data-session-list]:visible a').first()).toBeVisible();
	await page.evaluate(() => ((window as unknown as { marker: number }).marker = 1));
	// The server was "upgraded" under this tab: another build, and the old route files are gone.
	await page.route('**/_app/version.json', (route) =>
		route.fulfill({ json: { version: 'a-newer-build' } })
	);
	const gone = (route: import('@playwright/test').Route) =>
		route.fulfill({ status: 404, body: 'gone' });
	const pattern = /\/_app\/immutable\/nodes\/(?![01]\.).*\.js$/;
	await page.route(pattern, gone);
	// The new build serves its files again once the page has loaded afresh.
	page.once('load', () => void page.unroute(pattern, gone));
	const loaded = page.waitForEvent('load');
	await page.locator('[data-session-list]:visible a').first().click();
	await loaded;
	await expect(page.locator('[data-request], [data-composer]').first()).toBeVisible({
		timeout: 15_000
	});
	await expect(page.locator('[data-error-fallback]')).toHaveCount(0);
	// The reload happened: the marker of the old document is gone.
	expect(
		await page.evaluate(() => (window as unknown as { marker?: number }).marker)
	).toBeUndefined();
});

test('a file that is gone on the same build shows the fallback at once, without a reload', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await expect(page.locator('[data-session-list]:visible a').first()).toBeVisible();
	await page.evaluate(() => ((window as unknown as { marker: number }).marker = 1));
	await dropRoutes(page);
	await page.locator('[data-session-list]:visible a').first().click();
	await expect(page.locator('[data-error-fallback]')).toBeVisible({ timeout: 15_000 });
	// A reload would not have helped, so none was tried: the document is the one that was open.
	expect(await page.evaluate(() => (window as unknown as { marker?: number }).marker)).toBe(1);
});

test('a declined reload leaves the failed import to reject', async ({ page, auto }) => {
	await page.goto(auto.pair);
	await expect(page.locator('[data-session-list]:visible a').first()).toBeVisible();
	// Vite waits for the listeners and rethrows unless one calls preventDefault. The build is the
	// same, so no reload is tried, and the page must not claim the error as handled.
	const prevented = await page.evaluate(async () => {
		const e = new Event('vite:preloadError', { cancelable: true });
		dispatchEvent(e);
		// A fixed time, as what it shows does not happen: a reload would end this evaluation.
		await new Promise((r) => setTimeout(r, 200));
		return e.defaultPrevented;
	});
	expect(prevented).toBe(false);
});

test('a render error shows the fallback with a Reload button', async ({ page, auto }) => {
	// The host answers the list with something that is not a list: the list throws while drawing.
	await page.route('**/api/sessions', (route) => route.fulfill({ json: { sessions: {} } }));
	await page.goto(auto.pair);
	const fallback = page.locator('[data-error-fallback]');
	await expect(fallback).toBeVisible();
	await expect(fallback).toHaveAttribute('role', 'alert');
	await expect(fallback.getByRole('heading', { name: 'Something went wrong.' })).toBeFocused();
	await expect(fallback.getByRole('button', { name: 'Reload' })).toBeVisible();
});

test('a message that was typed and not sent is back after a reload', async ({ page, auto }) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	const box = page.getByRole('combobox', { name: 'Message' });
	await box.fill('half a thought');
	await page.reload();
	await expect(page.getByRole('combobox', { name: 'Message' })).toHaveValue('half a thought');
});

test('a server that comes back as another version reloads the page, once nobody is writing', async ({
	page,
	auto
}) => {
	const net = await flaky(page);
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	const box = page.getByRole('combobox', { name: 'Message' });
	await box.fill('not sent yet');
	await page.evaluate(() => ((window as unknown as { marker: number }).marker = 1));
	// From now on the host says it is another version, as it does after an upgrade and restart.
	net.announce('99.0.0');
	await net.cut();
	net.restore();
	await page.evaluate(() => dispatchEvent(new Event('focus')));
	// It is back (the next hello was seen), and the page waits: the message is still being written.
	await expect(page.getByText("Can't reach the computer.")).toBeHidden();
	await expect.poll(() => net.hellos()).toBeGreaterThan(1);
	expect(await page.evaluate(() => (window as unknown as { marker?: number }).marker)).toBe(1);
	// The message is sent: nothing is held any more, and the page loads again.
	const loaded = page.waitForEvent('load');
	await box.fill('');
	await box.blur();
	await loaded;
	expect(
		await page.evaluate(() => (window as unknown as { marker?: number }).marker)
	).toBeUndefined();
});

test('the Code tab lists what the session changed with its diff, and opens a file highlighted', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	// The scripted project has an empty .git folder; make it a repository so that git can say what changed.
	execSync('git init -q', { cwd: auto.project });
	await page.setViewportSize({ width: 1440, height: 900 });
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	const row = code.getByRole('button', { name: /^hello\.txt/ });
	await expect(row).toBeVisible();
	await row.click();
	await expect(code.locator('[data-code-diff]')).toContainText('hello from azazel');
	await code.getByRole('button', { name: 'Open the file' }).click();
	await expect(code.locator('[data-viewer] .cm-content')).toContainText('hello from azazel');
	await code.getByRole('button', { name: 'Back to the list' }).click();
	await code.getByRole('radio', { name: 'Files' }).click();
	await expect(code.getByRole('button', { name: /^hello\.txt/ })).toBeVisible();
});

test('the Code tab opens a file by name and finds text, and a hit opens at its line', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	writeFileSync(
		join(auto.project, 'needle.txt'),
		['one', 'two', 'findme here', ''].join(String.fromCharCode(10))
	);
	await page.setViewportSize({ width: 1440, height: 900 });
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	await expect(code).toBeVisible();
	await code.getByRole('radio', { name: 'Files' }).click();
	await page.keyboard.press('Control+p');
	await page.getByRole('combobox', { name: 'Open a file' }).fill('needle');
	await page.getByRole('option', { name: 'needle.txt' }).click();
	await expect(code.locator('[data-viewer] .cm-content')).toContainText('findme here');
	await code.getByRole('button', { name: 'Back to the list' }).click();
	await code.getByRole('radio', { name: 'Search' }).click();
	await code.getByRole('textbox', { name: 'Search the files' }).fill('findme');
	const hit = code.getByRole('button', { name: /findme here/ });
	await expect(hit).toBeVisible();
	await hit.click();
	await expect(code.locator('[data-viewer] .cm-activeLine')).toContainText('findme here');
});

test('the sidebar searches the text of saved sessions and a hit opens the session', async ({
	page
}) => {
	const stack = new Stack();
	try {
		// Earlier sessions open for the folders a browser may look into: the project is one.
		await stack.start('auto', false, ['--set', `remote.folders=['${stack.project}']`]);
		await page.goto(stack.pair);
		await page.waitForSelector('[data-session-list]:visible');
		await page.getByRole('button', { name: 'Search messages' }).click();
		const dialog = page.getByRole('dialog', { name: 'Search messages' });
		await dialog.getByRole('textbox', { name: 'Search what was said' }).fill('hello');
		const hit = dialog.getByRole('list', { name: 'Messages' }).getByRole('button').first();
		await expect(hit).toBeVisible();
		await hit.click();
		await page.waitForURL(/\/s\/[^/]+\?entry=/);
		// The message is drawn inside the transcript's viewport, not only named in the URL.
		await expect(page.locator('[data-id]').filter({ hasText: 'hello' }).first()).toBeInViewport();
	} finally {
		await stack.stop();
	}
});

test('the Code tab shows git status and a commit in History with its diff', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	const git = (args: string) =>
		execSync(`git -c user.name=T -c user.email=t@e.invalid ${args}`, { cwd: auto.project });
	git('init -q');
	writeFileSync(join(auto.project, 'seed.txt'), 'seed line' + String.fromCharCode(10));
	git('add seed.txt');
	git('commit -qm "seed the repository"');
	await page.setViewportSize({ width: 1440, height: 900 });
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	await expect(code.locator('[data-git-status]')).toBeVisible();
	await expect(code.getByRole('button', { name: /^hello\.txt/ })).toContainText('New');
	await code.getByRole('radio', { name: 'History' }).click();
	await code.getByRole('button', { name: /seed the repository/ }).click();
	await code.getByRole('button', { name: /seed\.txt/ }).click();
	await expect(code.locator('[data-commit-diff]')).toContainText('seed line');
});

test('the Code tab refuses a path outside the folder and shows no secret file', async ({
	page,
	auto
}) => {
	writeFileSync(join(auto.project, '.env'), 'TOKEN=abc\n');
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	await page.setViewportSize({ width: 1440, height: 900 });
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	await code.getByRole('radio', { name: 'Files' }).click();
	await expect(code.getByRole('button', { name: /^hello\.txt/ })).toBeVisible();
	await expect(code.getByRole('button', { name: /\.env/ })).toHaveCount(0);
	// The page never asks for these, so ask the way it does, over the session's own socket.
	const id = decodeURIComponent(new URL(page.url()).pathname.split('/')[2]);
	const refusals = await page.evaluate(async (sid) => {
		const ws = new WebSocket(
			`${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/api/ws/${encodeURIComponent(sid)}`
		);
		await new Promise((ok) => (ws.onopen = ok));
		const send = (n: number, cmd: Record<string, unknown>) =>
			new Promise<{ success: boolean; error?: string }>((done) => {
				const on = (e: MessageEvent) => {
					const f = JSON.parse(e.data);
					if (f.type === 'response' && f.id === n) {
						ws.removeEventListener('message', on);
						done(f);
					}
				};
				ws.addEventListener('message', on);
				ws.send(JSON.stringify({ id: n, ...cmd }));
			});
		const ask = (n: number, path: string) => send(n, { type: 'read_file', path });
		// A socket is a client of the session only once it has attached, as the page does.
		const attached = await send(9000, { type: 'attach', replay: 'none' });
		if (!attached.success) throw new Error(`attach failed: ${attached.error}`);
		const out = [
			await ask(9001, '../outside.txt'),
			await ask(9002, '.env'),
			await ask(9003, 'hello.txt')
		];
		ws.close();
		return out;
	}, id);
	expect(refusals[0].success).toBe(false);
	expect(refusals[0].error).toContain('not inside');
	expect(refusals[1].success).toBe(false);
	expect(refusals[1].error).toContain('secret');
	expect(refusals[2].success).toBe(true);
});

async function openChanges(page: Page, auto: Stack) {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	await page.setViewportSize({ width: 1440, height: 900 });
	await openPane(page, 'Code');
	return page.locator('[data-code]');
}

function repoWithSeed(auto: Stack) {
	const git = (args: string) =>
		execSync(`git -c user.name=T -c user.email=t@e.invalid ${args}`, { cwd: auto.project });
	git('init -q');
	// The page commits with the repository's own config; CI has no global identity.
	git('config user.name T');
	git('config user.email t@e.invalid');
	writeFileSync(join(auto.project, 'seed.txt'), 'seed' + String.fromCharCode(10));
	git('add seed.txt');
	git('commit -qm "seed the repository"');
	return git;
}

test('a file is staged, committed and found in History', async ({ page, auto }) => {
	repoWithSeed(auto);
	const code = await openChanges(page, auto);
	const commit = code.getByRole('button', { name: /^Commit/ });
	await expect(commit).toBeDisabled();
	await code.getByRole('button', { name: 'Stage hello.txt' }).click();
	await expect(code.getByRole('button', { name: 'Unstage hello.txt' })).toBeVisible();
	await expect(commit).toBeDisabled();
	await code.getByLabel('Commit message').fill('add hello from the page');
	await expect(commit).toBeEnabled();
	await commit.click();
	await expect(code.getByRole('button', { name: /^hello\.txt/ })).toHaveCount(0);
	await code.getByRole('radio', { name: 'History' }).click();
	await expect(code.locator('[data-git-log]')).toContainText('add hello from the page');
});

test('discard asks in a dialog that names the file, and cancel keeps it', async ({
	page,
	auto
}) => {
	repoWithSeed(auto);
	const file = join(auto.project, 'seed.txt');
	writeFileSync(file, 'changed' + String.fromCharCode(10));
	const code = await openChanges(page, auto);
	await code.getByRole('button', { name: 'Discard seed.txt' }).click();
	const dialog = page.getByRole('alertdialog');
	await expect(dialog).toContainText('seed.txt');
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	expect(readFileSync(file, 'utf8')).toBe('changed\n');
	await code.getByRole('button', { name: 'Discard seed.txt' }).click();
	await page.getByRole('alertdialog').getByRole('button', { name: 'Discard' }).click();
	await expect(page.getByRole('alertdialog')).toHaveCount(0);
	await expect(code.getByRole('button', { name: 'Discard seed.txt' })).toHaveCount(0);
	expect(readFileSync(file, 'utf8').replaceAll(String.fromCharCode(13), '')).toBe(
		'seed' + String.fromCharCode(10)
	);
});

test('a view link sees the changes without any git buttons', async ({ browser }) => {
	const auto = new Stack();
	auto.config = '[remote]\nview_files = true\n';
	const view = await browser.newContext();
	try {
		await auto.start('auto');
		repoWithSeed(auto);
		const page = await view.newPage();
		await page.goto(await auto.newLink('v'));
		await page.locator('[data-session-list]:visible a').first().click();
		await expect(page.getByRole('paragraph').filter({ hasText: FINAL })).toBeVisible();
		await page.setViewportSize({ width: 1440, height: 900 });
		await openPane(page, 'Code');
		const code = page.locator('[data-code]');
		await expect(code.getByRole('button', { name: /^hello\.txt/ })).toBeVisible();
		await expect(code.getByRole('button', { name: /^(Stage|Unstage|Discard) / })).toHaveCount(0);
		await expect(code.getByLabel('Commit message')).toHaveCount(0);
	} finally {
		await view.close();
		await auto.stop();
	}
});

test('amend brings in the last message, and plan mode disables the git controls', async ({
	page,
	auto
}) => {
	repoWithSeed(auto);
	const code = await openChanges(page, auto);
	await code.getByLabel('Amend the last commit').click();
	await expect(code.getByLabel('Commit message')).toHaveValue('seed the repository');
	await code.getByLabel('Amend the last commit').click();
	await page
		.getByRole('button', { name: /^Mode:/ })
		.first()
		.click();
	await page.getByRole('menuitemradio', { name: /^plan/i }).click();
	await expect(code.getByRole('button', { name: 'Stage hello.txt', exact: true })).toBeDisabled();
	await expect(code.getByRole('button', { name: 'Discard hello.txt', exact: true })).toBeDisabled();
	await expect(code.getByRole('button', { name: /^Commit/ })).toBeDisabled();
});

test('Ctrl+F finds in the transcript, steps round the hits and closes with Escape', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	await page.locator('[data-transcript]').click();
	await page.keyboard.press('Control+f');
	const input = page.getByLabel('Find in this chat', { exact: true });
	await expect(input).toBeFocused();
	await input.fill('hello.txt');
	const count = page.locator('[data-find-count]');
	await expect(count).toHaveText(/^1 of \d+$/);
	const total = Number((await count.textContent())!.split(' of ')[1]);
	await page.getByRole('button', { name: 'Previous match', exact: true }).click();
	await expect(count).toHaveText(`${total} of ${total}`);
	await page.getByRole('button', { name: 'Next match', exact: true }).click();
	await expect(count).toHaveText(`1 of ${total}`);
	await expect(page.locator('[data-found]')).toHaveCount(1);
	await input.fill('zzzz-nothing');
	await expect(count).toHaveText('No matches');
	// A second Ctrl+F brings the focus back.
	await page.getByRole('button', { name: 'Close find', exact: true }).focus();
	await page.keyboard.press('Control+f');
	await expect(input).toBeFocused();
	await input.press('Escape');
	await expect(page.locator('[data-find]')).toHaveCount(0);
});

test('a session that waits for you is in Needs you with a labelled status icon', async ({
	page,
	manual
}) => {
	await page.goto(manual.pair);
	const list = page.locator('[data-session-list]:visible').first();
	// Its row ends in Needs you, and the Needs you page lists it.
	const group = list.locator('[data-session-row]', {
		has: page.locator('[data-row-status]', { hasText: 'Needs you' })
	});
	await expect(group).toHaveCount(1);
	await expect(group.locator('[data-row-status]')).toHaveText('Needs you');
	await expect(group.locator('[data-slot="state-dot"]')).toHaveAttribute('data-state', 'waiting');
	await page.locator('[data-needs-you]:visible').first().click();
	await expect(page.locator('[data-inbox-item][data-mark=waiting]')).toHaveCount(1);
});

test('Needs you denies a request and approves a plan without opening either session', async ({
	page
}) => {
	const stack = new Stack();
	try {
		// The first session waits on the approval of its write; the second, in plan mode, on its plan.
		await stack.start('manual');
		const plan = stack.session(
			'plan it',
			{
				lead: [
					{
						reply: {
							tool_calls: [
								{
									id: 'p1',
									name: 'write',
									input: { path: '.azazel/plans/plan.md', content: '1. Do a\n2. Do b\n' }
								}
							]
						}
					},
					{
						reply: {
							tool_calls: [
								{ id: 'p2', name: 'plan_submit', input: { path: '.azazel/plans/plan.md' } }
							]
						}
					},
					{ reply: { text: 'Carrying out the plan.' } }
				]
			},
			'plan'
		);
		await stack.until({ [stack.sessionId]: 'waiting for you', [plan]: 'waiting for you' });
		await page.goto(stack.pair);
		// Pairing finishes on the hub; going on before it lands leaves the device unpaired.
		await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
		await page.goto(`${new URL(stack.pair).origin}/inbox`);
		const cards = page.locator('[data-inbox-item][data-mark=waiting]');
		await expect(cards).toHaveCount(2);

		const write = cards.filter({ hasText: 'Wants to change' });
		await expect(write.getByRole('link', { name: 'Open to decide' })).toBeVisible();
		await write.getByRole('button', { name: 'Deny', exact: true }).click();
		await expect(page.getByText('Denied.', { exact: true })).toBeVisible();
		// The write was refused: the session goes on without the file and stops waiting.
		await stack.until({ [stack.sessionId]: 'idle' });
		expect(existsSync(join(stack.project, 'hello.txt'))).toBe(false);

		const planned = cards.filter({ hasText: 'Plan ready, 2 steps.' });
		await expect(planned.getByRole('link', { name: 'Open the plan' })).toBeVisible();
		await planned.getByRole('button', { name: 'Approve plan', exact: true }).click();
		await expect(page.getByText('Plan approved.', { exact: true })).toBeVisible();
		await stack.until({ [plan]: 'idle' });
		await expect(cards).toHaveCount(0);
		await page.goto(`${new URL(stack.pair).origin}/s/${plan}`);
		await expect(
			page.getByRole('paragraph').filter({ hasText: 'Carrying out the plan.' })
		).toBeVisible();
	} finally {
		await stack.stop();
	}
});

test('the approval offers Allow once first and Deny last, and no key answers by accident', async ({
	page,
	manual
}) => {
	await page.goto(manual.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	const sheet = page.locator('[data-request="approval"]');
	await expect(sheet).toBeVisible();
	const row = sheet.getByRole('button', {
		name: /^(Allow once|Always allow this session|Always allow|Deny)$/
	});
	const names = (await row.allTextContents()).map((n) => n.trim());
	expect(names[0]).toBe('Allow once');
	expect(names[names.length - 1]).toBe('Deny');
	// The focus is on the card's title, not on an answer: Enter and Space answer nothing.
	await expect(sheet.locator('[data-prompt-title]')).toBeFocused();
	await page.keyboard.press('Enter');
	await page.keyboard.press('Space');
	await expect(sheet).toBeVisible();
	await page.getByRole('button', { name: 'Allow once', exact: true }).click();
	await expect(sheet).toHaveCount(0);
});

test('scrolling up unpins the transcript and the Latest button brings it back', async ({
	page,
	auto
}) => {
	await page.setViewportSize({ width: 1024, height: 320 });
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	const box = page.locator('[data-transcript]');
	const overflow = await box.evaluate((el) => el.scrollHeight - el.clientHeight);
	expect(overflow).toBeGreaterThan(100);
	await expect(page.locator('[data-to-bottom]')).toHaveCount(0);
	await box.hover();
	await page.mouse.wheel(0, -2000);
	const latest = page.getByRole('button', { name: 'Scroll to the latest message', exact: true });
	await expect(latest).toBeVisible();
	await latest.click();
	await expect(latest).toHaveCount(0);
});

test('the transcript is a log and the state is announced politely', async ({ page, manual }) => {
	await page.goto(manual.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await expect(page.getByRole('log', { name: 'Conversation', exact: true })).toBeAttached();
	const status = page.locator('[data-live-status]');
	await expect(status).toHaveText('Waiting for your approval');
	await expect(status).toHaveAttribute('aria-live', 'polite');
	await page.getByRole('button', { name: 'Allow once', exact: true }).click();
	await expect(status).toHaveText('Idle');
});

test.use({ viewport: { width: 1440, height: 900 } });
test('older rows load as the reader nears the top and their place is kept', async ({ page }) => {
	const stack = new Stack();
	try {
		await stack.start('auto', false, ['--set', `remote.folders=['${stack.project}']`]);
		const last = stack.writeLongSession(40);
		await resumeEarlier(page, stack);
		await expect(page.getByRole('paragraph').filter({ hasText: last })).toBeVisible();
		const scroller = page.locator('[data-transcript]');
		const turns = page.locator('[data-turn]');
		const first = await turns.count();
		await scroller.hover();
		// A wheel unpins the transcript. Stop above the load margin, note where a turn stands, then
		// go on into the margin: the page loads older rows by itself.
		const at = () => scroller.evaluate((el) => el.scrollTop);
		await page.mouse.wheel(0, -((await at()) - 400));
		await expect.poll(at).toBeCloseTo(400, -1);
		expect(await turns.count()).toBe(first);
		const name = (await turns.nth(Math.floor(first / 2)).innerText()).split(/\n/)[0].trim();
		// Older turns will stand before it, so it is found again by its text.
		const mine = turns.filter({ hasText: name }).first();
		const gap = async () => (await mine.boundingBox())!.y - (await scroller.boundingBox())!.y;
		const before = await gap();
		const y = await at();
		await page.mouse.wheel(0, -(y - 200));
		await expect.poll(() => turns.count()).toBeGreaterThan(first);
		// Rows were added above it, yet it stands where the wheel left it.
		await expect.poll(gap).toBeCloseTo(before + (y - 200), -1);
	} finally {
		await stack.stop();
	}
});

test.describe('the reader moves on a long session', () => {
	test.use({ viewport: { width: 1440, height: 900 } });
	const open = async (page: Page, stack: Stack) => {
		await stack.start('auto', false, ['--set', `remote.folders=['${stack.project}']`]);
		const last = stack.writeLongSession(40);
		await resumeEarlier(page, stack);
		await expect(page.getByRole('paragraph').filter({ hasText: last })).toBeVisible();
	};
	const latest = (page: Page) => page.getByRole('button', { name: 'Scroll to the latest message' });

	test('a find jump leaves the bottom and keeps the hit in view', async ({ page }) => {
		const stack = new Stack();
		try {
			await open(page, stack);
			await page.locator('[data-transcript]').click({ position: { x: 400, y: 300 } });
			// Find looks at loaded rows only: bring the older ones in first.
			// From the keyboard: a pinned transcript may scroll the button away under a pointer.
			await page.getByRole('button', { name: 'Load earlier messages' }).press('Enter');
			await expect(
				page.getByRole('paragraph').filter({ hasText: 'Question number 31' })
			).toBeAttached();
			await page.keyboard.press('Control+f');
			await page.getByLabel('Find in this chat', { exact: true }).fill('Question number 31');
			await expect(latest(page)).toBeVisible();
			const hit = page.locator('[data-found]');
			const pane = (await page.locator('[data-transcript]').boundingBox())!;
			await expect
				.poll(async () => {
					const b = await hit.boundingBox();
					return !!b && b.y >= pane.y - 1 && b.y + b.height <= pane.y + pane.height + 1;
				})
				.toBe(true);
		} finally {
			await stack.stop();
		}
	});

	test('a key that scrolls unpins the transcript', async ({ page }) => {
		const stack = new Stack();
		try {
			await open(page, stack);
			// Focus without a pointer: a click would itself count as the reader's move for a while.
			await page.locator('[data-transcript]').focus();
			await expect(latest(page)).toHaveCount(0);
			await page.keyboard.press('PageUp');
			await expect(latest(page)).toBeVisible();
		} finally {
			await stack.stop();
		}
	});
});

test('Escape on a find button closes the bar and does not stop the agent', async ({ page }) => {
	const stack = new Stack();
	try {
		await stack.start('auto', false);
		stack.mockTools = true;
		const id = stack.session('wait for it', {
			lead: [
				{
					reply: {
						text: 'Waiting for the file.',
						tool_calls: [{ id: 'c2', name: 'test_wait', input: { ms: 600_000 } }]
					}
				}
			]
		});
		await stack.until({ [id]: 'working' });
		await page.goto(stack.pair);
		// Pairing finishes on the hub; going on before it lands leaves the device unpaired.
		await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
		await page.goto(`${new URL(stack.pair).origin}/s/${id}`);
		const stop = page.getByRole('button', { name: 'Stop the agent' });
		await expect(stop).toBeVisible();
		await page.locator('[data-transcript]').click({ position: { x: 400, y: 300 } });
		await page.keyboard.press('Control+f');
		await page.getByLabel('Find in this chat', { exact: true }).fill('file');
		await page.getByRole('button', { name: 'Next match', exact: true }).click();
		await page.keyboard.press('Escape');
		await expect(page.locator('[data-find]')).toHaveCount(0);
		// Nothing to wait for: this gives a stop that should not have been sent time to show.
		await page.waitForTimeout(500);
		await expect(stop).toBeVisible();
	} finally {
		await stack.stop();
	}
});

test.describe('find shows the current match', () => {
	test.use({ viewport: { width: 1440, height: 900 } });
	test('stepping between two hits in one message moves the highlight', async ({ page }) => {
		const stack = new Stack();
		try {
			await stack.start('auto', false, ['--set', `remote.folders=['${stack.project}']`]);
			const last = stack.writeLongSession(40);
			await resumeEarlier(page, stack);
			await expect(page.getByRole('paragraph').filter({ hasText: last })).toBeVisible();
			await page.locator('[data-transcript]').click({ position: { x: 400, y: 300 } });
			await page.keyboard.press('Control+f');
			// Every question and answer has "number" in it, so each message has one hit; step to the next.
			await page.getByLabel('Find in this chat', { exact: true }).fill('number');
			await expect(page.getByText(/^\d+ of \d+$/)).toBeVisible();
			const at = () =>
				page.evaluate(() => {
					const r = [...(CSS.highlights.get('find-current') ?? [])][0] as Range | undefined;
					return r ? r.getBoundingClientRect().top : null;
				});
			const first = await at();
			expect(first).not.toBeNull();
			await page.getByRole('button', { name: 'Next match', exact: true }).click();
			await expect.poll(at).not.toBe(first);
			const pane = (await page.locator('[data-transcript]').boundingBox())!;
			const y = (await at())!;
			expect(y).toBeGreaterThanOrEqual(pane.y);
			expect(y).toBeLessThanOrEqual(pane.y + pane.height);
		} finally {
			await stack.stop();
		}
	});
});

test('the transcript stays pinned to the bottom while a reply streams in', async ({
	page,
	auto
}) => {
	await page.setViewportSize({ width: 1024, height: 320 });
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	const box = page.locator('[data-transcript]');
	await expect
		.poll(() => box.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight))
		.toBeLessThanOrEqual(1);
	await expect(page.locator('[data-to-bottom]')).toHaveCount(0);
});

test('a double press on Allow once sends one answer', async ({ page, manual }) => {
	await page.goto(manual.pair);
	await page.locator('[data-session-list]:visible a').first().click();
	await expect(page.locator('[data-request="approval"]')).toBeVisible();
	await page.getByRole('button', { name: 'Allow once', exact: true }).dblclick();
	await ranCleanly(page, manual);
	await expect(page.locator('[data-request="approval"]')).toHaveCount(0);
	await expect(
		page
			.getByRole('textbox', { name: 'Message' })
			.or(page.getByRole('combobox', { name: 'Message' }))
	).toBeFocused();
});

test('a session that finishes while another is open is marked unread in the list and the badge', async ({
	page
}) => {
	const stack = new Stack();
	try {
		await stack.start('auto', false);
		stack.mockTools = true;
		const other = stack.session('short job', {
			lead: [
				{
					reply: {
						text: 'Waiting.',
						tool_calls: [{ id: 'c2', name: 'test_wait', input: { ms: 4000 } }]
					}
				},
				{ reply: { text: 'Done.' } }
			]
		});
		await stack.until({ [other]: 'working' });
		await page.goto(stack.pair);
		// Pairing finishes on the hub; going on before it lands leaves the device unpaired.
		await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
		await page.goto(`${new URL(stack.pair).origin}/s/${stack.sessionId}`);
		await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();
		await stack.until({ [other]: 'idle' });
		await expect(
			page.locator('[data-row-status]', { hasText: 'Finished, not read yet' })
		).toHaveCount(1, { timeout: 15_000 });
		await expect(page.getByRole('button', { name: 'Search sessions, 1 need you' })).toBeAttached();
	} finally {
		await stack.stop();
	}
});

test.describe('stopping every sub-agent at once', () => {
	test.use({ viewport: { width: 1440, height: 900 } });

	test('Stop all asks once, names the count and ends both agents', async ({ page }) => {
		const stack = new Stack();
		try {
			await stack.start('auto', false);
			stack.mockTools = true;
			const wait = [
				{ reply: { tool_calls: [{ id: 'w', name: 'test_wait', input: { ms: 600_000 } }] } }
			];
			const id = stack.session('two helpers', {
				lead: [
					{
						reply: {
							text: 'Two hands.',
							tool_calls: [
								{
									id: 't1',
									name: 'task',
									input: {
										agents: ['one', 'two'].map((name) => ({
											agent: 'coder',
											name,
											model: `mock/${name}`,
											prompt: 'Wait.'
										}))
									}
								}
							]
						}
					},
					{ reply: { text: 'They were stopped.' } }
				],
				one: wait,
				two: wait
			});
			await stack.until({ [id]: 'working' });
			await page.goto(stack.pair);
			await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
			await page.goto(`${new URL(stack.pair).origin}/s/${id}`);
			const bar = page.locator('[data-agent-bar]');
			const all = bar.getByRole('button', { name: 'Stop all' });
			await expect(all).toBeEnabled();
			for (const n of ['one', 'two'])
				await expect(bar.locator(`[data-agent-chip="${n}"] [data-slot=state-dot]`)).toHaveAttribute(
					'data-state',
					'working'
				);
			await all.click();
			const sure = page.getByRole('alertdialog', { name: 'Stop 2 agents?' });
			await sure.getByRole('button', { name: 'Stop all' }).click();
			await expect(sure).toHaveCount(0);
			await expect(all).toBeDisabled();
			// Stopped agents fold into one chip; opening it brings them back.
			await bar.getByRole('button', { name: '2 done' }).click();
			for (const n of ['one', 'two'])
				await expect(
					bar.locator(`[data-agent-chip="${n}"] [data-slot=state-dot]`)
				).not.toHaveAttribute('data-state', 'working');
		} finally {
			await stack.stop();
		}
	});
});

test.describe('the queue of messages waiting for the agent', () => {
	test.use({ viewport: { width: 1440, height: 900 } });

	async function working(page: Page, stack: Stack, ms: number) {
		await stack.start('auto', false);
		stack.mockTools = true;
		const id = stack.session('wait for it', {
			lead: [
				{
					reply: {
						text: 'Waiting.',
						tool_calls: [{ id: 'c2', name: 'test_wait', input: { ms } }]
					}
				},
				{ reply: { text: 'first answer' } },
				{ reply: { text: 'second answer' } },
				{ reply: { text: 'third answer' } }
			]
		});
		await stack.until({ [id]: 'working' });
		await page.goto(stack.pair);
		// Pairing finishes on the hub; going on before it lands leaves the device unpaired.
		await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
		await page.goto(`${new URL(stack.pair).origin}/s/${id}`);
		const box = page.getByRole('combobox', { name: 'Message' });
		await expect(page.getByRole('button', { name: 'Stop the agent' })).toBeVisible();
		const queue = async (text: string) => {
			await box.fill(text);
			await box.press('Control+Enter');
			await expect(page.locator('[data-queued]').filter({ hasText: text })).toBeVisible();
		};
		return { queue, rows: () => page.locator('[data-queued]') };
	}

	test('queued messages can be edited, reordered and removed, and the agent gets them in that order', async ({
		page
	}) => {
		const stack = new Stack();
		try {
			const { queue, rows } = await working(page, stack, 8000);
			await queue('alpha');
			await queue('bravo');
			await queue('charlie');
			await rows()
				.filter({ hasText: 'alpha' })
				.getByRole('button', { name: /^Remove:/ })
				.click();
			await rows()
				.filter({ hasText: 'bravo' })
				.getByRole('button', { name: /^Edit:/ })
				.click();
			const edit = page.getByRole('textbox', { name: 'Edit queued message', exact: true });
			await edit.fill('bravo edited');
			await page.getByRole('button', { name: 'Save', exact: true }).click();
			await rows()
				.filter({ hasText: 'charlie' })
				.getByRole('button', { name: /^Move up:/ })
				.click();
			await expect(rows()).toHaveText([/charlie/, /bravo edited/]);
			const users = page.locator('[data-transcript]').getByText(/^(charlie|bravo edited)$/);
			await expect(users).toHaveText(['charlie', 'bravo edited'], { timeout: 30_000 });
			await expect(page.getByText('alpha', { exact: true })).toHaveCount(0);
			await expect(rows()).toHaveCount(0);
		} finally {
			await stack.stop();
		}
	});

	test('send now takes a queued message out of the drawer', async ({ page }) => {
		const stack = new Stack();
		try {
			const { queue, rows } = await working(page, stack, 8000);
			await queue('urgent');
			await rows()
				.getByRole('button', { name: /^Send now:/ })
				.click();
			await expect(rows()).toHaveCount(0);
			await expect(
				page.locator('[data-transcript]').getByText('urgent', { exact: true })
			).toBeVisible({
				timeout: 30_000
			});
		} finally {
			await stack.stop();
		}
	});
});

test('the palette runs an action, and Control+2 jumps to the second session', async ({
	page,
	auto
}) => {
	auto.session('second', { lead: [{ reply: { text: 'Second.' } }] });
	await page.goto(auto.pair);
	await expect(page.locator('[data-session-list]:visible').first().getByRole('link')).toHaveCount(
		2
	);
	await page.keyboard.press('Control+1');
	await page.waitForURL(/\/s\/[^/]+$/);
	const first = page.url();
	await page.keyboard.press('Control+2');
	await page.waitForURL((u) => u.href !== first && /\/s\/[^/]+$/.test(u.pathname));
	await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();

	await page.keyboard.press('Control+k');
	const palette = page.getByRole('dialog', { name: 'Command palette' });
	await expect(palette).toBeVisible();
	await palette.getByRole('combobox').fill('Settings: About');
	await palette.getByRole('option', { name: /^Settings: About/ }).click();
	await expect(page.locator('[role=dialog][data-settings] [data-pane="about"]')).toBeVisible();
});

test('a key is rebound in Settings, a clash is shown, and the new key works after a reload', async ({
	page,
	auto
}) => {
	await openSession(page, auto);
	const win = await openSettings(page);
	await win.getByRole('tab', { name: 'Keyboard shortcuts', exact: true }).click();
	const change = (title: string) =>
		win.getByRole('button', { name: `Change the key of ${title}`, exact: true });

	await change('Settings').click();
	await page.keyboard.press('Control+k');
	await expect(win.locator('[data-conflict]')).toContainText('Command palette');
	await win.locator('[data-conflict]').getByRole('button', { name: 'Cancel', exact: true }).click();
	await expect(win.locator('[data-conflict]')).toHaveCount(0);

	await change('Command palette').click();
	await page.keyboard.press('Control+j');
	await expect(
		win.locator('[data-binding="palette"]').getByText('J', { exact: true })
	).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(win).toBeHidden();

	await page.reload();
	await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();
	const palette = page.getByRole('dialog', { name: 'Command palette' });
	await page.keyboard.press('Control+k');
	await expect(palette).toHaveCount(0);
	await page.keyboard.press('Control+j');
	await expect(palette).toBeVisible();

	// Reset puts the default back, and the new key stops working.
	await page.keyboard.press('Escape');
	await expect(palette).toHaveCount(0);
	const again = await openSettings(page);
	await again.getByRole('tab', { name: 'Keyboard shortcuts', exact: true }).click();
	await again
		.getByRole('button', { name: 'Reset the key of Command palette', exact: true })
		.click();
	await expect(
		again.getByRole('button', { name: 'Reset the key of Command palette', exact: true })
	).toHaveCount(0);
	await page.keyboard.press('Escape');
	await page.keyboard.press('Control+j');
	await expect(palette).toHaveCount(0);
	await page.keyboard.press('Control+k');
	await expect(palette).toBeVisible();
});

test('the Code tab edits and saves a file, shows a banner when the agent changes it, and uploads a file', async ({
	page,
	auto
}) => {
	await page.goto(auto.pair);
	await page.locator('[data-session-list]:visible').first().waitFor();
	await page.locator('[data-session-list]:visible a').first().click();
	await ranCleanly(page, auto);
	const file = join(auto.project, 'edit.txt');
	writeFileSync(file, 'one\r\ntwo\r\n');
	await page.setViewportSize({ width: 1440, height: 900 });
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	await code.getByRole('radio', { name: 'Files' }).click();
	await code.getByRole('button', { name: /^edit\.txt/ }).click();
	await expect(code.locator('[data-viewer] .cm-content')).toContainText('two');
	await code.locator('[data-edit]').click();
	await code.locator('[data-viewer] .cm-content').click();
	await page.keyboard.press('Control+End');
	await page.keyboard.type('three');
	await expect(code.locator('[data-dirty]')).toBeVisible();
	await page.keyboard.press('Control+s');
	await expect(code.locator('[data-dirty]')).toHaveCount(0);
	expect(readFileSync(file, 'utf8')).toBe('one\r\ntwo\r\nthree');
	// Another writer changes the file while it is open: a save is refused and the banner shows.
	writeFileSync(file, 'agent\r\n');
	await page.keyboard.type('x');
	await page.keyboard.press('Control+s');
	await expect(code.locator('[data-changed]')).toBeVisible();
	expect(readFileSync(file, 'utf8')).toBe('agent\r\n');
	await code.locator('[data-reload]').click();
	await expect(code.locator('[data-viewer] .cm-content')).toContainText('agent');
	// An upload is attached to the composer as an @ reference.
	await page.locator('[data-upload-input]').setInputFiles({
		name: 'note.txt',
		mimeType: 'text/plain',
		buffer: Buffer.from('hello')
	});
	// A project without `.azazel` keeps uploads in the home's data for it, named by an absolute path.
	const message = page.getByRole('combobox', { name: 'Message' });
	await expect(message).toHaveValue(/uploads\/note\.txt"? $/);
	const mention = (await message.inputValue()).trim().replace(/^@"?|"$/g, '');
	expect(mention).not.toContain('.azazel/uploads');
	expect(existsSync(join(auto.project, '.azazel'))).toBe(false);
	expect(readFileSync(mention, 'utf8')).toBe('hello');
});

test('a tool output over 64 KiB is cut for the page and Show all loads the rest', async ({
	page
}) => {
	const stack = new Stack();
	// The agent itself cuts a result at 50 KB; raise that so that the page's own cut is what shows.
	stack.config = '[tools]\nmax_result_bytes = 400000\n';
	const text =
		Array.from({ length: 1500 }, (_, i) => `row ${i} ${'x'.repeat(90)}`).join('\n') + '\nEND-MARK';
	try {
		await stack.start('auto', false, [], {
			lead: [
				{ reply: { text: 'Ready.' } },
				{
					reply: {
						tool_calls: [{ id: 'w', name: 'write', input: { path: 'big.txt', content: text } }]
					}
				},
				{ reply: { tool_calls: [{ id: 'big', name: 'read', input: { path: 'big.txt' } }] } },
				{ reply: { text: 'Read it.' } }
			]
		});
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible a').first().click();
		// Only a frame sent live is cut; the history of a finished run is not.
		await expect(page.getByRole('log').getByText('Ready.')).toBeVisible();
		await page.getByRole('combobox', { name: 'Message' }).fill('go');
		await page.getByRole('button', { name: 'Send', exact: true }).click();
		await page.getByRole('button', { name: /Created a file, read a file/ }).click();
		const card = page.locator('[data-tool="read"]');
		const cut = card.locator('[data-tool-truncated]');
		await expect(cut).toContainText('Cut at');
		await cut.getByRole('button', { name: 'Show all' }).click();
		await expect(cut).toHaveCount(0);
		await expect(card.locator('[data-tool-output]')).toContainText('END-MARK');
	} finally {
		await stack.stop();
	}
});

test('a failed run offers recovery for its kind and Retry runs it again', async ({ page }) => {
	const stack = new Stack();
	try {
		await stack.start('auto', false, [], {
			lead: [
				{ reply: { text: 'Ready.' } },
				{ events: [{ type: 'error', error: { kind: 'invalid_request', detail: 'Refused' } }] },
				{ reply: { text: 'Second time lucky.' } }
			]
		});
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible a').first().click();
		await expect(page.getByText('Ready.').first()).toBeVisible();
		// The kind rides on the live frame, so the run that fails is one sent from the page.
		await page.getByRole('combobox', { name: 'Message' }).fill('do it');
		await page.getByRole('button', { name: 'Send', exact: true }).click();
		const recovery = page.locator('[data-recovery="provider"]');
		await expect(recovery.getByRole('button', { name: 'Switch model' })).toBeVisible();
		await recovery.getByRole('button', { name: 'Retry' }).click();
		await expect(page.getByRole('log').getByText('Second time lucky.')).toBeVisible();
	} finally {
		await stack.stop();
	}
});

const TERMINAL = '[data-terminal-screen]';
const FULL = '[remote]\nfull_access = true\n';

/**
 * Focuses the shell on the screen once it takes input: keys typed while its replay is being drawn
 * are dropped, and something is on the screen only after that.
 */
async function focusShell(screen: Locator) {
	await expect(screen.locator('.xterm-rows')).toHaveText(/\S/);
	await screen.locator('.xterm-helper-textarea').focus();
}

test('the providers are asked for only with full access, and a refused key is not kept', async ({
	browser,
	page
}) => {
	const asked = (p: Page) => {
		const urls: string[] = [];
		p.on('request', (r) => {
			if (new URL(r.url()).pathname.startsWith('/api/providers')) urls.push(r.url());
		});
		return urls;
	};
	const providers = async (p: Page) => {
		const win = await openSettings(p);
		await win.getByRole('tab', { name: 'Providers', exact: true }).click();
		return win.locator('[data-pane="providers"]');
	};

	// Without full access: a control link and a view link see why, and the server is not asked.
	const plain = new Stack();
	try {
		await plain.start('auto');
		const control = asked(page);
		await openSession(page, plain);
		await expect((await providers(page)).locator('[data-unavailable]')).toContainText(
			'azazel login'
		);
		const view = await browser.newContext();
		try {
			const watcher = await view.newPage();
			const watched = asked(watcher);
			await watcher.goto(await plain.newLink('v'));
			await watcher.locator('[data-session-list]:visible a').first().click();
			await watcher.waitForURL(/\/s\/[^/]+$/);
			await expect((await providers(watcher)).locator('[data-unavailable]')).toContainText(
				'not available from this device'
			);
			expect(watched).toEqual([]);
		} finally {
			await view.close();
		}
		expect(control).toEqual([]);
	} finally {
		await plain.stop();
	}

	// With full access: the list is read; a key the server refuses is gone from the field.
	const full = new Stack();
	full.config = FULL;
	try {
		await full.start('auto', false);
		const listed = page.waitForResponse(
			(r) => new URL(r.url()).pathname === '/api/providers' && r.ok()
		);
		await openSession(page, full);
		const pane = await providers(page);
		await listed;
		const row = pane.locator('[data-provider]').first();
		const id = (await row.getAttribute('data-provider'))!;
		const sent: { url: string; method: string; header?: string }[] = [];
		await page.route('**/api/providers/*/key', async (route) => {
			const r = route.request();
			sent.push({ url: r.url(), method: r.method(), header: r.headers()['x-azazel'] });
			await route.fulfill({
				status: 400,
				contentType: 'application/json',
				body: JSON.stringify({ error: 'refused by the test' })
			});
		});
		await row.getByRole('button', { name: /^Sign in to / }).click();
		const sheet = page.getByRole('dialog', { name: /^Sign in to / });
		const field = sheet.getByLabel('API key');
		// Masked, and not a password field a manager would keep or fill.
		await expect(field).toHaveAttribute('type', 'text');
		expect(
			await field.evaluate((el) => getComputedStyle(el).getPropertyValue('-webkit-text-security'))
		).toBe('disc');
		await field.fill('sk-e2e-refused-0123');
		await sheet.getByRole('button', { name: 'Save key' }).click();
		await expect(sheet.getByRole('alert')).toContainText('refused by the test');
		await expect(field).toHaveValue('');
		expect(sent).toHaveLength(1);
		expect(sent[0].method).toBe('PUT');
		expect(sent[0].header).toBe('1');
		expect(new URL(sent[0].url).pathname).toBe(`/api/providers/${encodeURIComponent(id)}/key`);
		await expect(row).toContainText('Not signed in');
	} finally {
		await full.stop();
	}
});

test('a control link with full access runs a command in the Terminal tab and sees it after a reload', async ({
	page
}) => {
	const stack = new Stack();
	stack.config = FULL;
	try {
		await stack.start('auto', false);
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible').first().waitFor();
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		await openPane(page, 'Terminal');
		const screen = page.locator(TERMINAL);
		await expect(screen.locator('.xterm-helper-textarea')).toBeAttached();
		await expect(page.locator('[data-terminal-state]')).toHaveCount(0);
		await focusShell(screen);
		await page.keyboard.type('echo hi');
		await page.keyboard.press('Enter');
		// The typed line is "... echo hi"; the answer is a line of its own.
		const answer = screen.locator('.xterm-rows > div').filter({ hasText: /^hi$/ });
		await expect(answer).toHaveCount(1);
		await page.reload();
		await openPane(page, 'Terminal');
		await expect(screen.locator('.xterm-rows > div').filter({ hasText: /^hi$/ })).toHaveCount(1);
	} finally {
		await stack.stop();
	}
});

test('two shells in the Terminal pane have separate output', async ({ page }) => {
	const stack = new Stack();
	stack.config = FULL;
	try {
		await stack.start('auto', false);
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible').first().waitFor();
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		await openPane(page, 'Terminal');
		const screen = page.locator(`${TERMINAL}:visible`);
		const answer = (word: string) =>
			screen.locator('.xterm-rows > div').filter({ hasText: new RegExp(`^${word}$`) });
		await expect(page.getByRole('tab', { name: 'Shell 1' })).toBeVisible();
		await expect(page.locator('[data-terminal-state]:visible')).toHaveCount(0);
		await focusShell(screen);
		await page.keyboard.type('echo one');
		await page.keyboard.press('Enter');
		await expect(answer('one')).toHaveCount(1);
		await page.getByRole('button', { name: 'New shell' }).click();
		await expect(page.getByRole('tab', { name: 'Shell 2' })).toHaveAttribute(
			'aria-selected',
			'true'
		);
		await expect(page.locator('[data-terminal-state]:visible')).toHaveCount(0);
		await focusShell(screen);
		await page.keyboard.type('echo two');
		await page.keyboard.press('Enter');
		await expect(answer('two')).toHaveCount(1);
		await expect(answer('one')).toHaveCount(0);
		await page.getByRole('tab', { name: 'Shell 1' }).click();
		await expect(answer('one')).toHaveCount(1);
		await expect(answer('two')).toHaveCount(0);
	} finally {
		await stack.stop();
	}
});

test('three shell tabs each show their own output and the session page keeps working', async ({
	page
}) => {
	const stack = new Stack();
	stack.config = FULL;
	try {
		await stack.start('auto', false);
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible').first().waitFor();
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		await openPane(page, 'Terminal');
		const screen = page.locator(`${TERMINAL}:visible`);
		const answer = (word: string) =>
			screen.locator('.xterm-rows > div').filter({ hasText: new RegExp(`^${word}$`) });
		const words = ['alpha', 'bravo', 'charlie'];
		for (const [i, word] of words.entries()) {
			if (i > 0) await page.getByRole('button', { name: 'New shell' }).click();
			await expect(page.getByRole('tab', { name: `Shell ${i + 1}` })).toHaveAttribute(
				'aria-selected',
				'true'
			);
			await expect(page.locator('[data-terminal-state]:visible')).toHaveCount(0);
			await focusShell(screen);
			await page.keyboard.type(`echo ${word}`);
			await page.keyboard.press('Enter');
			await expect(answer(word)).toHaveCount(1);
		}
		for (const [i, word] of words.entries()) {
			await page.getByRole('tab', { name: `Shell ${i + 1}` }).click();
			await expect(answer(word)).toHaveCount(1);
		}
		await expect(page.getByRole('button', { name: 'New shell' })).toBeDisabled();
		await expect(page.getByRole('combobox', { name: 'Message' })).toBeVisible();
	} finally {
		await stack.stop();
	}
});

test('a view link, and a control link without full access, have no Terminal button', async ({
	browser,
	auto
}) => {
	const view = await browser.newContext();
	try {
		const page = await view.newPage();
		await page.goto(await auto.newLink('v'));
		await page.locator('[data-session-list]:visible').first().waitFor();
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		const header = page.locator('[data-session-header]');
		await expect(header.getByRole('button', { name: 'Usage and agents' })).toBeVisible();
		await expect(header.getByRole('button', { name: 'Terminal' })).toHaveCount(0);
	} finally {
		await view.close();
	}
	// `auto` has no full access: a control link has no button either.
	const control = await browser.newContext();
	try {
		const page = await control.newPage();
		await page.goto(auto.pair);
		await page.locator('[data-session-list]:visible').first().waitFor();
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		const header = page.locator('[data-session-header]');
		await expect(header.getByRole('button', { name: 'Usage and agents' })).toBeVisible();
		await expect(header.getByRole('button', { name: 'Terminal' })).toHaveCount(0);
	} finally {
		await control.close();
	}
});

test('two tabs share the draft of a session, and signing out in one signs out the other', async ({
	browser,
	auto
}) => {
	const context = await browser.newContext();
	const one = await context.newPage();
	await one.goto(auto.pair);
	await expect(one.locator('[data-session-list]:visible').first()).toBeVisible();
	const session = new URL(auto.pair).origin + `/s/${auto.sessionId}`;
	await one.goto(session);
	const two = await context.newPage();
	await two.goto(session);
	const box = (p: Page) => p.getByRole('combobox', { name: 'Message' });
	await expect(box(one)).toBeVisible();
	await expect(box(two)).toBeVisible();
	await box(one).fill('half a thought');
	await expect(box(two)).toHaveValue('half a thought');
	await box(two).fill('');
	await expect(box(one)).toHaveValue('');

	await one.keyboard.press('Control+.');
	const win = one.locator('[role=dialog][data-settings]');
	await win
		.getByRole('tab', { name: /devices|account/i })
		.first()
		.click();
	await win.getByRole('button', { name: 'Sign out' }).click();
	await expect(two.locator('[data-welcome="needs-link"]')).toBeVisible();
	await context.close();
});

test('the manifest is served and the service worker registers', async ({ page, auto }) => {
	await page.goto(auto.pair);
	const manifest = await page.request.get(new URL('/manifest.webmanifest', auto.pair).href);
	expect((await manifest.json()).display).toBe('standalone');
	const scope = await page.evaluate(async () => (await navigator.serviceWorker.ready).scope);
	expect(scope).toMatch(/\/$/);
});

test('the Preview tab opens a dev server whose module script and fetch run in the sandbox', async ({
	page,
	context
}) => {
	const { createServer } = await import('node:http');
	const upstream = createServer((req, res) => {
		if (req.url?.endsWith('/main.js')) {
			res.writeHead(200, { 'content-type': 'text/javascript' });
			res.end(
				"const r = await fetch('./data.json'); const d = await r.json(); document.title = 'module ' + d.ok;"
			);
		} else if (req.url?.endsWith('/data.json')) {
			res.writeHead(200, { 'content-type': 'application/json' });
			res.end('{"ok":"ran"}');
		} else {
			res.writeHead(200, { 'content-type': 'text/html' });
			res.end('<!doctype html><title>start</title><script type="module" src="./main.js"></script>');
		}
	});
	await new Promise<void>((done) => upstream.listen(0, '127.0.0.1', done));
	const port = (upstream.address() as { port: number }).port;
	const stack = new Stack();
	stack.config = FULL;
	try {
		await stack.start('auto', false);
		await page.goto(stack.pair);
		await page.locator('[data-session-list]:visible a').first().click();
		await page.waitForURL(/\/s\/[^/]+$/);
		await page
			.locator('[data-session-header]')
			.getByRole('button', { name: 'Preview', exact: true })
			.click();
		await page.getByRole('textbox', { name: 'Port to preview' }).fill(String(port));
		const opened = context.waitForEvent('page');
		await page.getByRole('button', { name: 'Open' }).click();
		const tab = await opened;
		await expect(tab).toHaveTitle('module ran');
	} finally {
		await stack.stop();
		upstream.close();
	}
});

test('a destructive call is allowed only by holding the button', async ({ page }) => {
	const stack = new Stack();
	try {
		await stack.start('auto', false);
		const id = stack.session(
			'reset it',
			{
				lead: [
					{
						reply: {
							tool_calls: [{ id: 'c1', name: 'shell', input: { command: 'git reset --hard' } }]
						}
					},
					{ reply: { text: 'Reset.' } }
				]
			},
			'manual'
		);
		await page.goto(stack.pair);
		await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
		await page.goto(`${new URL(stack.pair).origin}/s/${id}`);
		const card = page.locator('[data-request="approval"]');
		await expect(card).toBeVisible();
		const hold = card.getByRole('button', { name: 'Hold to allow', exact: true });
		// A click and a key press are too short to allow anything.
		await hold.click();
		await hold.press('Enter');
		await hold.press('Space');
		await expect(card).toBeVisible();
		await expect(hold).toBeVisible();
		await hold.hover();
		await page.mouse.down();
		await expect(card).toHaveCount(0);
		await page.mouse.up();
	} finally {
		await stack.stop();
	}
});

test('several questions are taken one at a time and Back keeps the answers', async ({ page }) => {
	const stack = new Stack();
	try {
		await stack.start('auto', false);
		const id = stack.session('ask me', {
			lead: [
				{
					reply: {
						tool_calls: [
							{
								id: 'c1',
								name: 'ask_user',
								input: {
									questions: [
										{ question: 'Which store?', options: ['sqlite', 'postgres'] },
										{ question: 'Anything else?' },
										{ question: 'Apply it?', type: 'confirm' }
									]
								}
							}
						]
					}
				},
				{ reply: { text: 'Thanks.' } }
			]
		});
		await page.goto(stack.pair);
		await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
		await page.goto(`${new URL(stack.pair).origin}/s/${id}`);
		const card = page.locator('[data-request="ui"]');
		await expect(card).toBeVisible();
		const step = card.locator('[data-question-step]');
		const next = card.getByRole('button', { name: 'Next', exact: true });
		const back = card.getByRole('button', { name: 'Back', exact: true });
		await expect(step).toHaveText('1 of 3');
		await card.getByRole('radio', { name: 'postgres' }).click();
		await next.click();
		await expect(step).toHaveText('2 of 3');
		await card.getByLabel('Your answer').fill('keep the old rows');
		await next.click();
		await expect(step).toHaveText('3 of 3');
		await card.getByRole('radio', { name: 'Yes' }).click();
		await back.click();
		await expect(card.getByLabel('Your answer')).toHaveValue('keep the old rows');
		await back.click();
		await expect(card.getByRole('radio', { name: 'postgres' })).toBeChecked();
		await next.click();
		await next.click();
		await expect(card.getByRole('radio', { name: 'Yes' })).toBeChecked();
		await card.getByRole('button', { name: 'Send answer', exact: true }).click();
		await expect(card).toHaveCount(0);
		await expect(page.getByRole('paragraph').filter({ hasText: 'Thanks.' })).toBeVisible();
	} finally {
		await stack.stop();
	}
});

test.describe('a prompt on a phone', () => {
	test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
	test('the card stands in the place of the composer, is reached by keyboard, and the composer comes back', async ({
		page,
		manual
	}) => {
		await page.goto(manual.pair);
		await page.locator('[data-session-list]:visible a').first().click();
		const card = page.locator('[data-request="approval"]');
		await expect(card).toBeVisible();
		await expect(card).toBeInViewport();
		await expect(page.locator('[data-composer]')).toBeHidden();
		await expect(card.locator('[data-prompt-title]')).toBeFocused();
		const allow = page.getByRole('button', { name: 'Allow once', exact: true });
		for (let i = 0; i < 8; i++) {
			if (await allow.evaluate((el) => el === document.activeElement)) break;
			await page.keyboard.press('Tab');
		}
		await expect(allow).toBeFocused();
		await page.keyboard.press('Enter');
		await expect(card).toHaveCount(0);
		await expect(page.locator('[data-composer]')).toBeVisible();
		// 16px at least, or iOS zooms the page when the box takes the focus.
		const box = page.getByRole('combobox', { name: 'Message' });
		await expect(box).toBeVisible();
		const size = await box.evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
		expect(size).toBeGreaterThanOrEqual(16);
	});
});

test('an agent page opened by its address, and after a reload, shows what the agent said first', async ({
	page,
	auto
}) => {
	auto.mockTools = true;
	const team = auto.session(
		'split the work',
		{
			lead: [
				{
					reply: {
						text: 'One hand for this.',
						tool_calls: [
							{
								id: 't1',
								name: 'task',
								input: {
									agents: [
										{ agent: 'coder', name: 'store', model: 'mock/store', prompt: 'Run the tests.' }
									]
								}
							}
						]
					}
				}
			],
			store: [
				{
					reply: {
						text: 'Running the tests of the store.',
						tool_calls: [
							{ id: 's1', name: 'test_wait', input: { ms: 600_000, command: 'cargo test' } }
						]
					}
				}
			]
		},
		'auto'
	);
	await auto.until({ [team]: 'working' });
	await page.goto(auto.pair);
	// Pairing sets the cookie while the link loads; going on before the list shows races it.
	await expect(page.locator('[data-session-list]:visible').first()).toBeVisible();
	await page.goto(`${new URL(page.url()).origin}/s/${team}/agents/store`);
	const transcript = page.locator('[data-transcript]');
	await expect(transcript).toContainText('Running the tests of the store.', { timeout: 45_000 });
	await page.reload();
	await expect(transcript).toContainText('Running the tests of the store.', { timeout: 45_000 });
});

test('on azazel serve, a folder nobody trusted is asked about in the page', async ({
	page,
	hosted
}) => {
	mkdirSync(join(hosted.dir, 'workspaces', 'app', '.git'), { recursive: true });
	// A model for the session it starts: the server reads the configuration when a session starts.
	writeFileSync(join(hosted.dir, 'home', 'config.toml'), '[roles]\ndefault = ["mock/lead"]\n');
	await page.goto(`${hosted.url}/login`);
	await page.getByLabel('User name').fill(hosted.user);
	await page.getByLabel('Password').fill(hosted.password);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page).not.toHaveURL(/\/login/);
	await page.getByRole('button', { name: 'New chat', exact: true }).first().click();
	const sheet = page.getByRole('dialog', { name: 'New chat' });
	const folders = sheet.getByRole('list', { name: 'Folders' });
	await folders
		.getByRole('button', { name: /^Open / })
		.first()
		.click();
	await folders.getByRole('button', { name: /app/ }).first().click();
	await sheet.getByRole('button', { name: 'Start', exact: true }).click();
	// The server refuses until the page says yes; Not now starts nothing and leaves the sheet.
	const ask = page.getByRole('alertdialog', { name: 'Trust this folder?' });
	await expect(ask).toBeVisible();
	await expect(ask).toContainText('app');
	await expect(ask).toContainText('can run commands');
	await ask.getByRole('button', { name: 'Not now' }).click();
	await expect(ask).toHaveCount(0);
	await expect(sheet).toBeVisible();
	await expect(page).not.toHaveURL(/\/s\//);
	await sheet.getByRole('button', { name: 'Start', exact: true }).click();
	await expect(ask).toBeVisible();
	await ask.getByRole('button', { name: 'Trust', exact: true }).click();
	await page.waitForURL(/\/s\/[^/]+$/);
});

test('on azazel serve, Projects signs GitHub in with a token, lists the repositories and clones one', async ({
	page,
	hostedGitHub: hosted
}) => {
	const token = 'ghp_0123456789abcdefghijklmnopqrstuvwxyz';
	await page.goto(`${hosted.url}/login`);
	await page.getByLabel('User name').fill(hosted.user);
	await page.getByLabel('Password').fill(hosted.password);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page).not.toHaveURL(/\/login/);
	await page.locator('[data-projects-link]').first().click();
	await expect(page).toHaveURL(/\/projects$/);
	await expect(page.getByText('No projects yet')).toBeVisible();

	await page.getByRole('button', { name: 'Clone from GitHub' }).click();
	const sheet = page.getByRole('dialog', { name: 'Clone from GitHub' });
	const field = sheet.getByLabel('Personal access token');
	await field.fill(token);
	await sheet.getByRole('button', { name: 'Sign in', exact: true }).click();
	// The token is gone from the field and never shown back.
	await expect(sheet).toContainText('Signed in to GitHub as octo');
	await expect(sheet.getByLabel('Personal access token')).toHaveCount(0);
	await expect(page.locator('body')).not.toContainText(token);

	const repos = sheet.getByRole('list', { name: 'Repositories' });
	await expect(repos.getByRole('button')).toHaveCount(2);
	await sheet.getByLabel('Search repositories, or type owner/repo').fill('hel');
	await expect(repos.getByRole('button')).toHaveCount(1);
	await repos.getByRole('button', { name: /octo\/hello/ }).click();
	await sheet.getByRole('button', { name: 'Clone octo/hello' }).click();
	await expect(sheet).toHaveCount(0, { timeout: 30_000 });

	const card = page.locator('[data-project="octo/hello"]');
	await expect(card).toBeVisible();
	await expect(card).toContainText('git');
	expect(existsSync(join(hosted.dir, 'workspaces', 'octo', 'hello', 'README.md'))).toBe(true);

	// A card starts a session in its folder through New chat.
	await card.click();
	await expect(
		page.getByRole('dialog', { name: 'New chat' }).getByRole('textbox', { name: 'Folder' })
	).toHaveValue(/octo.hello$/);
});

test('on azazel serve, a project opens a terminal and a file read-only', async ({
	page,
	hosted
}) => {
	test.setTimeout(90_000);
	await page.setViewportSize({ width: 1440, height: 900 });
	const errors = pageErrors(page);
	const dir = join(hosted.dir, 'workspaces', 'notes');
	mkdirSync(join(dir, '.git'), { recursive: true });
	writeFileSync(join(dir, 'a.txt'), 'hello from a project\n');
	await signInServe(page, hosted);
	await page.goto(`${hosted.url}/projects`);

	await page.locator('[data-project-terminal="notes"]').click();
	const screen = page.locator(`[data-project-tools="terminal"] ${TERMINAL}`);
	await expect(screen.locator('.xterm-helper-textarea')).toBeAttached();
	await expect(page.locator('[data-terminal-state]')).toHaveCount(0, { timeout: 30_000 });
	await focusShell(screen);
	await page.keyboard.type('echo h$((0+1))i');
	await page.keyboard.press('Enter');
	await expect(screen.locator('.xterm-rows > div').filter({ hasText: /^h1i$/ })).toHaveCount(1);
	await page
		.locator('[data-project-tools]')
		.getByRole('button', { name: 'Close', exact: true })
		.click();
	await expect(page.locator('[data-project-tools]')).toHaveCount(0);

	await page.locator('[data-project-files="notes"]').click();
	const code = page.locator('[data-project-tools="files"] [data-code]');
	await code.getByRole('button', { name: /a\.txt/ }).click();
	await expect(code.locator('[data-viewer]')).toContainText('hello from a project');
	await expect(code.locator('[data-edit]')).toHaveCount(0);
	expect(errors).toEqual([]);
});

test('on azazel serve, a project on a PC with full access opens a terminal and a file', async ({
	page
}) => {
	test.setTimeout(120_000);
	const hosted = new ServeStack().script({ lead: [{ reply: { text: 'Done.' } }] });
	try {
		await hosted.start();
		await page.setViewportSize({ width: 1440, height: 900 });
		const errors = pageErrors(page);
		await signInServe(page, hosted);
		const made = await pageApi<{ code: string }>(page, '/api/machines/code', {});
		hosted.connectPc(made.code, 'full');
		mkdirSync(hosted.pcShared, { recursive: true });
		writeFileSync(join(hosted.pcShared, 'a.txt'), 'hello from a pc' + String.fromCharCode(10));
		await expect
			.poll(
				async () => {
					const r = await page.request.get(`${hosted.url}/api/machines`);
					return JSON.stringify(await r.json());
				},
				{ timeout: 30_000 }
			)
			.toContain('"online":true');
		await page.goto(`${hosted.url}/projects`);

		await page.locator('[data-project-terminal*="testpc"]').click();
		const screen = page.locator(`[data-project-tools="terminal"] ${TERMINAL}`);
		await expect(screen.locator('.xterm-helper-textarea')).toBeAttached();
		await expect(page.locator('[data-terminal-state]')).toHaveCount(0, { timeout: 30_000 });
		await focusShell(screen);
		await page.keyboard.type('echo h$((0+1))i');
		await page.keyboard.press('Enter');
		await expect(screen.locator('.xterm-rows > div').filter({ hasText: /^h1i$/ })).toHaveCount(1);
		await page
			.locator('[data-project-tools]')
			.getByRole('button', { name: 'Close', exact: true })
			.click();

		await page.locator('[data-project-files*="testpc"]').click();
		const code = page.locator('[data-project-tools="files"] [data-code]');
		await code.getByRole('button', { name: /a\.txt/ }).click();
		await expect(code.locator('[data-viewer]')).toContainText('hello from a pc');
		expect(errors).toEqual([]);
	} finally {
		await hosted.stop();
	}
});

test('on azazel serve, a PC is connected from Settings, a session starts on it and it is revoked', async ({
	page
}) => {
	test.setTimeout(120_000);
	const hosted = new ServeStack().script({ lead: [{ reply: { text: 'Done.' } }] });
	try {
		await hosted.start();
		await page.setViewportSize({ width: 1440, height: 900 });
		const errors = pageErrors(page);
		await signInServe(page, hosted);

		const win = await openSettings(page);
		await win.getByRole('tab', { name: 'Machines', exact: true }).click();
		await expect(win.locator('[data-machines-empty]')).toBeVisible();
		await win.getByRole('button', { name: 'Connect a PC' }).click();
		const sheet = page.getByRole('dialog', { name: 'Connect a PC' });
		const command = sheet.locator('[data-connect-command]');
		await expect(command).toContainText(`azazel connect ${hosted.url} --code `);
		await expect(sheet.locator('[data-connect-state=waiting]')).toBeVisible();
		const code = /--code (\S+)/.exec((await command.textContent()) ?? '')![1];

		// A real `azazel connect` on a second home: the sheet notices it without a reload.
		hosted.connectPc(code);
		await expect(sheet.locator('[data-connect-state=online]')).toContainText('testpc', {
			timeout: 30_000
		});
		await sheet.getByRole('button', { name: 'Done' }).click();
		const row = win.locator('[data-machine]');
		await expect(row).toHaveCount(1);
		await expect(row).toContainText('testpc');
		await expect(row).toContainText('Online');
		await expect(row).toContainText('Reads and edits files');
		await expect(row.getByRole('list', { name: 'Folders testpc shares' })).toContainText('shared');
		await page.keyboard.press('Escape');
		await expect(win).toHaveCount(0);

		// New chat: Where offers the PC, and then only the folders it shares.
		await page.getByRole('button', { name: 'New chat', exact: true }).first().click();
		const chat = page.getByRole('dialog', { name: 'New chat' });
		const where = chat.getByRole('radiogroup', { name: 'Where' });
		await expect(where.getByRole('radio')).toHaveCount(2);
		await where.getByRole('radio', { name: /testpc/ }).click();
		const folders = chat.getByRole('list', { name: 'Folders' });
		await expect(folders.getByRole('listitem')).toHaveCount(1);
		await expect(folders.getByRole('button', { name: /^Open / })).toHaveCount(1);
		await folders.getByRole('button').first().click();
		await expect(chat.getByRole('textbox', { name: 'Folder on testpc' })).toHaveValue(/shared$/);
		await chat.getByRole('button', { name: 'Start', exact: true }).click();
		await page.waitForURL(/\/s\/[^/]+$/);
		await expect(page.locator('[data-session-machine]')).toHaveText(/testpc/);
		await expect(page.locator('[data-session-row] [data-row-machine]').first()).toHaveText(
			/testpc/
		);

		// On a phone the PC's name goes under the title, whole: the title gives way first.
		await page.setViewportSize({ width: 390, height: 844 });
		const pcName = page.locator('[data-session-machine] .truncate');
		await expect(pcName).toBeVisible();
		await expect
			.poll(() => pcName.evaluate((el) => el.scrollWidth - el.clientWidth))
			.toBeLessThanOrEqual(0);
		await page.setViewportSize({ width: 1440, height: 900 });

		// Revoke asks first; the list is then empty again.
		const again = await openSettings(page);
		await again.getByRole('tab', { name: 'Machines', exact: true }).click();
		await again.getByRole('button', { name: 'Revoke testpc' }).click();
		const confirm = page.getByRole('alertdialog', { name: 'Revoke testpc?' });
		await confirm.getByRole('button', { name: 'Revoke', exact: true }).click();
		await expect(again.locator('[data-machines-empty]')).toBeVisible();
		expect(errors).toEqual([]);
	} finally {
		await hosted.stop();
	}
});

/** Signs in to the page of `azazel serve` as its owner. */
async function signInServe(page: Page, hosted: { url: string; user: string; password: string }) {
	await page.goto(`${hosted.url}/login`);
	await page.getByLabel('User name').fill(hosted.user);
	await page.getByLabel('Password').fill(hosted.password);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page).not.toHaveURL(/\/login/);
}

/** A call of the page's own API, with the header every change needs. */
async function pageApi<T>(page: Page, path: string, body: unknown, method = 'POST'): Promise<T> {
	return page.evaluate(
		async ([p, b, m]) => {
			const r = await fetch(p as string, {
				method: m as string,
				headers: { 'X-Azazel': '1', 'Content-Type': 'application/json' },
				body: b === null ? undefined : JSON.stringify(b)
			});
			const text = await r.text();
			if (!r.ok) throw new Error(`${r.status} ${text}`);
			return text ? JSON.parse(text) : null;
		},
		[path, body, method] as const
	) as Promise<T>;
}

/**
 * Collects what the page throws, what it logs as an error, and every answer of the server that is a
 * fault of its own (5xx). The browser's own line for a 4xx answer is left out: the tests provoke
 * those (the trust question, a refusal while a session works) and check what the page says.
 */
function pageErrors(page: Page) {
	const errors: string[] = [];
	page.on('pageerror', (e) => errors.push(e.message));
	page.on('console', (m) => {
		if (m.type() === 'error' && !m.text().startsWith('Failed to load resource'))
			errors.push(m.text());
	});
	page.on('response', (r) => {
		if (r.status() >= 500) errors.push(`${r.status()} ${r.url()}`);
	});
	return errors;
}

test('on azazel serve, the Git panel of a folder that is not a project keeps the read-only branch box', async ({
	page,
	hosted
}) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	const errors = pageErrors(page);
	const root = join(hosted.dir, 'workspaces');
	execSync('git -c user.name=T -c user.email=t@e.invalid init -q', { cwd: root });
	writeFileSync(join(hosted.dir, 'home', 'config.toml'), '[roles]\ndefault = ["mock/lead"]\n');
	await signInServe(page, hosted);
	// The workspaces folder itself is a repository here, but no project: projects are inside it.
	const listing = await pageApi<{ folders: { path: string; kind: string }[] }>(
		page,
		'/api/folders',
		{}
	);
	const cwd = listing.folders.find((f) => f.kind === 'root')!.path;
	const { id } = await pageApi<{ id: string }>(page, '/api/sessions', { cwd, trust: true });
	await page.goto(`${hosted.url}/s/${encodeURIComponent(id)}`);
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	await expect(code.locator('[data-git-status]')).toBeVisible();
	await expect(code.locator('[data-git-controls]')).toHaveCount(0);
	await expect(code.locator('[data-git-status]')).toContainText(/main|master|no commits/);
	expect(errors).toEqual([]);
});

test('on azazel serve, the Git panel of a project makes and switches branches, pushes and opens a pull request', async ({
	page,
	hostedGitHub: hosted
}) => {
	test.setTimeout(120_000);
	await page.setViewportSize({ width: 1440, height: 900 });
	const errors = pageErrors(page);
	await signInServe(page, hosted);
	await pageApi(
		page,
		'/api/github/token',
		{ token: 'ghp_0123456789abcdefghijklmnopqrstuvwxyz' },
		'PUT'
	);
	await pageApi(page, '/api/projects/clone', { repo: 'octo/hello' });
	const dir = join(hosted.dir, 'workspaces', 'octo', 'hello');
	const bare = join(hosted.dir, 'remote.git');

	// A session in the project, from its card and through the trust question.
	await page.goto(`${hosted.url}/projects`);
	await page.locator('[data-project="octo/hello"]').click();
	await page
		.getByRole('dialog', { name: 'New chat' })
		.getByRole('button', { name: 'Start', exact: true })
		.click();
	await page
		.getByRole('alertdialog', { name: 'Trust this folder?' })
		.getByRole('button', { name: 'Trust', exact: true })
		.click();
	await page.waitForURL(/\/s\/[^/]+$/);
	await openPane(page, 'Code');
	const code = page.locator('[data-code]');
	const controls = code.locator('[data-git-controls]');
	const switcher = controls.locator('[data-branch-switcher]');
	await expect(switcher).toContainText('main');

	// New branch: made and switched to.
	await switcher.click();
	await page.getByRole('menuitem', { name: 'New branch…' }).click();
	const branchSheet = page.getByRole('dialog', { name: 'New branch' });
	await branchSheet.getByLabel('Name').fill('bad name');
	await expect(branchSheet.getByRole('alert')).toContainText('no spaces');
	await branchSheet.getByLabel('Name').fill('feature/greet');
	await branchSheet.getByRole('button', { name: 'Make branch' }).click();
	await expect(branchSheet).toHaveCount(0);
	await expect(switcher).toContainText('feature/greet');

	// Switch back and forth; a new file goes along.
	await switcher.click();
	await page.getByRole('menuitemradio', { name: 'main' }).click();
	await expect(switcher).toContainText('main');
	writeFileSync(join(dir, 'greet.txt'), 'hi\n');
	await switcher.click();
	await page.getByRole('menuitemradio', { name: 'feature/greet' }).click();
	await expect(switcher).toContainText('feature/greet');

	// Commit through the panel's own Changes view.
	await code.getByRole('button', { name: 'Stage greet.txt' }).click();
	// Write message: the small model fills the box; typed text is replaced only after asking.
	const box = code.getByRole('textbox', { name: 'Commit message' });
	await code.getByRole('button', { name: 'Write message' }).click();
	await expect(box).toHaveValue('Add greeting file\n\nSay hi from greet.txt.');
	await box.fill('my own words');
	await code.getByRole('button', { name: 'Write message' }).click();
	const replace = page.getByRole('alertdialog', { name: 'Replace your message?' });
	await replace.getByRole('button', { name: 'Keep mine' }).click();
	await expect(replace).toHaveCount(0);
	await expect(box).toHaveValue('my own words');
	await code.getByRole('button', { name: 'Write message' }).click();
	await replace.getByRole('button', { name: 'Replace', exact: true }).click();
	await expect(box).toHaveValue('Add greeting file\n\nSay hi from greet.txt.');

	await box.fill('Add a greeting');
	await code.getByRole('button', { name: /^Commit 1 file/ }).click();
	await expect(code).toContainText('Nothing has changed yet.');

	// Push asks first; Cancel sends nothing.
	await controls.getByRole('button', { name: 'Push', exact: true }).click();
	const ask = page.getByRole('alertdialog', { name: 'Push feature/greet to GitHub?' });
	await ask.getByRole('button', { name: 'Cancel' }).click();
	await expect(ask).toHaveCount(0);
	const pushed = () =>
		execSync(`git --git-dir="${bare}" log --format=%s refs/heads/feature/greet`, {
			stdio: ['ignore', 'pipe', 'ignore']
		}).toString();
	expect(() => pushed()).toThrow();
	await controls.getByRole('button', { name: 'Push', exact: true }).click();
	await ask.getByRole('button', { name: 'Push', exact: true }).click();
	await expect(page.getByText('Pushed feature/greet.')).toBeVisible({ timeout: 30_000 });
	expect(pushed()).toContain('Add a greeting');

	// Open pull request: the form, a confirmation, then the address GitHub gave.
	await controls.getByRole('button', { name: 'Open a pull request' }).click();
	const pr = page.locator('[data-pr-sheet]');
	await pr.getByLabel('Title').fill('Add a greeting');
	await pr.getByLabel('Description').fill('Says hi.');
	await pr.getByRole('button', { name: 'Review' }).click();
	await expect(pr).toContainText('everyone with access');
	await pr.getByRole('button', { name: 'Open on GitHub' }).click();
	await expect(pr.getByRole('link', { name: /pull\/9/ })).toHaveAttribute(
		'href',
		'https://github.com/tester/repo/pull/9'
	);
	expect(readFileSync(join(hosted.dir, 'bin', 'gh-data', 'pr.md'), 'utf8')).toContain(
		'Add a greeting'
	);
	await pr.getByRole('button', { name: 'Done' }).click();

	// While a session works in the project, the server refuses a pull and the panel says why. The
	// session runs in auto mode: in manual mode its waiting tool asks first, and a session that
	// waits for an answer is not working.
	const { id } = await pageApi<{ id: string }>(page, '/api/sessions', {
		cwd: dir,
		prompt: 'work',
		mode: 'auto',
		trust: true
	});
	await expect.poll(() => hosted.states().get(id), { timeout: 30_000 }).toBe('working');
	await controls.getByRole('button', { name: 'Pull', exact: true }).click();
	await expect(controls.getByRole('alert')).toContainText('a session is working in this project');
	expect(errors).toEqual([]);
});

test('a device code is shown on the Providers pane, and the pane turns signed in once it is entered', async ({
	page
}) => {
	test.setTimeout(120_000);
	const hosted = new ServeStack().script({ lead: [{ reply: { text: 'Done.' } }] });
	try {
		const github = await hosted.deviceStub();
		await hosted.start();
		await page.setViewportSize({ width: 390, height: 844 });
		await signInServe(page, hosted);
		const win = await openSettings(page);
		await win.getByRole('tab', { name: 'Providers', exact: true }).click();
		const row = win.locator('[data-provider="github-copilot"]');
		await row.getByRole('button', { name: /^Sign in to/ }).click();
		const sheet = page.locator('[data-provider-sheet]');
		await sheet.getByRole('button', { name: 'Get a link' }).click();

		const code = sheet.locator('[data-device-code]');
		await expect(code).toHaveText('WDJB-MJHT');
		await expect(sheet.locator('[data-provider-link]')).toHaveAttribute(
			'href',
			'https://github.example/login/device'
		);
		// At 390 the whole code is inside the screen, and the controls are 44px tall.
		const box = (await code.boundingBox())!;
		expect(box.x).toBeGreaterThanOrEqual(0);
		expect(box.x + box.width).toBeLessThanOrEqual(390);
		expect(await code.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
		for (const control of [
			sheet.getByRole('button', { name: 'Copy the code' }),
			sheet.locator('[data-provider-link]')
		])
			expect((await control.boundingBox())!.height).toBeGreaterThanOrEqual(44);

		github.approve();
		await expect(sheet).toBeHidden({ timeout: 30_000 });
		await expect(row).toContainText('Signed in');
	} finally {
		await hosted.stop();
	}
});
