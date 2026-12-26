// The parts of the terminal panel that are decisions, kept apart from xterm so tests can reach them.

/** What a key row button sends: Esc, Tab and the arrows. */
export const KEYS: [label: string, data: string, name: string][] = [
	['Esc', '\x1b', 'Escape'],
	['Tab', '\t', 'Tab'],
	['↑', '\x1b[A', 'Up'],
	['↓', '\x1b[B', 'Down'],
	['←', '\x1b[D', 'Left'],
	['→', '\x1b[C', 'Right']
];

/** With Ctrl armed, one letter becomes its control character; anything else passes unchanged. */
export function applyCtrl(armed: boolean, data: string): { data: string; armed: boolean } {
	if (!armed || data.length !== 1) return { data, armed };
	const c = data.toUpperCase().charCodeAt(0);
	return { data: c >= 64 && c <= 95 ? String.fromCharCode(c - 64) : data, armed: false };
}

/**
 * Whether xterm wrote `data` itself to answer a program (what it is, where the cursor is, a mode, a
 * colour, a setting, the focus), as opposed to a key or a paste. Shift+F3 and the like look the same
 * as a cursor position and count as one.
 */
export function isAnswer(data: string): boolean {
	// eslint-disable-next-line no-control-regex
	return /^\x1b(\[[?>]?[\d;]*(c|n|R|\$y)|\[[IO]|\[\d+(;\d+)*t|\][\d;]+;rgb:|P)/.test(data);
}

/**
 * What the panel does when the socket closes: show the end, show why it failed, send the user to
 * sign in again (4401), say a limit is reached (4409 connections, 4429 with "shells"), or try again.
 */
export function onClose(
	code: number,
	ended: boolean,
	reason = ''
): 'ended' | 'failed' | 'signin' | 'full' | 'retry' {
	if (ended || code === 1000) return 'ended';
	if (code === 4401) return 'signin';
	if (code === 4409 || (code === 4429 && reason.includes('shells'))) return 'full';
	if ([4403, 4404, 4429, 4500].includes(code)) return 'failed';
	return 'retry';
}
