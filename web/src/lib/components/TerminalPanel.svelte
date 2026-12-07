<script lang="ts">
	// A shell on the computer the session works on. xterm.js draws it and is loaded with this
	// panel, never with the page. The server keeps the shell and a bounded scrollback, so a
	// reconnect is drawn again at the width the shell has. Below the screen a row of keys sends
	// what a phone keyboard has none of: Esc, Tab, Ctrl, the arrows.
	import { onDestroy, onMount } from 'svelte';
	import { termUrl } from '$lib/api';
	import { app } from '$lib/app.svelte';
	import { KEYS, applyCtrl, onClose } from '$lib/terminal';
	import { Button } from '$lib/components/ui/button';
	import Tip from './Tip.svelte';
	import { viewport } from '$lib/media.svelte';
	import Plus from '@lucide/svelte/icons/plus';
	import X from '@lucide/svelte/icons/x';
	import type { Terminal } from '@xterm/xterm';
	import type { FitAddon } from '@xterm/addon-fit';
	import '@xterm/xterm/css/xterm.css';

	// `id` is a session's, or with `project` a project's of `azazel serve`; `cwd` is only shown.
	let {
		id,
		project = false,
		cwd = '',
		active = true
	}: { id: string; project?: boolean; cwd?: string; active?: boolean } = $props();
	let host = $state<HTMLDivElement>();
	let status = $state<'connecting' | 'open' | 'ended' | 'failed'>('connecting');
	let note = $state('');
	let ctrl = $state(false);
	let term: Terminal | undefined;
	let fit: FitAddon | undefined;
	let socket: WebSocket | undefined;
	let observer: ResizeObserver | undefined;
	let gone = false;
	// True from `ready` or `reset` until the replay is drawn: what the shell asked in it was answered
	// long ago, and an answer typed now would reach the shell as input.
	let replaying = false;
	const encoder = new TextEncoder();

	const css = (name: string, fallback: string) =>
		getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
	const ANSI = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'] as const;
	/** xterm's theme from the terminal-* and ansi-* tokens, as the page has them now. */
	function colours() {
		const theme: Record<string, string> = {
			background: css('--terminal-background', '#000'),
			foreground: css('--terminal-foreground', '#ccc'),
			cursor: css('--terminal-cursor', '#ccc'),
			cursorAccent: css('--terminal-background', '#000'),
			selectionBackground: css('--terminal-selection', '#555')
		};
		for (const name of ANSI) {
			const bright = `bright${name[0].toUpperCase()}${name.slice(1)}`;
			theme[name] = css(`--ansi-${name}`, '');
			theme[bright] = css(`--ansi-bright-${name}`, '');
		}
		return theme;
	}

	function send(data: string) {
		if (socket?.readyState === WebSocket.OPEN) socket.send(encoder.encode(data));
	}
	function press(data: string) {
		term?.focus();
		send(data);
	}
	/** Ctrl and a letter is the control character; a key row button for Ctrl arms it for one key. */
	function withCtrl(data: string) {
		const r = applyCtrl(ctrl, data);
		ctrl = r.armed;
		return r.data;
	}

	function connect() {
		if (!term || gone) return;
		status = 'connecting';
		const url = termUrl(id, { rows: term.rows, cols: term.cols }, location, project);
		const ws = new WebSocket(url);
		ws.binaryType = 'arraybuffer';
		socket = ws;
		ws.onmessage = (e) => {
			if (!term) return;
			if (typeof e.data === 'string') {
				const m = JSON.parse(e.data);
				if (m.type === 'ready' || m.type === 'reset') {
					// Draw again from the start at the width the shell has, then fit the screen we have.
					term.reset();
					term.resize(m.cols, m.rows);
					status = 'open';
					replaying = true;
					// An empty replay sends no data, so do not wait for it for ever.
					setTimeout(() => replaying && endReplay(), 300);
				} else if (m.type === 'exit') {
					status = 'ended';
					note = 'The shell ended.';
				}
			} else {
				term.write(new Uint8Array(e.data), replaying ? endReplay : undefined);
			}
		};
		ws.onopen = () => {
			replaying = false;
			status = 'open';
			sendSize();
		};
		ws.onclose = (e) => {
			if (socket !== ws) return;
			const next = onClose(e.code, status === 'ended', e.reason);
			if (next === 'ended') {
				status = 'ended';
				note = 'The shell ended.';
			} else if (next === 'signin') {
				status = 'failed';
				note = 'Your sign-in has expired. Sign in again, then open a new shell.';
			} else if (next === 'full') {
				status = 'failed';
				note =
					'The server already has as many shells or connections open as it allows. Close one, then try again.';
			} else if (next === 'failed') {
				status = 'failed';
				note = e.reason || 'The terminal could not be opened.';
			} else if (!gone) {
				status = 'connecting';
				setTimeout(connect, 1500);
			}
		};
	}
	function endReplay() {
		if (!replaying) return;
		replaying = false;
		refit();
	}
	function sendSize() {
		if (term && socket?.readyState === WebSocket.OPEN)
			socket.send(JSON.stringify({ type: 'resize', rows: term.rows, cols: term.cols }));
	}
	function refit() {
		if (!fit || !host || host.clientWidth === 0) return;
		fit.fit();
		sendSize();
	}

	onMount(async () => {
		const [{ Terminal }, { FitAddon }] = await Promise.all([
			import('@xterm/xterm'),
			import('@xterm/addon-fit')
		]);
		// xterm measures its cells once, so the page's mono font has to be there first.
		await document.fonts.load("13px 'JetBrains Mono Variable'").catch(() => {});
		if (!host || gone) return;
		term = new Terminal({
			fontFamily: css('--font-mono', "'JetBrains Mono Variable', ui-monospace, monospace"),
			fontSize: 13,
			cursorBlink: true,
			scrollback: 2000,
			theme: colours()
		});
		fit = new FitAddon();
		term.loadAddon(fit);
		term.open(host);
		fit.fit();
		term.onData((d) => {
			if (!replaying) send(withCtrl(d));
		});
		// Copy is the selection; paste goes in as typed (xterm marks it when the shell asked).
		term.attachCustomKeyEventHandler((e) => {
			if (e.type === 'keydown' && (e.ctrlKey || e.metaKey) && e.shiftKey && e.key === 'C') {
				const text = term?.getSelection();
				if (text) void navigator.clipboard.writeText(text);
				return false;
			}
			return true;
		});
		observer = new ResizeObserver(() => refit());
		observer.observe(host);
		connect();
	});
	onDestroy(() => {
		gone = true;
		observer?.disconnect();
		socket?.close();
		term?.dispose();
	});
	$effect(() => {
		if (active) {
			refit();
			term?.focus();
		}
	});
	// The theme changed (Settings > General, or the terminal's own arrived): the screen follows.
	$effect(() => {
		void [app.theme, app.light, app.mapped];
		if (term) term.options.theme = colours();
	});
	async function paste() {
		try {
			const text = await navigator.clipboard.readText();
			if (text) term?.paste(text);
		} catch {
			note = 'The browser did not allow reading the clipboard; paste with the keyboard.';
		}
	}
	async function copy() {
		const text = term?.getSelection();
		if (text) await navigator.clipboard.writeText(text);
	}
	function again() {
		note = '';
		term?.reset();
		connect();
	}
	function closeShell() {
		if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ type: 'close' }));
	}
	// On a phone the keys are as tall as a finger and share the row.
	const touch = $derived(viewport.coarse && !viewport.wide);
	const over = $derived(status === 'ended' || status === 'failed');
