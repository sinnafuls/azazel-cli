import { describe, expect, it } from 'vitest';
import { KEYS, applyCtrl, isAnswer, onClose } from '$lib/terminal';

describe('the terminal key row', () => {
	it('sends the escape sequences a phone keyboard lacks', () => {
		const sent = Object.fromEntries(KEYS.map(([, data, name]) => [name, data]));
		expect(sent.Escape).toBe('\x1b');
		expect(sent.Up).toBe('\x1b[A');
		expect(sent.Tab).toBe('\t');
	});

	it('turns one letter into a control character and then disarms', () => {
		expect(applyCtrl(true, 'c')).toEqual({ data: '\x03', armed: false });
		expect(applyCtrl(false, 'c')).toEqual({ data: 'c', armed: false });
		expect(applyCtrl(true, '1')).toEqual({ data: '1', armed: false });
		expect(applyCtrl(true, '\x1b[A')).toEqual({ data: '\x1b[A', armed: true });
	});
});

describe('what is typed while the screen is drawn again', () => {
	it('is told from what xterm answers a program by itself', () => {
		for (const answer of [
			'\x1b[?1;2c',
			'\x1b[>0;276;0c',
			'\x1b[0n',
			'\x1b[12;40R',
			'\x1b[?2004;1$y',
			'\x1b]11;rgb:0000/0000/0000\x1b\\',
			'\x1bP1$r0m\x1b\\',
			'\x1b[I'
		])
			expect(isAnswer(answer), JSON.stringify(answer)).toBe(true);
		for (const typed of [
			'l',
			'echo hi\r',
			'\x1b',
			'\x1bb',
			'\x1b[A',
			'\x1b[1;5C',
			'\x1b[3~',
			'\x1bOP',
			'\x1b[200~cd /tmp\x1b[201~'
		])
			expect(isAnswer(typed), JSON.stringify(typed)).toBe(false);
	});
});

describe('the terminal reconnect rule', () => {
	it('retries a dropped socket but not an ended shell, an expired sign-in, the shell cap or a refusal', () => {
		expect(onClose(1006, false)).toBe('retry');
		expect(onClose(4401, false)).toBe('signin');
		expect(onClose(4409, false)).toBe('full');
		expect(onClose(4429, false, 'this device already has 3 shells open: close one first')).toBe(
			'full'
		);
		expect(onClose(4429, false, 'too much input: slow down')).toBe('failed');
		expect(onClose(1000, false)).toBe('ended');
		expect(onClose(1006, true)).toBe('ended');
		for (const code of [4403, 4404, 4429, 4500]) expect(onClose(code, false)).toBe('failed');
	});
});
