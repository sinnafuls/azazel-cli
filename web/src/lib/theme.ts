// "Match terminal": the terminal's theme roles mapped onto the page's CSS variables.
//
// Pure: colours in, a table of CSS variables out. A terminal theme is somebody else's palette, so
// every pair the page relies on is measured (WCAG 2 contrast) and whatever falls under its floor
// goes back to the built-in token; a theme can restyle the page but never make it unreadable.

export interface ThemeInput {
	name: string;
	light: boolean;
	roles: Record<string, string>;
}

export type Rgb = [number, number, number];

// --- colour maths ----------------------------------------------------------------------------

export function parseHex(hex: string | undefined | null): Rgb | null {
	const m = /^#?([0-9a-f]{6})$/i.exec((hex ?? '').trim());
	if (!m) return null;
	const n = parseInt(m[1], 16);
	return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

export function toHex([r, g, b]: Rgb): string {
	const h = (v: number) =>
		Math.max(0, Math.min(255, Math.round(v)))
			.toString(16)
			.padStart(2, '0');
	return `#${h(r)}${h(g)}${h(b)}`;
}

const toLinear = (v: number) => {
	const c = v / 255;
	return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};
const fromLinear = (c: number) =>
	255 * (c <= 0.0031308 ? 12.92 * c : 1.055 * Math.max(c, 0) ** (1 / 2.4) - 0.055);

/** Relative luminance, WCAG 2. */
export function luminance(rgb: Rgb): number {
	const [r, g, b] = rgb.map(toLinear);
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Contrast ratio of two opaque colours, 1 to 21. */
export function contrast(a: Rgb, b: Rgb): number {
	const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
	return (hi + 0.05) / (lo + 0.05);
}

/** `over` at `alpha` painted on `under`. */
export function composite(over: Rgb, alpha: number, under: Rgb): Rgb {
	return [0, 1, 2].map((i) => over[i] * alpha + under[i] * (1 - alpha)) as Rgb;
}

function oklab(L: number, a: number, b: number): Rgb {
	const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
	const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
	const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
	return [
		fromLinear(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
		fromLinear(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
		fromLinear(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s)
	].map((v) => Math.max(0, Math.min(255, v))) as Rgb;
}
/** OKLab lightness, 0 to 1. */
export function lightness(rgb: Rgb): number {
	return toOklab(rgb)[0];
}
function toOklab(rgb: Rgb): [number, number, number] {
	const [r, g, b] = rgb.map(toLinear);
	const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
	const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
	const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
	return [
		0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
		1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
		0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s
	];
}
/** The colour with its lightness moved by `delta` (OKLab), keeping its hue. */
export function shift(rgb: Rgb, delta: number): Rgb {
	const [L, a, b] = toOklab(rgb);
	return oklab(Math.max(0, Math.min(1, L + delta)), a, b);
}

// --- the built-in tokens -----------------------------------------------------------------------

/**
 * Every colour of `src/app.css` that is a plain hex value, as [light (`:root`), dark (`.dark`)]:
 * the tokens of the design handover. tests/unit/theme.test.ts reads app.css and fails when the two
 * differ, in either direction.
 */
export const TOKENS: Record<string, [string, string]> = {
	background: ['#fafafa', '#0a0a0a'],
	foreground: ['#171717', '#f2f2f2'],
	card: ['#ffffff', '#111111'],
	'card-foreground': ['#171717', '#f2f2f2'],
	popover: ['#ffffff', '#141414'],
	'popover-foreground': ['#171717', '#f2f2f2'],
	primary: ['#007f51', '#15ba81'],
	'primary-foreground': ['#ffffff', '#04130d'],
	secondary: ['#ebebeb', '#1b1b1b'],
	'secondary-foreground': ['#171717', '#f2f2f2'],
	muted: ['#f0f0f0', '#161616'],
	'muted-foreground': ['#525252', '#a1a1a1'],
	accent: ['#e8e8e8', '#222222'],
	'accent-foreground': ['#171717', '#f2f2f2'],
	destructive: ['#b4252e', '#fb7f81'],
	border: ['#e2e2e2', '#1f1f1f'],
	input: ['#d0d0d0', '#2a2a2a'],
	ring: ['#007f51', '#15ba81'],
	sidebar: ['#f4f4f4', '#0d0d0d'],
	'sidebar-foreground': ['#171717', '#f2f2f2'],
	'sidebar-primary': ['#007f51', '#15ba81'],
	'sidebar-primary-foreground': ['#ffffff', '#04130d'],
	'sidebar-accent': ['#ebebeb', '#1b1b1b'],
	'sidebar-accent-foreground': ['#171717', '#f2f2f2'],
	'sidebar-border': ['#e2e2e2', '#1f1f1f'],
	'sidebar-ring': ['#007f51', '#15ba81'],
	'chart-1': ['#858585', '#6c6c6c'],
	'chart-2': ['#5e5e5e', '#8f8f8f'],
	'chart-3': ['#2e2e2e', '#d6d6d6'],
	'chart-4': ['#009862', '#15ba81'],
	'chart-5': ['#e2e2e2', '#1f1f1f'],
	selected: ['#ebebeb', '#1b1b1b'],
	sunken: ['#efefef', '#050505'],
	label: ['#5e5e5e', '#949494'],
	'primary-text': ['#00784b', '#15ba81'],
	success: ['#12774d', '#4cc38a'],
	warning: ['#8a6100', '#e5b454'],
	selection: ['#cbf1df', '#073425'],
	'diff-added': ['#e3f3ea', '#0f1f18'],
	'diff-added-foreground': ['#0f5c3a', '#8fddb8'],
	'diff-removed': ['#fbe6e6', '#221313'],
	'diff-removed-foreground': ['#9f2a2e', '#f2a0a2'],
	'diff-changed': ['#fbf1d9', '#211d12'],
	'syntax-keyword': ['#6b3fbf', '#c4a7f5'],
	'syntax-string': ['#17694a', '#8fddb8'],
	'syntax-number': ['#9a4a00', '#f0a868'],
	'syntax-comment': ['#666666', '#8f8f8f'],
	'syntax-function': ['#1f5fbf', '#8fb4f5'],
	'syntax-type': ['#0f6b78', '#5cc8d6'],
	'syntax-variable': ['#262626', '#d6d6d6'],
	'syntax-punctuation': ['#5c5c5c', '#a8a8a8'],
	'terminal-background': ['#efefef', '#050505'],
	'terminal-foreground': ['#262626', '#d6d6d6'],
	'terminal-cursor': ['#171717', '#ededed'],
	'terminal-selection': ['#d0d0d0', '#2a2a2a'],
	'ansi-black': ['#171717', '#0a0a0a'],
	'ansi-red': ['#c6383d', '#f2777a'],
	'ansi-green': ['#177a4f', '#4cc38a'],
	'ansi-yellow': ['#8a6100', '#e5b454'],
	'ansi-blue': ['#1f5fbf', '#6ca8ff'],
	'ansi-magenta': ['#7a4fc4', '#c4a7f5'],
	'ansi-cyan': ['#0f7482', '#5cc8d6'],
	'ansi-white': ['#5c5c5c', '#c9c9c9'],
	'ansi-bright-black': ['#6c6c6c', '#777777'],
	'ansi-bright-red': ['#a82c30', '#f7a1a3'],
	'ansi-bright-green': ['#0f5c3a', '#7fddb0'],
	'ansi-bright-yellow': ['#6b4b00', '#f0cb82'],
	'ansi-bright-blue': ['#174a99', '#9cc4ff'],
	'ansi-bright-magenta': ['#5f3aa3', '#d9c4fa'],
	'ansi-bright-cyan': ['#0b5a66', '#8adde7'],
	'ansi-bright-white': ['#171717', '#ededed']
};

export type Palette = Record<string, Rgb>;

/** The built-in theme, light or dark. */
export function builtin(light: boolean): Palette {
	const out: Palette = {};
	for (const [name, pair] of Object.entries(TOKENS))
		out[name] = parseHex(pair[light ? 0 : 1]) as Rgb;
	return out;
}

// --- what has to be readable -------------------------------------------------------------------

export const TEXT_FLOOR = 4.5;
export const CONTROL_FLOOR = 3;

/** The surfaces a row of text may sit on at rest. */
export const PLAIN = ['background', 'card', 'popover', 'sidebar'];
/** A hovered row (`accent`), a chosen one (`selected`, `sidebar-accent`, `secondary`), a quiet or sunken box. */
export const WASHES = ['muted', 'secondary', 'accent', 'sidebar-accent', 'selected', 'sunken'];
/** Everything running text and glyphs are drawn on. */
export const SURFACES = [...PLAIN, ...WASHES];
/** The colours of code: highlight.js, the editor and the diff. */
export const SYNTAX = Object.keys(TOKENS).filter((t) => t.startsWith('syntax-'));
/** Every colour words are written in. */
export const TEXT = [
	'foreground',
	'muted-foreground',
	'label',
	'primary-text',
	'success',
	'warning',
	'destructive'
];
/** The segments of the context bar and the lanes of the commit graph; `chart-5` is the empty track. */
export const CHARTS = ['chart-1', 'chart-2', 'chart-3', 'chart-4'];
/**
 * The colours of the terminal panel, as text on its background. `ansi-black` is left out: in the
 * dark theme it is the terminal's own black, as in every terminal.
 */
export const ANSI = Object.keys(TOKENS).filter((t) => t.startsWith('ansi-') && t !== 'ansi-black');

const on = (fgs: string[], bgs: string[], floor: number) =>
	fgs.flatMap((t) => bgs.map((s): [string, string, number] => [t, s, floor]));

type Pair = [string, string, number];

/** Every pair the page relies on: `[what is drawn, what it is drawn on, the floor]`. */
export const PAIRS: Pair[] = [
	...on(TEXT, SURFACES, TEXT_FLOOR),
	['secondary-foreground', 'secondary', TEXT_FLOOR],
	['accent-foreground', 'accent', TEXT_FLOOR],
	['primary-foreground', 'primary', TEXT_FLOOR],
	// code: in a block and a field, on a card, on the page, and on an added or a removed line
	...on(SYNTAX, ['sunken', 'card', 'background', 'diff-added', 'diff-removed'], TEXT_FLOOR),
	['diff-added-foreground', 'diff-added', TEXT_FLOOR],
	['diff-removed-foreground', 'diff-removed', TEXT_FLOOR],
	['foreground', 'diff-changed', TEXT_FLOOR],
	['foreground', 'selection', TEXT_FLOOR],
	...on(['terminal-foreground', ...ANSI], ['terminal-background'], TEXT_FLOOR),
	// what is not words: the focus ring and the accent as a fill or a mark, wherever a row may sit
	...on(['ring', 'primary'], SURFACES, CONTROL_FLOOR)
];

/**
 * Pairs with a side no terminal theme sets (the selection, the charts). The built-in themes are
 * held to them; a matched theme is not, or it would give up a colour of its own for one of ours.
 */
export const BUILTIN_PAIRS: Pair[] = [
	// every colour of words while it is selected
	...on(TEXT, ['selection'], TEXT_FLOOR),
	// a segment of the context bar, a lane of the commit graph across a hovered row
	...on(CHARTS, SURFACES, CONTROL_FLOOR)
];

/** The pairs of `p` under their floor. */
export function failures(
	p: Palette,
	pairs: Pair[] = PAIRS
): { fg: string; bg: string; ratio: number; floor: number }[] {
	const out = [];
	for (const [fg, bg, floor] of pairs) {
		const ratio = contrast(p[fg], p[bg]);
		if (ratio < floor) out.push({ fg, bg, ratio, floor });
	}
	return out;
}

// --- the mapping ------------------------------------------------------------------------------

/** The surfaces that keep their distance from the page when a terminal theme moves the page. */
const LADDER = [
	'card',
	'popover',
	'sidebar',
	'muted',
	'secondary',
	'accent',
	'sidebar-accent',
	'selected',
	'sunken'
];

/**
 * Terminal role -> the variables it sets. What the terminal has no role for keeps the built-in
 * value of the dark or the light theme: the colours of code (`syntax-*`), the terminal panel
 * (`terminal-*`, `ansi-*`), the charts, the text selection and the scrim.
 */
const ROLE_VARS: Record<string, string[]> = {
	text: ['foreground', 'secondary-foreground', 'accent-foreground'],
	muted: ['muted-foreground', 'label'],
	accent: ['primary', 'primary-text', 'ring'],
	success: ['success'],
	warning: ['warning'],
	error: ['destructive'],
	// the person's own message, and the chosen row
	user_bg: ['secondary', 'selected'],
	user_text: ['secondary-foreground'],
	// a hovered row
	selected_bg: ['accent', 'sidebar-accent'],
	code_bg: ['sunken'],
	diff_add: ['diff-added-foreground'],
	diff_del: ['diff-removed-foreground'],
	diff_add_bg: ['diff-added'],
	diff_del_bg: ['diff-removed']
};

/** Variables that hold the same colour as another: the stylesheet writes each out, so each is set. */
const FOLLOWERS: Record<string, string[]> = {
	foreground: [
		'card-foreground',
		'popover-foreground',
		'sidebar-foreground',
		'sidebar-accent-foreground'
	],
	primary: ['sidebar-primary'],
	'primary-foreground': ['sidebar-primary-foreground'],
	ring: ['sidebar-ring']
};

export interface Mapped {
	/** CSS custom properties to set on the root, `--name: value`. */
	vars: Record<string, string>;
	/** The variables that kept the built-in value because the terminal's colour was under a floor. */
	fellBack: string[];
	/** Whether the built-in light or dark theme is the base. */
	light: boolean;
	/** The palette the page ends up with, for checking and for tests. */
	palette: Palette;
}

/**
 * Maps a terminal theme onto the page. Every variable the terminal sets is kept only when all the
 * pairs it takes part in still reach their floor; otherwise it goes back to the built-in token.
 * The result never has a pair of `PAIRS` under its floor: when nothing else works, the theme is
 * not applied at all.
 */
export function mapTheme(theme: ThemeInput | null | undefined): Mapped {
	const light = !!theme?.light;
	const base = builtin(light);
	if (!theme) return { vars: {}, fellBack: [], light, palette: base };

	// What the terminal asks for.
	const wanted: Palette = {};
	const surface = parseHex(theme.roles.surface);
	if (surface) {
		wanted.background = surface;
		// Each surface as far from the terminal's page as the built-in one is from the built-in page.
		const page = lightness(base.background);
		for (const name of LADDER) wanted[name] = shift(surface, lightness(base[name]) - page);
	}
	for (const [role, vars] of Object.entries(ROLE_VARS)) {
		const c = parseHex(theme.roles[role]);
		if (c) for (const v of vars) wanted[v] = c;
	}
	// What is written on the accent fill: the terminal's page or its text, whichever reads better.
	if (wanted.primary) {
		const fill = wanted.primary;
		const [a, b] = [wanted.background ?? base.background, wanted.foreground ?? base.foreground];
		wanted['primary-foreground'] = contrast(a, fill) >= contrast(b, fill) ? a : b;
	}

	// Start from everything asked for, then give up one variable at a time until every pair holds:
	// of a failing pair, the side drawn (the text, the edge) goes first, its surface second.
	const p: Palette = { ...base, ...wanted };
	const fellBack = new Set<string>();
	const revert = (name: string) => {
		if (!(name in wanted) || fellBack.has(name)) return false;
		p[name] = base[name];
		fellBack.add(name);
		return true;
	};
	for (let guard = 0; guard < 200; guard++) {
		const bad = failures(p);
		if (!bad.length) break;
		// The first pair that still has a side to give up; a pair with none left ends the search.
		if (!bad.some((f) => revert(f.fg) || revert(f.bg))) break;
	}
	if (failures(p).length) return { vars: {}, fellBack: Object.keys(wanted), light, palette: base };

	const vars: Record<string, string> = {};
	for (const name of Object.keys(wanted)) {
		if (fellBack.has(name)) continue;
		for (const v of [name, ...(FOLLOWERS[name] ?? [])]) vars[`--${v}`] = toHex(p[name]);
	}

	// Hairlines have no floor of their own: they follow the terminal when it names them.
	const hairline = parseHex(theme.roles.border_muted);
	if (hairline) {
		vars['--border'] = `${toHex(hairline)}73`;
		vars['--sidebar-border'] = `${toHex(hairline)}73`;
		vars['--input'] = `${toHex(hairline)}99`;
	}

	return { vars, fellBack: [...fellBack].sort(), light, palette: p };
}

/** Every variable `mapTheme` may set, so that leaving "Match terminal" can clear them. */
export const MAPPED_VARS: string[] = [
	...new Set([
		'background',
		'primary-foreground',
		...LADDER,
		...Object.values(ROLE_VARS).flat(),
		...Object.values(FOLLOWERS).flat(),
		'border',
		'sidebar-border',
		'input'
	])
].map((n) => `--${n}`);

// --- a small picture of a theme ------------------------------------------------------------------

/** The colours the theme cards of Settings > General draw their miniature page with. */
export const PREVIEW_TOKENS = [
	'background',
	'sidebar',
	'sidebar-accent',
	'card',
	'foreground',
	'muted-foreground',
	'border',
	'primary'
] as const;
export type Preview = Record<(typeof PREVIEW_TOKENS)[number], string>;

/**
 * A theme as CSS colours: the built-in light or dark one, or what "Match terminal" made of the
 * terminal's theme.
 */
export function preview(light: boolean, mapped?: Mapped | null): Preview {
	const out = {} as Preview;
	const side = mapped ? mapped.light : light;
	for (const name of PREVIEW_TOKENS)
		out[name] = mapped?.vars[`--${name}`] ?? TOKENS[name][side ? 0 : 1];
	return out;
}
