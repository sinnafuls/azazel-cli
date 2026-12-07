import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
	ANSI,
	builtin,
	BUILTIN_PAIRS,
	CHARTS,
	composite,
	contrast,
	CONTROL_FLOOR,
	failures,
	lightness,
	luminance,
	mapTheme,
	MAPPED_VARS,
	PAIRS,
	parseHex,
	PLAIN,
	preview,
	PREVIEW_TOKENS,
	shift,
	SURFACES,
	SYNTAX,
	TEXT,
	TEXT_FLOOR,
	toHex,
	TOKENS,
	WASHES,
	type Rgb,
	type ThemeInput
} from '$lib/theme';

const hex = (h: string) => parseHex(h) as Rgb;

const TOKYO: ThemeInput = {
	name: 'tokyo-night',
	light: false,
	roles: {
		text: '#c0caf5',
		muted: '#9aa5ce',
		accent: '#7aa2f7',
		success: '#9ece6a',
		warning: '#e0af68',
		error: '#f7768e',
		border: '#7a84b0',
		code_bg: '#16161e',
		diff_add: '#9ece6a',
		diff_del: '#f7768e',
		user_bg: '#292e42',
		user_text: '#c0caf5',
		selected_bg: '#283457',
		border_muted: '#3b4261',
		diff_add_bg: '#20303b',
		diff_del_bg: '#37222c',
		thinking: '#9aa5ce',
		bash: '#bb9af7',
		mode_plan: '#7dcfff',
		mode_edits: '#9ece6a',
		mode_auto: '#e0af68',
		surface: '#1a1b26',
		backdrop: '#16161e'
	}
};
// A light theme whose warning and error are too pale to read on its paper.
const PAPER: ThemeInput = {
	name: 'paper',
	light: true,
	roles: {
		text: '#2e3440',
		muted: '#5c6370',
		accent: '#2f5fb3',
		success: '#2f7d32',
		warning: '#e8c06a',
		error: '#ff9aa2',
		border: '#8a8f98',
		code_bg: '#f2efe8',
		user_bg: '#ece8df',
		user_text: '#2e3440',
		surface: '#faf8f3'
	}
};

describe('colour maths', () => {
	it('reads and writes #rrggbb and refuses anything else', () => {
		expect(parseHex('#1a1b26')).toEqual([26, 27, 38]);
		expect(toHex([26, 27, 38])).toBe('#1a1b26');
		expect(parseHex('red')).toBeNull();
		expect(parseHex('#fff')).toBeNull();
		expect(parseHex(undefined)).toBeNull();
	});
	it('measures contrast as WCAG does', () => {
		expect(contrast(hex('#000000'), hex('#ffffff'))).toBeCloseTo(21, 5);
		expect(contrast(hex('#777777'), hex('#777777'))).toBeCloseTo(1, 5);
		expect(contrast(hex('#ffffff'), hex('#000000'))).toBeCloseTo(21, 5);
	});
});