</script>

<section aria-label="Terminal" class="flex h-full min-h-0 flex-col bg-terminal" data-terminal>
	<!-- The one shell there is, as the tab it would be among several; the folder it started in; and
	     the button that ends it or starts another. -->
	<div class="flex min-h-11 shrink-0 items-center gap-1 px-2.5 py-1" data-terminal-head>
		<div
			class="flex h-8 shrink-0 items-center gap-2 rounded-lg bg-selected px-3 text-sm font-medium"
		>
			<span
				class="size-1.5 rounded-full {status === 'open' ? 'bg-primary' : 'bg-muted-foreground/70'}"
				aria-hidden="true"
			></span>
			Shell
		</div>
		<span class="ml-auto min-w-0 truncate px-2 font-mono text-xs text-muted-foreground" title={cwd}
			>{cwd}</span
		>
		{#if over}
			<Tip
				text="New shell"
				side="top"
				size={touch ? 'icon-lg' : 'icon-sm'}
				class="shrink-0"
				aria-label="New shell"
				onclick={again}><Plus /></Tip
			>
		{:else}
			<Tip
				text="Close shell"
				side="top"
				size={touch ? 'icon-lg' : 'icon-sm'}
				class="shrink-0"
				aria-label="Close shell"
				onclick={closeShell}><X /></Tip
			>
		{/if}
	</div>
	<div class="min-h-0 flex-1 px-4 pt-1 pb-3">
		<div bind:this={host} class="h-full w-full font-mono" data-terminal-screen></div>
	</div>
	{#if note || status !== 'open'}
		<p
			class="shrink-0 border-t px-4 py-1.5 text-xs text-muted-foreground"
			role="status"
			data-terminal-state={status}
		>
			{note || (status === 'connecting' ? 'Connecting…' : '')}
		</p>
	{/if}
	<!-- On a phone seven keys share a row, each as tall as a finger, and Copy and Paste share the
	     row below: nine in one row left a key narrower than the word on it. Elsewhere a key is as
	     wide as its label. -->
	{#snippet key(
		label: string,
		onclick: () => void,
		name?: string,
		pressed?: boolean,
		half?: boolean
	)}
		<Button
			variant={pressed ? 'default' : 'secondary'}
			size={touch ? 'lg' : 'sm'}
			class="font-mono {touch ? `min-w-0 px-0 ${half ? 'col-span-7' : 'col-span-2'}` : ''}"
			aria-label={name}
			aria-pressed={pressed}
			{onclick}>{label}</Button
		>
	{/snippet}
	<div
		class="shrink-0 gap-1.5 border-t p-2 {touch
			? 'grid grid-cols-14 pb-[max(0.5rem,var(--safe-bottom))] [[data-keyboard]_&]:pb-2 [[data-typing]_&]:pb-2'
			: 'flex flex-wrap'}"
		role="group"
		aria-label="Terminal keys"
	>
		{#each KEYS.slice(0, 2) as [label, data, name] (name)}
			{@render key(label, () => press(data), name)}
		{/each}
		{@render key(
			'Ctrl',
			() => {
				ctrl = !ctrl;
				term?.focus();
			},
			undefined,
			ctrl
		)}
		{#each KEYS.slice(2) as [label, data, name] (name)}
			{@render key(label, () => press(data), name)}
		{/each}
		{@render key('Copy', copy, undefined, undefined, true)}
		{@render key('Paste', paste, undefined, undefined, true)}
	</div>
</section>
