<script lang="ts">
	// One WebSocket per open session, shared by the chat and the agent views, and the frame around
	// them: the header with the title and a button per pane, the pane that is open beside the chat
	// (over it at 768px and below) and the terminal under it.
	import { onMount, tick, type Snippet, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { app } from '$lib/app.svelte';
	import { api } from '$lib/api';
	import { ui, type RightPane } from '$lib/ui.svelte';
	import { Session } from '$lib/session/session.svelte';
	import { setSession } from '$lib/context';
	import { toasts } from '$lib/toasts.svelte';
	import { aboveToasts } from '$lib/toast-area.svelte';
	import { sessions } from '$lib/sessions.svelte';
	import { basename } from '$lib/format';
	import { homePath } from '$lib/sidebar';
	import { machines } from '$lib/machines.svelte';
	import Monitor from '@lucide/svelte/icons/monitor';
	import { viewport } from '$lib/media.svelte';
	import { keyHint } from '$lib/keys.svelte';
	import { layerOpen } from '$lib/shortcuts';
	import { newChat } from '$lib/newchat.svelte';
	import { resume } from '$lib/resume.svelte';
	import { Button } from '$lib/components/ui/button';
	import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import * as Popover from '$lib/components/ui/popover';
	import * as Drawer from '$lib/components/ui/drawer';
	import * as SideSheet from '$lib/components/ui/sheet';
	import * as Field from '$lib/components/ui/field';
	import { Input } from '$lib/components/ui/input';
	import AgentHub from '$lib/components/AgentHub.svelte';
	import UsagePanel from '$lib/components/UsagePanel.svelte';
	import BrowserPanel from '$lib/components/BrowserPanel.svelte';
	import SidebarToggle from '$lib/components/SidebarToggle.svelte';
	import StateDot from '$lib/components/StateDot.svelte';
	import Sheet from '$lib/components/Sheet.svelte';
	import Tip from '$lib/components/Tip.svelte';
	import PanelRight from '@lucide/svelte/icons/panel-right';
	import Code from '@lucide/svelte/icons/code-xml';
	import Globe from '@lucide/svelte/icons/globe';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import SquareTerminal from '@lucide/svelte/icons/square-terminal';
	import LayoutGrid from '@lucide/svelte/icons/layout-grid';
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import SquarePen from '@lucide/svelte/icons/square-pen';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Pencil from '@lucide/svelte/icons/pencil';
	import GitFork from '@lucide/svelte/icons/git-fork';
	import Download from '@lucide/svelte/icons/download';
	import Shrink from '@lucide/svelte/icons/shrink';
	import History from '@lucide/svelte/icons/history';
	import CircleStop from '@lucide/svelte/icons/circle-stop';
	import WifiOff from '@lucide/svelte/icons/wifi-off';

	let { children }: { children: Snippet } = $props();

	const id = $derived(page.params.id as string);
	const session = new Session({
		id: page.params.id as string,
		onToast: (t) => toasts.push(t.text, t.level, t.ms),
		onTheme: (t) => app.setTerminalTheme(t),
		onHello: (v) => app.seenVersion(v)
	});
	setSession(session);
	onMount(() => {
		session.start();
		ui.session = session;
		const stopWatching = sessions.watch();
		const visible = () => document.visibilityState === 'visible' && void session.resume();
		const back = () => void session.resume();
		document.addEventListener('visibilitychange', visible);
		addEventListener('online', visible);
		addEventListener('pageshow', back);
		addEventListener('focus', back);
		return () => {
			document.removeEventListener('visibilitychange', visible);
			removeEventListener('online', visible);
			removeEventListener('pageshow', back);
			removeEventListener('focus', back);
			stopWatching();
			if (ui.session === session) ui.session = null;
			ui.panes = false;
			ui.preview = false;
			session.stop();
		};
	});

	const info = $derived(sessions.list.find((s) => s.id === id));
	const title = $derived(
		session.state?.name ?? info?.name ?? basename(session.state?.cwd ?? info?.cwd ?? id)
	);
	const waiting = $derived(session.model.requests.length > 0);
	const stateName = $derived(waiting ? 'waiting for you' : session.busy ? 'working' : 'idle');
	const agentId = $derived(page.params.agent ?? null);
	const live = $derived(
		session.model.roster.filter(
			(m) => m.id !== 'lead' && (m.state === 'running' || m.state === 'queued')
		).length
	);
	const where = $derived(session.state?.cwd ?? info?.cwd ?? '');
	/** The connected PC the session works on, by name; null on the server. */
	const pcName = $derived(info?.machine ? machines.name(info.machine) : null);
	/** How full the context window is, in percent; null until the session has said. */
	const context = $derived(
		session.state?.context_window
			? Math.round(
					Math.min(100, (session.state.context_tokens / session.state.context_window) * 100)
				)
			: null
	);

	// The panes, one at a time. Usage and agents is `--pane-width` wide and the chat keeps the rest;
	// code and the browser take the rest and hold the chat at `--chat-column`. At 768px and below a
	// pane covers the chat, except that a phone has usage and agents in a drawer from the right.
	const NAME: Record<RightPane, string> = {
		session: 'Usage and agents',
		code: 'Code',
		browser: 'Browser'
	};
	const wide = (p: RightPane | null) => p === 'code' || p === 'browser';
	const terminal = $derived(ui.terminal && app.canTerminal);
	const drawer = $derived(ui.pane === 'session' && viewport.small);
	/** The pane lies over the chat, with a way back in its head. */
	const covering = $derived(!viewport.beside && ui.pane !== null && !drawer);
	const terminalCovers = $derived(terminal && !viewport.lg);
	// The title stands in the middle of a chat that has the room and between the buttons of a phone;
	// it starts the header of a chat that a pane or a narrow window has made narrow.
	const centred = $derived(!viewport.beside || (viewport.roomy && !wide(ui.pane)));

	// Usage and agents opens and closes as the sidebar does: the width of its place runs for 200ms
	// while the chat takes or gives the room, and what is in it keeps its own width, so nothing in it
	// reflows. Only what the reader asks for moves: a pane a reload finds open is there at once.
	const SLIDE = 200;
	/** The pane that is drawn: the open one, or the one on its way out. */
	let shown = $state<RightPane | null>(ui.pane);
	let sliding = $state(false);
	/** The width of the pane's place may run: the class is there before the width changes. */
	const glides = $derived(viewport.beside && !wide(ui.pane) && !wide(shown));
	let slideTimer: ReturnType<typeof setTimeout> | undefined;
	$effect(() => {
		const pane = ui.pane;
		untrack(() => {
			if (pane === shown && !sliding) return;
			clearTimeout(slideTimer);
			sliding =
				viewport.beside &&
				((pane === 'session' && shown === null) || (pane === null && shown === 'session'));
			if (!sliding || pane) shown = pane;
			if (sliding)
				slideTimer = setTimeout(() => {
					sliding = false;
					shown = ui.pane;
				}, SLIDE + 40);
		});
	});
	$effect(() => () => clearTimeout(slideTimer));

	// Beside code or the browser the chat is as wide as the design says until the reader drags the
	// handle between them (or moves it with the arrow keys); the width is kept for the next visit.
	// The chat keeps 320px and the pane a fifth of the row, whatever was stored in a wider window.
	const CHAT_MIN = 320;
	const PANE_SHARE = 0.2;
	const STEP = 16;
	let rowWidth = $state(0);
	let chatNow = $state(0);
	const chatMax = $derived(Math.max(CHAT_MIN, Math.floor(rowWidth * (1 - PANE_SHARE))));
	const resizable = $derived(viewport.beside && wide(ui.pane));
	const fit = (px: number) => Math.min(chatMax, Math.max(CHAT_MIN, px));
	let dragging = $state(false);
	function drag(e: PointerEvent) {
		if (!dragging) return;
		const row = (e.currentTarget as HTMLElement).parentElement!;
		ui.setChatWidth(fit(e.clientX - row.getBoundingClientRect().left), false);
	}
	function resizeKey(e: KeyboardEvent) {
		// From the width that was asked for, not the one last measured: a key that repeats is faster
		// than the measuring.
		const from = ui.chatWidth === null ? chatNow : fit(ui.chatWidth);
		const to =
			e.key === 'ArrowLeft'
				? from - STEP
				: e.key === 'ArrowRight'
					? from + STEP
					: e.key === 'Home'
						? CHAT_MIN
						: e.key === 'End'
							? chatMax
							: null;
		if (to !== null) ui.setChatWidth(fit(to));
		else if (e.key === 'Enter') ui.setChatWidth(null);
		else return;
		e.preventDefault();
	}

	// What lies over the chat takes the focus, and gives it back to the button that opened it: to
	// the button of the panes when that one is gone, as a row of the panes menu is.
	let paneEl = $state<HTMLElement | null>(null);
	let dockEl = $state<HTMLElement | null>(null);
	let opener: Element | null = null;
	const over = $derived(terminalCovers ? 'terminal' : covering ? 'pane' : null);
	$effect.pre(() => {
		if (over) opener = untrack(() => document.activeElement);
	});
	$effect(() => {
		// The head of a pane is drawn once the pane is the one shown.
		void shown;
		const el = over === 'terminal' ? dockEl : over === 'pane' ? paneEl : null;
		el?.querySelector<HTMLElement>('[data-pane-back]')?.focus();
	});
	function backToChat(from: 'pane' | 'terminal') {
		if (from === 'terminal') ui.terminal = false;
		else ui.openPane(null);
		void tick().then(() => {
			// A row of the panes menu is gone with the menu, or on its way out with it.
			const back =
				opener instanceof HTMLElement && opener.isConnected && !opener.closest('[data-panes-menu]')
					? opener
					: null;
			back?.focus();
			// A button under what still lies over the chat takes no focus.
			if (!back || document.activeElement !== back)
				document.querySelector<HTMLElement>('[data-panes-button]')?.focus();
		});
	}
	// Escape leaves what lies over the chat, once nothing that is open in it took the key.
	function onkeydown(e: KeyboardEvent) {
		if (e.key !== 'Escape' || e.defaultPrevented || e.isComposing || !over) return;
		if (layerOpen()) return;
		// In the terminal Escape is a key of the program that runs there.
		if (e.target instanceof Element && e.target.closest('[data-terminal-screen]')) return;
		e.preventDefault();
		backToChat(over);
	}
	// An agent chosen in the pane that lies over the chat: the chat of that agent is what was asked for.
	let agentSeen: string | undefined;
	$effect(() => {
		const agent = agentId ?? '';
		untrack(() => {
			if (
				agentSeen !== undefined &&
				agentSeen !== agent &&
				!viewport.beside &&
				ui.pane === 'session'
			)
				ui.openPane(null);
			agentSeen = agent;
		});
	});
	function pick(pane: RightPane | 'terminal') {
		ui.panes = false;
		if (pane === 'terminal') ui.terminal = !ui.terminal;
		else ui.togglePane(pane);
	}
	/** A button of the header: quiet until what it opens is open. */
	const quiet =
		'text-muted-foreground aria-pressed:bg-selected aria-pressed:text-foreground data-[on=true]:bg-selected data-[on=true]:text-foreground';
	/** On a phone the buttons of the header are the size a finger needs. */
	const iconSize = $derived(viewport.coarse && !viewport.wide ? 'icon-lg' : 'icon-sm');

	// The session's own menu: what the `/` commands do, for people who never type one.
	let ask = $state<'rename' | 'end' | null>(null);
	let name = $state('');
	let working = $state(false);
	async function run(fn: () => Promise<unknown>, done?: string) {
		working = true;
		try {
			await fn();
			if (done) toasts.push(done, 'success');
			ask = null;
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		} finally {
			working = false;
		}
	}
</script>

<svelte:head><title>{waiting ? '(!) ' : ''}{title} · azazel</title></svelte:head>

{#snippet notice(role: 'status' | 'alert')}
	<div
		class="flex min-h-9 shrink-0 flex-wrap items-center gap-x-1.5 border-b bg-muted/50 px-4 py-1 text-xs text-muted-foreground"
		{role}
	>
		{#if session.status === 'offline'}
			<WifiOff class="size-3.5 shrink-0" />
			<span>Can't reach the computer.</span>
			<Button variant="link" size="xs" class="px-0" onclick={() => session.retryNow()}
				>Reconnect</Button
			>
		{:else if session.status === 'reconnecting' || session.status === 'connecting'}
			<WifiOff class="size-3.5 shrink-0" />
			<span
				>{session.status === 'connecting' ? 'Connecting…' : 'Connection lost. Reconnecting…'}</span
			>
		{:else if session.status === 'ended'}
			<span>This session has ended.</span>
			{#if resume.available && session.state?.session_id}
				<Button
					variant="link"
					size="xs"
					class="px-0"
					onclick={() =>
						resume
							.continueWith(session.state!.session_id)
							.catch((e) => toasts.push(e instanceof Error ? e.message : String(e), 'error'))}
					>Continue</Button
				>
				<span>or</span>
			{/if}
			<Button variant="link" size="xs" class="px-0" href="/">Back to the list</Button>
		{:else if session.status === 'missing'}
			<span
				>{info?.state === 'lost'
					? 'This session was lost: its process is gone.'
					: info?.state === 'interrupted'
						? 'This session stopped in the middle of a run. A device with full control starts it again by opening it.'
						: 'This session is not running any more.'}</span
			>
			{#if info?.state === 'lost' && !info.machine}
				<Button
					variant="link"
					size="xs"
					class="px-0"
					data-resume-lost
					onclick={() =>
						api
							.resumeLost(id)
							.then((to) => {
								void sessions.refresh();
								return goto(`/s/${to}`);
							})
							.catch((e) => toasts.push(e instanceof Error ? e.message : String(e), 'error'))}
					>Resume</Button
				>
				<span>or</span>
			{/if}
			{#if resume.available}
				<Button variant="link" size="xs" class="px-0" onclick={() => resume.show()}
					>Resume a session</Button
				>
				<span>or</span>
			{/if}
			<Button variant="link" size="xs" class="px-0" href="/">Back to the list</Button>
		{:else}
			<span class="text-destructive">This device was signed out.</span>
			<Button variant="link" size="xs" class="px-0" onclick={() => app.init()}>Check again</Button>
		{/if}
	</div>
{/snippet}

<!-- How full the context window is, as a ring. -->
{#snippet ring(pct: number)}
	<svg viewBox="0 0 16 16" fill="none" stroke-width="2" aria-hidden="true" class="size-4 shrink-0">
		<circle cx="8" cy="8" r="6" class="stroke-input" />
		<circle
			cx="8"
			cy="8"
			r="6"
			class="stroke-primary"
			stroke-linecap="round"
			stroke-dasharray="{(pct * 37.7) / 100} 37.7"
			transform="rotate(-90 8 8)"
		/>
	</svg>
{/snippet}

<!-- Every pane in one menu: what the header has for them at 1024px and below. -->
{#snippet row(pane: RightPane | 'terminal', label: string, note = '')}
	<Button
		variant="ghost"
		size="lg"
		class="w-full justify-between gap-3 px-3 font-normal aria-pressed:bg-selected"
		aria-pressed={pane === 'terminal' ? terminal : ui.pane === pane}
		onclick={() => pick(pane)}
		data-pane-toggle={pane}
	>
		<span class="truncate">{label}</span>
		{#if note}<span class="num shrink-0 text-xs text-muted-foreground">{note}</span>{/if}
	</Button>
{/snippet}
{#snippet panesMenu()}
	<div class="flex flex-col gap-0.5" data-panes-menu>
		{@render row(
			'session',
			NAME.session,
			[context === null ? '' : `${context}%`, live ? `${live} running` : '']
				.filter(Boolean)
				.join(' · ')
		)}
		{#if app.canReadFiles}{@render row('code', NAME.code)}{/if}
		{@render row('browser', NAME.browser)}
		{#if app.canTerminal}
			{@render row('terminal', 'Terminal')}
			<div class="mt-1 border-t">
				{#await import('$lib/components/PreviewPanel.svelte') then m}<m.default />{/await}
			</div>
		{/if}
	</div>
{/snippet}

{#snippet actions()}
	{#if app.canControl}
		<DropdownMenu.Root>
			<DropdownMenu.Trigger>
				{#snippet child({ props })}
					<Button
						{...props}
						variant="ghost"
						size={iconSize}
						class="text-muted-foreground"
						aria-label="Session actions"
					>
						<Ellipsis />
					</Button>
				{/snippet}
			</DropdownMenu.Trigger>
			<DropdownMenu.Content align="end" class="min-w-44">
				{#if newChat.available && where}
					<DropdownMenu.Item onSelect={() => newChat.show(where, info?.machine ?? null)}
						><SquarePen /> New chat in this folder</DropdownMenu.Item
					>
					<DropdownMenu.Separator />
				{/if}
				<DropdownMenu.Item
					onSelect={() => {
						name = title;
						ask = 'rename';
					}}><Pencil /> Rename</DropdownMenu.Item
				>
				<DropdownMenu.Item
					onSelect={() => run(() => session.fork(), 'Forked: this session continues in a copy.')}
					><GitFork /> Fork</DropdownMenu.Item
				>
				<DropdownMenu.Item onSelect={() => (ui.rewind = {})}><History /> Rewind…</DropdownMenu.Item>
				<DropdownMenu.Item
					disabled={session.busy}
					onSelect={() => run(() => session.compact(), 'Compacting the conversation.')}
					><Shrink /> Compact</DropdownMenu.Item
				>
				<DropdownMenu.Item
					onSelect={() =>
						run(async () => {
							const r = await session.exportTo();
							toasts.push(`Exported to ${r.path}`, 'success', 9000);
						})}><Download /> Export</DropdownMenu.Item
				>
				<DropdownMenu.Separator />
				<DropdownMenu.Item variant="destructive" onSelect={() => (ask = 'end')}
					><CircleStop /> End session</DropdownMenu.Item
				>
			</DropdownMenu.Content>
		</DropdownMenu.Root>
	{/if}
{/snippet}

<!-- The buttons of the header that open a pane each, from 1025px. -->
{#snippet paneButtons()}
	{#if app.canReadFiles}
		<Tip
			text={NAME.code}
			side="bottom"
			class={quiet}
			aria-label={NAME.code}
			aria-pressed={ui.pane === 'code'}
			onclick={() => ui.togglePane('code')}
			data-pane-toggle="code"><Code /></Tip
		>
	{/if}
	{#if app.canTerminal}
		<Tip
			text="Terminal{keyHint('tab-terminal')}"
			side="bottom"
			class={quiet}
			aria-label="Terminal"
			aria-pressed={terminal}
			onclick={() => (ui.terminal = !ui.terminal)}
			data-pane-toggle="terminal"><SquareTerminal /></Tip
		>
	{/if}
	<Tip
		text={NAME.browser}
		side="bottom"
		class={quiet}
		aria-label={NAME.browser}
		aria-pressed={ui.pane === 'browser'}
		onclick={() => ui.togglePane('browser')}
		data-pane-toggle="browser"><Globe /></Tip
	>
	{#if app.canTerminal}
		<Popover.Root bind:open={ui.preview}>
			<Tip text="Preview a port" side="bottom">
				{#snippet child({ props: tip })}
					<Popover.Trigger {...tip}>
						{#snippet child({ props })}
							<Button
								{...props}
								variant="ghost"
								size="icon-sm"
								class={quiet}
								aria-label="Preview"
								data-on={ui.preview}><ExternalLink /></Button
							>
						{/snippet}
					</Popover.Trigger>
				{/snippet}
			</Tip>
			<Popover.Content align="end" class="w-80 p-0" aria-label="Preview">
				{#await import('$lib/components/PreviewPanel.svelte') then m}<m.default />{/await}
			</Popover.Content>
		</Popover.Root>
	{/if}
	<Tip
		text={NAME.session}
		side="bottom"
		size={live && ui.pane !== 'session' ? 'sm' : 'icon-sm'}
		class={quiet}
		aria-label={NAME.session}
		aria-pressed={ui.pane === 'session'}
		onclick={() => ui.togglePane('session')}
		data-pane-toggle="session"
	>
		<PanelRight />
		{#if live && ui.pane !== 'session'}<span class="num text-xs text-success">{live}</span>{/if}
	</Tip>
{/snippet}

{#snippet chat()}
	<header
		class="flex h-[calc(var(--header-height)+var(--safe-top))] shrink-0 items-center gap-1 px-2.5 pt-(--safe-top) max-md:px-1.5"
		data-session-header
		{@attach aboveToasts}
	>
		<div class="flex items-center {centred ? 'flex-1 basis-0' : 'empty:hidden'}">
			<SidebarToggle />
		</div>
		<div
			class="flex min-w-0 {centred ? 'justify-center' : 'flex-1 pl-1 first:pl-1'} {viewport.beside
				? ''
				: 'flex-1'}"
		>
			<h1
				class="flex h-(--control-sm) max-w-full min-w-0 items-center gap-2 rounded-full border px-3 text-base font-medium {pcName
					? 'max-md:h-(--control-touch) max-md:pr-4'
					: ''}"
				title={where
					? (pcName ? `${pcName}: ` : '') +
						homePath(where) +
						(session.state?.branch ? ` · ${session.state.branch}` : '')
					: undefined}
				data-session-title
			>
				<StateDot state={stateName} />
				<!-- On a phone the pill is about 120px wide, too narrow for the title and the PC's name side
				     by side (the name was cut to one letter): the name goes under the title as a second line.
				     From md up the wrapper is `contents`, so both sit in the pill's row as before. -->
				<span class="flex min-w-0 flex-col md:contents">
					<span class="truncate {pcName ? 'max-md:leading-5' : ''}">{title}</span>
					{#if pcName}<span
							class="flex max-w-[40%] min-w-0 shrink items-center gap-1 text-sm font-normal text-muted-foreground max-md:max-w-full max-md:text-(length:--text-label) max-md:leading-4"
							data-session-machine
							><Monitor class="size-3.5 shrink-0 max-md:size-3" aria-hidden="true" /><span
								class="truncate"><span class="sr-only">on </span>{pcName}</span
							></span
						>{/if}
				</span>
				<!-- The agent's name takes what the title leaves and ends in an ellipsis. -->
				{#if agentId}<span class="min-w-16 flex-1 truncate font-normal text-muted-foreground"
						>/ {agentId}</span
					>{/if}
			</h1>
		</div>
		<div
			class="flex shrink-0 items-center justify-end gap-1 max-md:gap-0 {centred
				? 'flex-1 basis-0'
				: ''}"
		>
			{#if context !== null && viewport.beside && !wide(ui.pane)}
				<div
					class="num flex h-(--control-sm) items-center gap-1.5 px-2 text-xs text-muted-foreground"
					role="img"
					aria-label="Context {context} percent used"
					data-context
				>
					{@render ring(context)}
					<span aria-hidden="true">{context}%</span>
				</div>
			{/if}
			{@render actions()}
			{#if viewport.unfolded}
				{@render paneButtons()}
			{:else if viewport.beside}
				<Popover.Root bind:open={ui.panes}>
					<Tip text="Panes" side="bottom">
						{#snippet child({ props: tip })}
							<Popover.Trigger {...tip}>
								{#snippet child({ props })}
									<Button
										{...props}
										variant="ghost"
										size="icon-sm"
										class={quiet}
										aria-label="Panes"
										data-on={ui.pane !== null || terminal}
										data-panes-button><LayoutGrid /></Button
									>
								{/snippet}
							</Popover.Trigger>
						{/snippet}
					</Tip>
					<Popover.Content align="end" class="w-80 p-1.5" aria-label="Panes">
						{@render panesMenu()}
					</Popover.Content>
				</Popover.Root>
			{:else}
				<Tip
					text="Panes"
					side="bottom"
					size={iconSize}
					class={quiet}
					aria-label="Panes"
					aria-haspopup="dialog"
					onclick={() => (ui.panes = true)}
					data-panes-button><LayoutGrid /></Tip
				>
				<Tip
					text={context === null ? NAME.session : `${NAME.session} · context ${context}% used`}
					side="bottom"
					size={iconSize}
					class={quiet}
					aria-label={NAME.session}
					aria-pressed={ui.pane === 'session'}
					onclick={() => ui.togglePane('session')}
					data-pane-toggle="session"
				>
					{#if context === null}<PanelRight />{:else}{@render ring(context)}{/if}
				</Tip>
			{/if}
		</div>
	</header>

	{#if session.status === 'reconnecting' || session.status === 'connecting' || session.status === 'offline' || session.status === 'ended'}
		{@render notice('status')}
	{:else if session.status === 'missing' || session.status === 'unauthorized'}
		{@render notice('alert')}
	{/if}

	{@render children()}
{/snippet}

<!-- What a pane holds. Usage and agents have their own padding; the others reach the edges. -->
{#snippet body(pane: RightPane)}
	{#if pane === 'session'}
		<div class="p-4"><UsagePanel {session} /></div>
		<div class="border-t p-4">
			<AgentHub {session} canControl={app.canControl} active={agentId ?? 'lead'} />
		</div>
	{:else if pane === 'browser'}
		<!-- Over the chat the panel is as tall as what is in it, as it was in its sheet. -->
		<BrowserPanel
			{session}
			canControl={app.canControl}
			active={ui.pane === 'browser'}
			fill={viewport.beside}
		/>
	{:else}
		{#await import('$lib/components/CodePanel.svelte') then m}<m.default
				{session}
				active={ui.pane === 'code'}
			/>{/await}
	{/if}
{/snippet}

<!-- The head of what lies over the chat: the way back, and what it is. -->
{#snippet coverHead(label: string, from: 'pane' | 'terminal')}
	<header
		class="flex h-[calc(var(--header-height)+var(--safe-top))] shrink-0 items-center gap-2 border-b bg-sidebar pt-(--safe-top) pr-3 pl-1.5"
	>
		<Button
			variant="ghost"
			size={viewport.coarse ? 'lg' : 'default'}
			class="gap-1.5 px-2.5"
			aria-label="Back to the chat"
			onclick={() => backToChat(from)}
			data-pane-back
		>
			<ChevronLeft /> Chat
		</Button>
		<h2 class="min-w-0 flex-1 truncate font-semibold">{label}</h2>
	</header>
{/snippet}

<svelte:window {onkeydown} />

<div class="relative flex min-h-0 flex-1 flex-col" data-session-frame>
	<div class="flex min-h-0 flex-1" bind:clientWidth={rowWidth}>
		<div
			class="flex min-h-0 min-w-0 flex-col {resizable
				? 'w-(--chat-column) shrink-0 max-[1100px]:w-(--chat-column-tight)'
				: 'flex-1'}"
			style:width={resizable && ui.chatWidth !== null
				? `clamp(${CHAT_MIN}px, ${ui.chatWidth}px, ${(1 - PANE_SHARE) * 100}%)`
				: undefined}
			bind:clientWidth={chatNow}
			inert={covering || terminalCovers}
			data-chat-column
		>
			{@render chat()}
		</div>
		{#if resizable}
			<!-- The handle of shadcn's Resizable, on a chat whose width is in px and not a share. A
			     separator that has the focus and a value is a control (ARIA's window splitter). -->
			<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
			<div
				role="separator"
				aria-orientation="vertical"
				aria-label="Resize the side panel"
				aria-valuenow={chatNow}
				aria-valuemin={CHAT_MIN}
				aria-valuemax={chatMax}
				tabindex="0"
				class="relative w-px shrink-0 cursor-col-resize touch-none bg-border after:absolute after:inset-y-0 after:left-1/2 after:w-2 after:-translate-x-1/2 focus-visible:ring-1 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:outline-hidden data-[active=true]:bg-ring"
				data-slot="resizable-handle"
				data-active={dragging || undefined}
				onpointerdown={(e) => {
					if (e.button !== 0) return;
					e.preventDefault();
					e.currentTarget.setPointerCapture(e.pointerId);
					dragging = true;
				}}
				onpointermove={drag}
				onpointerup={() => {
					if (dragging && ui.chatWidth !== null) ui.setChatWidth(ui.chatWidth);
					dragging = false;
				}}
				onpointercancel={() => (dragging = false)}
				ondblclick={() => ui.setChatWidth(null)}
				onkeydown={resizeKey}
			></div>
		{/if}
		<!-- One place for the pane at every width, so that what is open in it (a file being edited)
		     stays when the window is made narrower: beside the chat it is a column, over it a layer. -->
		<div
			bind:this={paneEl}
			class={viewport.beside
				? `min-w-0 overflow-hidden ${
						glides ? 'transition-[width] duration-(--duration-base) ease-(--ease-drawer)' : ''
					} ${wide(ui.pane) ? 'flex-1' : ui.pane ? 'w-(--pane-width) shrink-0' : 'w-0'}`
				: covering
					? 'absolute inset-0 z-20 flex flex-col bg-background pb-(--safe-bottom) [[data-keyboard]_&]:pb-0 [[data-typing]_&]:pb-0'
					: 'hidden'}
			data-right-pane={ui.pane ? 'open' : 'closed'}
			data-pane={ui.pane ?? undefined}
			data-pane-cover={covering ? '' : undefined}
			data-sliding={sliding || undefined}
		>
			{#if shown && !drawer}
				{#if covering}{@render coverHead(NAME[shown], 'pane')}{/if}
				<aside
					class="scroll-thin min-h-0 overflow-y-auto overscroll-contain {viewport.beside
						? 'h-full'
						: 'flex-1'} {shown === 'session'
						? `bg-sidebar ${viewport.beside ? 'w-(--pane-width) border-l' : ''}`
						: ''}"
					aria-label={NAME[shown]}
					inert={!ui.pane}
				>
					{@render body(shown)}
				</aside>
			{/if}
		</div>
	</div>

	{#if terminal}
		<div
			class={terminalCovers
				? 'absolute inset-0 z-30 flex flex-col bg-terminal'
				: 'h-(--terminal-height) max-h-1/2 shrink-0 border-t bg-terminal'}
			bind:this={dockEl}
			data-terminal-dock={terminalCovers ? 'cover' : 'below'}
			data-pane-cover={terminalCovers ? '' : undefined}
		>
			{#if terminalCovers}{@render coverHead('Terminal', 'terminal')}{/if}
			<div class="min-h-0 flex-1 {terminalCovers ? '' : 'h-full'}">
				{#await import('$lib/components/TerminalPanel.svelte') then m}<m.default
						id={session.id}
						cwd={session.state?.cwd}
						active
					/>{/await}
			</div>
		</div>
	{/if}
</div>

<!-- A phone: usage and agents come in from the right, and the panes menu from the bottom. -->
<SideSheet.Root open={drawer} onOpenChange={(v) => !v && ui.openPane(null)}>
	<SideSheet.Content
		side="right"
		showCloseButton={false}
		class="gap-0 bg-sidebar p-0 data-[side=right]:w-(--pane-width) data-[side=right]:max-w-[calc(100vw-3rem)]"
	>
		<SideSheet.Header class="sr-only">
			<SideSheet.Title>{NAME.session}</SideSheet.Title>
			<SideSheet.Description>What the session used, its plan and its agents.</SideSheet.Description>
		</SideSheet.Header>
		<div
			class="scroll-thin min-h-0 flex-1 overflow-y-auto overscroll-contain pt-(--notch) pb-(--safe-bottom)"
		>
			{@render body('session')}
		</div>
	</SideSheet.Content>
</SideSheet.Root>

<Drawer.Root
	open={ui.panes && !viewport.beside}
	onOpenChange={(v) => (ui.panes = v)}
	shouldScaleBackground={false}
>
	<Drawer.Content class="px-2 pb-[max(1rem,var(--safe-bottom))]">
		<Drawer.Title class="sr-only">Panes</Drawer.Title>
		<Drawer.Description class="px-3 pt-3 pb-2 text-sm text-muted-foreground"
			>Open beside the chat</Drawer.Description
		>
		{@render panesMenu()}
	</Drawer.Content>
</Drawer.Root>

<Sheet
	open={ask === 'rename'}
	title="Rename session"
	onclose={() => (ask = null)}
	class="sm:max-w-md"
>
	<form
		id="rename-open-session"
		onsubmit={(e) => {
			e.preventDefault();
			if (name.trim()) void run(() => session.setName(name.trim()).then(() => sessions.refresh()));
		}}
	>
		<Field.Field>
			<Field.Label for="rename-open-session-name">Name</Field.Label>
			<Input
				id="rename-open-session-name"
				bind:value={name}
				maxlength={120}
				autocomplete="off"
				autofocus
			/>
		</Field.Field>
	</form>
	{#snippet footer()}
		<Button variant="outline" onclick={() => (ask = null)}>Cancel</Button>
		<Button type="submit" form="rename-open-session" disabled={working || !name.trim()}
			>Rename</Button
		>
	{/snippet}
</Sheet>

<AlertDialog.Root open={ask === 'end'} onOpenChange={(v) => !v && (ask = null)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>End this session?</AlertDialog.Title>
			<AlertDialog.Description>
				<span class="font-medium text-foreground">{title}</span> stops now and leaves the list. Its conversation
				stays on the computer and can be resumed from the terminal.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button
				variant="destructive"
				disabled={working}
				onclick={() =>
					run(async () => {
						await session.end(true).catch(() => {});
						await sessions.refresh();
						await goto('/');
					})}>End session</Button
			>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