describe('the built-in themes', () => {
	const css = readFileSync(resolve(process.cwd(), 'src', 'app.css'), 'utf8').replace(/\r/g, '');
	const block = (re: RegExp) => (re.exec(css) as RegExpExecArray)[1];
	const SIDES = [block(/^:root \{([\s\S]*?)^\}/m), block(/^\.dark \{([\s\S]*?)^\}/m)];
	/** Every `--name: #rrggbb;` of a block. */
	const hexes = (text: string) =>
		Object.fromEntries(
			[...text.matchAll(/(?<![\w-])--([\w-]+):\s*(#[0-9a-fA-F]{6});/g)].map((m) => [
				m[1],
				m[2].toLowerCase()
			])
		);

	it('mirror the tokens of app.css, both ways', () => {
		const [light, dark] = SIDES.map(hexes);
		// The dark theme writes every colour out: none is inherited from the light one.
		expect(Object.keys(dark).sort()).toEqual(Object.keys(light).sort());
		expect(Object.keys(TOKENS).sort()).toEqual(Object.keys(light).sort());
		for (const [name, pair] of Object.entries(TOKENS))
			expect([light[name], dark[name]], `--${name}`).toEqual(pair);
	});
	it('are literal colours: no grey is derived from another', () => {
		for (const side of SIDES) expect(side).not.toMatch(/color-mix|oklch|--canvas|--ink/);
		// hairlines too: a border is a colour of its own, not the text at a low alpha
		for (const name of ['border', 'input', 'sidebar-border'])
			for (const v of TOKENS[name]) expect(v, name).toMatch(/^#[0-9a-f]{6}$/);
	});
	it('are emerald on neutral greys, with a hover, a chosen and a sunken surface', () => {
		expect(TOKENS.primary).toEqual(['#007f51', '#15ba81']);
		for (const light of [false, true]) {
			const p = builtin(light);
			const page = lightness(p.background);
			// a hovered and a chosen row lean the same way from the page; a sunken box is darker
			// than the page in both themes
			const sign = Math.sign(lightness(p.accent) - page);
			expect(Math.sign(lightness(p.selected) - page)).toBe(sign);
			expect(lightness(p.sunken)).toBeLessThan(page);
			// a hovered row is a step further from the page than a chosen one, so hovering the
			// chosen row still shows
			expect(Math.abs(lightness(p.accent) - page)).toBeGreaterThan(
				Math.abs(lightness(p.selected) - page)
			);
			expect(toHex(p['sidebar-accent'])).toBe(toHex(p.selected));
			// the focus ring is the accent, at 3:1 on the page
			expect(contrast(p.ring, p.background)).toBeGreaterThanOrEqual(CONTROL_FLOOR);
			expect(toHex(p['sidebar-ring'])).toBe(toHex(p.ring));
		}
	});
	it('have three tiers of text, the label the quietest', () => {
		for (const light of [false, true]) {
			const p = builtin(light);
			const bg = luminance(p.background);
			const far = (name: string) => Math.abs(luminance(p[name]) - bg);
			expect(far('foreground')).toBeGreaterThan(far('muted-foreground'));
			expect(far('muted-foreground')).toBeGreaterThan(far('label'));
			expect(far('label')).toBeGreaterThan(0);
		}
	});
	it('keep every pair at its floor, dark and light', () => {
		expect(TEXT_FLOOR).toBe(4.5);
		expect(CONTROL_FLOOR).toBe(3);
		expect(PAIRS.length).toBeGreaterThan(150);
		expect(BUILTIN_PAIRS.length).toBe(47);
		const all = [...PAIRS, ...BUILTIN_PAIRS];
		// no pair is held under the two floors any more
		for (const [fg, bg, floor] of all)
			expect([TEXT_FLOOR, CONTROL_FLOOR], `${fg} on ${bg}`).toContain(floor);
		expect(failures(builtin(false), all)).toEqual([]);
		expect(failures(builtin(true), all)).toEqual([]);
	});
	it('hold body text and code to 4.5:1 on every surface they are drawn on', () => {
		const has = (fg: string, bg: string) =>
			[...PAIRS, ...BUILTIN_PAIRS].some(
				([f, b, floor]) => f === fg && b === bg && floor === TEXT_FLOOR
			);
		expect(TEXT).toEqual([
			'foreground',
			'muted-foreground',
			'label',
			'primary-text',
			'success',
			'warning',
			'destructive'
		]);
		expect(SURFACES).toEqual([...PLAIN, ...WASHES]);
		for (const w of ['muted', 'secondary', 'accent', 'sidebar-accent', 'selected', 'sunken'])
			expect(WASHES).toContain(w);
		for (const s of [...SURFACES, 'selection'])
			for (const t of TEXT) expect(has(t, s), `${t} on ${s}`).toBe(true);
		expect(SYNTAX.length).toBe(8);
		for (const t of SYNTAX)
			for (const s of ['sunken', 'card', 'background', 'diff-added', 'diff-removed'])
				expect(has(t, s), `${t} on ${s}`).toBe(true);
	});
	it('hold the accent, the focus ring and the charts to 3:1 on every surface', () => {
		const has = (fg: string, bg: string) =>
			[...PAIRS, ...BUILTIN_PAIRS].some(
				([f, b, floor]) => f === fg && b === bg && floor >= CONTROL_FLOOR
			);
		expect(CHARTS).toEqual(['chart-1', 'chart-2', 'chart-3', 'chart-4']);
		for (const s of SURFACES)
			for (const t of ['primary', 'ring', ...CHARTS]) expect(has(t, s), `${t} on ${s}`).toBe(true);
		for (const light of [false, true]) {
			const p = builtin(light);
			// what is written on the accent fill reads as text
			expect(contrast(p['primary-foreground'], p.primary)).toBeGreaterThanOrEqual(TEXT_FLOOR);
		}
	});
	it('hold every colour of the terminal panel to 4.5:1 on its background', () => {
		expect(ANSI.length).toBe(15);
		expect(ANSI).toContain('ansi-bright-black');
		for (const light of [false, true]) {
			const p = builtin(light);
			for (const t of ['terminal-foreground', ...ANSI])
				expect(
					contrast(p[t], p['terminal-background']),
					`${t} ${light ? 'light' : 'dark'}`
				).toBeGreaterThanOrEqual(TEXT_FLOOR);
		}
	});
	it('keep the danger colour readable on its own tint, on every surface', () => {
		// A failed badge and the destructive button: `bg-destructive/10 dark:bg-destructive/20`
		// under `text-destructive`, on a row that may be hovered or chosen.
		for (const [light, alpha] of [
			[true, 0.1],
			[false, 0.2]
		] as [boolean, number][]) {
			const p = builtin(light);
			for (const s of SURFACES)
				expect(
					contrast(p.destructive, composite(p.destructive, alpha, p[s])),
					`${light ? 'light' : 'dark'} on ${s}`
				).toBeGreaterThanOrEqual(TEXT_FLOOR);
		}
	});
	it('keep the emerald accent and the near-black page', () => {
		expect(TOKENS.primary).toEqual(['#007f51', '#15ba81']);
		expect(TOKENS.background[1]).toBe('#0a0a0a');
		// the emerald family: green leads, then blue, then red
		for (const name of ['primary', 'primary-text', 'ring', 'success', 'chart-4'])
			for (const v of TOKENS[name]) {
				const [r, g, b] = hex(v);
				expect(g, `${name} ${v}`).toBeGreaterThan(b);
				expect(b, `${name} ${v}`).toBeGreaterThan(r);
			}
	});
	it('notice a pair that is too faint', () => {
		const bad = failures({ ...builtin(false), foreground: hex('#333333') });
		expect(bad.some((f) => f.fg === 'foreground' && f.floor === 4.5)).toBe(true);
	});
});

describe('mapping a terminal theme', () => {
	it('sets nothing without a theme', () => {
		expect(mapTheme(null).vars).toEqual({});
		expect(mapTheme(undefined).fellBack).toEqual([]);
	});
	it('takes the page, the text and the accent of a readable theme', () => {
		const m = mapTheme(TOKYO);
		expect(m.light).toBe(false);
		expect(m.vars['--background']).toBe('#1a1b26');
		expect(m.vars['--foreground']).toBe('#c0caf5');
		expect(m.vars['--sidebar-foreground']).toBe('#c0caf5');
		expect(m.vars['--muted-foreground']).toBe('#9aa5ce');
		expect(m.vars['--primary']).toBe('#7aa2f7');
		expect(m.vars['--sidebar-primary']).toBe('#7aa2f7');
		expect(m.vars['--ring']).toBe('#7aa2f7');
		expect(m.vars['--destructive']).toBe('#f7768e');
		expect(failures(m.palette)).toEqual([]);
	});
	it("maps the terminal's own rows: the message, a hovered row, code and the diff", () => {
		const m = mapTheme(TOKYO);
		expect(m.vars['--selected']).toBe('#292e42');
		expect(m.vars['--secondary']).toBe('#292e42');
		expect(m.vars['--accent']).toBe('#283457');
		expect(m.vars['--sunken']).toBe('#16161e');
		expect(m.vars['--diff-removed']).toBe('#37222c');
		// Its added-line fill is too bright for a comment in the page's code colours (4.2:1), so
		// that one stays the built-in.
		expect(m.fellBack).toEqual(['diff-added']);
		expect(m.vars['--diff-added']).toBeUndefined();
	});
	it('writes on the accent in whichever of the page and the text reads better', () => {
		const m = mapTheme(TOKYO);
		expect(m.vars['--primary-foreground']).toBe('#1a1b26');
		expect(contrast(m.palette['primary-foreground'], m.palette.primary)).toBeGreaterThanOrEqual(
			TEXT_FLOOR
		);
	});
	it('keeps each surface as far from the terminal page as the built-in one is from its own', () => {
		const m = mapTheme({ name: 'page only', light: false, roles: { surface: '#1a1b26' } });
		const base = builtin(false);
		expect(m.vars['--background']).toBe('#1a1b26');
		for (const name of ['card', 'sidebar', 'muted', 'accent', 'selected', 'sunken']) {
			if (m.fellBack.includes(name)) continue;
			const want = lightness(base[name]) - lightness(base.background);
			const got = lightness(m.palette[name]) - lightness(m.palette.background);
			expect(got, name).toBeCloseTo(want, 2);
		}
		expect(m.vars['--card']).toBeDefined();
		expect(toHex(shift(hex('#1a1b26'), 0))).toBe('#1a1b26');
		expect(failures(m.palette)).toEqual([]);
	});
	it('leaves the colours of code, the terminal panel and the charts as the theme has them', () => {
		const m = mapTheme(TOKYO);
		for (const v of Object.keys(m.vars))
			expect(v, v).not.toMatch(/^--(syntax|terminal|ansi|chart|selection|scrim)/);
	});
	it('only sets variables that leaving the theme clears again', () => {
		for (const t of [TOKYO, PAPER]) {
			const m = mapTheme(t);
			expect(Object.keys(m.vars).filter((k) => !MAPPED_VARS.includes(k))).toEqual([]);
		}
	});
	it('falls back to the built-in token for colours too pale to read', () => {
		const m = mapTheme(PAPER);
		expect(m.light).toBe(true);
		expect(m.fellBack).toContain('warning');
		expect(m.fellBack).toContain('destructive');
		expect(m.vars['--warning']).toBeUndefined();
		expect(m.vars['--destructive']).toBeUndefined();
		expect(toHex(m.palette.destructive)).toBe(TOKENS.destructive[0]);
		expect(failures(m.palette)).toEqual([]);
	});
	it('gives up a message fill as bright as the text on it', () => {
		const m = mapTheme({
			name: 'glare',
			light: false,
			roles: { ...TOKYO.roles, user_bg: '#c0caf5', user_text: '#c0caf5' }
		});
		expect(m.vars['--selected']).toBeUndefined();
		expect(m.vars['--secondary']).toBeUndefined();
		expect(failures(m.palette)).toEqual([]);
	});
	it('keeps the ring at 3:1 when a terminal theme is matched', () => {
		for (const t of [TOKYO, PAPER]) {
			const { palette } = mapTheme(t);
			for (const bg of PLAIN)
				expect(contrast(palette.ring, palette[bg]), `${t.name} ${bg}`).toBeGreaterThanOrEqual(
					CONTROL_FLOOR
				);
		}
	});
	it('never leaves text unreadable, whatever the terminal sends', () => {
		const m = mapTheme({
			name: 'broken',
			light: false,
			roles: { ...TOKYO.roles, text: '#2a2b36', muted: '#20212c' }
		});
		expect(m.fellBack).toContain('foreground');
		expect(m.vars['--foreground']).toBeUndefined();
		expect(failures(m.palette)).toEqual([]);
	});
	it('ignores values that are not colours', () => {
		const m = mapTheme({ name: 'odd', light: false, roles: { text: 'red', surface: 'nope' } });
		expect(m.vars).toEqual({});
		expect(m.fellBack).toEqual([]);
	});
});

describe('the theme cards of the settings', () => {
	it("draw a theme in that theme's colours, the accent among them", () => {
		const dark = preview(false);
		const light = preview(true);
		for (const t of PREVIEW_TOKENS) expect(dark[t], t).toMatch(/^(#[0-9a-f]{6}|rgba\()/);
		expect(dark.background).toBe(TOKENS.background[1]);
		expect(light.background).toBe(TOKENS.background[0]);
		expect(dark.primary).toBe('#15ba81');
		// A matched terminal theme is drawn in its own colours, its accent among them.
		const mapped = mapTheme(TOKYO);
		const term = preview(false, mapped);
		expect(term.background).toBe(mapped.vars['--background']);
		expect(term.primary).toBe('#7aa2f7');
	});
});
