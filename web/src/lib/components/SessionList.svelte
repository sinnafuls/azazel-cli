<script lang="ts">
	// The sessions of this computer by project folder, newest first. Every row is a Sidebar.MenuButton
	// that is a link and ends in its state: a dot while it works, Needs you, Failed, or how long ago it
	// started. Its ••• is a Sidebar.MenuAction that opens a DropdownMenu: it takes the place of the
	// state on hover and on focus, and stands beside it where there is no hover (touch, a narrow window).
	// The sub-agents of the session on screen are nested under its row.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { app } from '$lib/app.svelte';
	import { ui } from '$lib/ui.svelte';
	import { viewport } from '$lib/media.svelte';
	import { resume } from '$lib/resume.svelte';
	import { sessions, STATE_LABEL } from '$lib/sessions.svelte';
	import { toasts } from '$lib/toasts.svelte';
	import { oneShot } from '$lib/rpc/oneshot';
	import { arrange, homePath, since, titleOf } from '$lib/sidebar';
	import { markOf, MARK_LABEL, type Mark } from '$lib/attention';
	import { ago } from '$lib/format';
	import { machines } from '$lib/machines.svelte';
	import { treeOrder } from '$lib/session/reduce';
	import type { SessionInfo } from '$lib/protocol';
	import * as Sidebar from '$lib/components/ui/sidebar';
	import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
	import * as Collapsible from '$lib/components/ui/collapsible';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import * as Alert from '$lib/components/ui/alert';
	import * as Field from '$lib/components/ui/field';
	import { Input } from '$lib/components/ui/input';
	import { Button } from '$lib/components/ui/button';
	import StateDot from './StateDot.svelte';
	import Sheet from './Sheet.svelte';
	import Tip from './Tip.svelte';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import Folder from '@lucide/svelte/icons/folder';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Pencil from '@lucide/svelte/icons/pencil';
	import GitFork from '@lucide/svelte/icons/git-fork';
	import Download from '@lucide/svelte/icons/download';
	import CircleStop from '@lucide/svelte/icons/circle-stop';
	import Monitor from '@lucide/svelte/icons/monitor';

	let {
		current = null,
		onnavigate
	}: {
		current?: string | null;
		onnavigate?: () => void;
	} = $props();
	onMount(() => sessions.watch());

	const groups = $derived(arrange(sessions.list));
	// The agents of the session on screen; the list itself only knows how many are at work.
	const team = $derived(
		ui.session && ui.session.id === current
			? treeOrder(ui.session.model.roster).filter((m) => m.id !== 'lead')
			: []
	);
	const agentAt = $derived((page.params.agent as string | undefined) ?? null);
	const agentsAt = $derived(team.filter((m) => m.state === 'running').length);

	// One rule decides what needs the reader (lib/attention.ts): the tag of a row, the Needs you page.
	const markFor = (s: SessionInfo): Mark | null =>
		markOf(s, {
			unread: sessions.unread.has(s.id),
			agents: ui.session?.id === s.id ? agentsAt : 0
		});
	/** The state dot that draws a mark. */
	const DOT: Record<Mark, string> = {
		error: 'failed',
		waiting: 'waiting for you',
		agents: 'sub-agents',
		running: 'working',
		unread: 'unread'
	};
	const dotOf = (s: SessionInfo) => {
		const m = markFor(s);
		return m ? DOT[m] : s.state;
	};
	const labelOf = (s: SessionInfo) => {
		const m = markFor(s);
		return m ? MARK_LABEL[m] : (STATE_LABEL[s.state] ?? s.state);
	};
	/** The words at the end of a row: what it asks for, else how old it is (a dot needs none). */
	const tagOf = (s: SessionInfo) => {
		const m = markFor(s);
		return s.state === 'lost'
			? 'Lost'
			: m === 'error'
				? 'Failed'
				: m === 'waiting'
					? 'Needs you'
					: m
						? ''
						: since(s.started);
	};
	// Beside the row where there is a page beside the sidebar; on a narrow screen the sidebar is a
	// sheet with no room at its side, and the tip goes under the row.
	const tipSide = $derived(viewport.wide ? 'right' : 'bottom');

	// A row has the height and corners of every sidebar button (--control, rounded-md), with a gap of
	// 1px; the ••• needs room beside the state where it is always shown (no hover: touch, or a window
	// narrower than md), and covers it where it is not.
	const rowClass =
		'gap-2 px-2.5 text-sidebar-foreground/85 group-has-data-[sidebar=menu-action]/menu-item:pr-2.5 max-md:group-has-data-[sidebar=menu-action]/menu-item:pr-8 pointer-coarse:group-has-data-[sidebar=menu-action]/menu-item:pr-8 data-active:font-normal';
	const tagClass = $derived(
		app.canControl
			? 'transition-opacity duration-(--duration-fast) md:pointer-fine:group-focus-within/menu-item:opacity-0 md:pointer-fine:group-hover/menu-item:opacity-0 md:pointer-fine:group-has-[[aria-expanded=true]]/menu-item:opacity-0'
			: ''
	);

	// What the row menu asked for and has to be confirmed or typed first.
	let ask = $state<{ kind: 'rename' | 'end'; s: SessionInfo } | null>(null);
	let name = $state('');
	let busy = $state(false);

	const fail = (e: unknown) => toasts.push(e instanceof Error ? e.message : String(e), 'error');
	/** The session on screen answers through its own connection; any other through a short one. */
	const open = (s: SessionInfo) => (ui.session?.id === s.id ? ui.session : null);

	async function fork(s: SessionInfo) {
		try {
			const here = open(s);
			if (here) await here.fork();
			else await oneShot(s.id, { type: 'fork_session', entry_id: null });
			toasts.push('Forked: this session now continues in a copy.', 'success');
			await sessions.refresh();
			onnavigate?.();
			await goto(`/s/${encodeURIComponent(s.id)}`);
		} catch (e) {
			fail(e);
		}
	}
	async function exportIt(s: SessionInfo) {
		try {
			const r = await (open(s)?.exportTo() ??
				oneShot<{ path: string }>(s.id, { type: 'export', format: null }));
			toasts.push(`Exported to ${r.path}`, 'success', 9000);
		} catch (e) {
			fail(e);
		}
	}
	async function confirm() {
		if (!ask) return;
		const { kind, s } = ask;
		busy = true;
		try {
			if (kind === 'rename') {
				const title = name.trim();
				if (!title) return;
				const here = open(s);
				if (here) await here.setName(title);
				else await oneShot(s.id, { type: 'set_name', name: title });
			} else {
				await oneShot(s.id, { type: 'stop', now: true });
				if (current === s.id) await goto('/');
			}
			ask = null;
			await sessions.refresh();
		} catch (e) {
			fail(e);
		} finally {
			busy = false;
		}
	}
</script>

{#snippet row(s: SessionInfo)}
	{@const here = current === s.id}
	<Sidebar.MenuItem data-session-row>
		<Tip
			text="{s.machine ? `${machines.name(s.machine)}: ` : ''}{homePath(s.cwd)} · {STATE_LABEL[
				s.state
			] ?? s.state}{s.mode ? ` · ${s.mode}` : ''} · {ago(s.started)}"
			side={tipSide}
		>
			{#snippet child({ props: tip })}
				<Sidebar.MenuButton isActive={here && !agentAt} {...tip} class={rowClass}>
					{#snippet child({ props })}
						<a
							{...props}
							href="/s/{encodeURIComponent(s.id)}"
							aria-current={here && !agentAt ? 'page' : undefined}
							onclick={onnavigate}
						>
							<span class="min-w-0 flex-1 truncate" data-row-text>{titleOf(s)}</span>
							{#if s.machine}
								<!-- The PC it works on: quieter than the title, and the first to give way. -->
								<span
									class="flex max-w-[45%] min-w-0 shrink items-center gap-1 text-xs text-label"
									data-row-machine
									><Monitor class="size-3 shrink-0" aria-hidden="true" /><span class="truncate"
										><span class="sr-only">on </span>{machines.name(s.machine)}</span
									></span
								>
							{/if}
							<StateDot state={dotOf(s)} tag={tagOf(s)} class={tagClass} />
							<span class="sr-only" data-row-status>{labelOf(s)}</span>
						</a>
					{/snippet}
				</Sidebar.MenuButton>
			{/snippet}
		</Tip>
		{#if app.canControl}
			<DropdownMenu.Root>
				<DropdownMenu.Trigger>
					{#snippet child({ props })}
						<Sidebar.MenuAction
							showOnHover
							{...props}
							aria-label="Actions for {titleOf(s)}"
							class="text-muted-foreground pointer-coarse:opacity-100"
						>
							<Ellipsis />
						</Sidebar.MenuAction>
					{/snippet}
				</DropdownMenu.Trigger>
				<DropdownMenu.Content side="bottom" align="start" class="min-w-44">
					<DropdownMenu.Item
						onSelect={() => {
							name = titleOf(s);
							ask = { kind: 'rename', s };
						}}><Pencil /> Rename</DropdownMenu.Item
					>
					<DropdownMenu.Item onSelect={() => void fork(s)}><GitFork /> Fork</DropdownMenu.Item>
					<DropdownMenu.Item onSelect={() => void exportIt(s)}
						><Download /> Export</DropdownMenu.Item
					>
					<DropdownMenu.Separator />
					<DropdownMenu.Item variant="destructive" onSelect={() => (ask = { kind: 'end', s })}
						><CircleStop /> End session</DropdownMenu.Item
					>
				</DropdownMenu.Content>
			</DropdownMenu.Root>
		{/if}
	</Sidebar.MenuItem>
	{#if here}
		{#each team as m (m.id)}
			<Sidebar.MenuItem data-agent-row>
				<Sidebar.MenuButton isActive={agentAt === m.id} class="{rowClass} pl-6.5">
					{#snippet child({ props })}
						<a
							{...props}
							href="/s/{encodeURIComponent(s.id)}/agents/{encodeURIComponent(m.id)}"
							aria-current={agentAt === m.id ? 'page' : undefined}
							onclick={onnavigate}
						>
							<span class="min-w-0 flex-1 truncate" data-row-text>{m.id}</span>
							<StateDot state={m.state} tag={m.state === 'queued' ? 'queued' : ''} />
							<span class="sr-only">{m.state}</span>
						</a>
					{/snippet}
				</Sidebar.MenuButton>
			</Sidebar.MenuItem>
		{/each}
	{/if}
{/snippet}

<nav aria-label="Sessions" class="flex flex-col gap-4 px-2 pt-2 pb-3" data-session-list>
	{#if !sessions.loaded}
		<Sidebar.Menu class="gap-px" aria-busy="true">
			{#each [0, 1, 2, 3] as i (i)}
				<Sidebar.MenuItem
					><Sidebar.MenuSkeleton
						class="h-(--control) px-2.5 pointer-coarse:max-md:h-(--control-touch)"
					/></Sidebar.MenuItem
				>
			{/each}
		</Sidebar.Menu>
	{:else if sessions.error}
		<Alert.Root variant="destructive" role="alert">
			<Alert.Description>{sessions.error}</Alert.Description>
		</Alert.Root>
	{:else if sessions.list.length === 0}
		<!-- Words only: New chat and Resume a session are right above, and a second button of the same
		     name would be the one a reader (or a test) finds first. -->
		<div class="flex flex-col gap-1 px-2.5 py-2" data-sessions-empty>
			<p class="font-semibold">No sessions yet</p>
			<p class="text-muted-foreground">
				Start a new chat{resume.available ? ', or resume one you began in the terminal' : ''}, and
				it shows up here.
			</p>
		</div>
	{:else}
		{#each groups as g, i (g.cwd)}
			{@const folded = !!ui.folded[g.cwd]}
			<Collapsible.Root open={!folded} onOpenChange={() => ui.toggleFolder(g.cwd)}>
				<section class="flex flex-col gap-px" aria-labelledby="sl-folder-{i}">
					<Tip text={homePath(g.cwd)} side={tipSide}>
						{#snippet child({ props: tip })}
							<Collapsible.Trigger {...tip}>
								{#snippet child({ props })}
									<button
										{...props}
										type="button"
										class="group/folder flex h-6 w-full min-w-0 items-center gap-2 rounded-md px-2.5 text-left text-(length:--text-label) text-label outline-hidden hover:text-sidebar-foreground focus-visible:ring-2 focus-visible:ring-sidebar-ring pointer-coarse:h-8 pointer-coarse:max-md:h-(--control-touch)"
										data-folder
									>
										<Folder class="size-3.5 shrink-0" aria-hidden="true" />
										<span id="sl-folder-{i}" class="min-w-0 flex-1 truncate">{g.name}</span>
										{#if folded}<span class="num shrink-0" aria-label="{g.sessions.length} sessions"
												>{g.sessions.length}</span
											>{/if}
										<ChevronRight
											class="size-3.5 shrink-0 transition-[transform,opacity] duration-(--duration-base) ease-(--ease-out) {folded
												? ''
												: 'rotate-90 opacity-0 group-hover/folder:opacity-100 group-focus-visible/folder:opacity-100'}"
											aria-hidden="true"
										/>
									</button>
								{/snippet}
							</Collapsible.Trigger>
						{/snippet}
					</Tip>
					<Collapsible.Content>
						<Sidebar.Menu class="gap-px">
							{#each g.sessions as s (s.id)}{@render row(s)}{/each}
						</Sidebar.Menu>
					</Collapsible.Content>
				</section>
			</Collapsible.Root>
		{/each}
	{/if}
</nav>

<Sheet
	open={ask?.kind === 'rename'}
	title="Rename session"
	onclose={() => (ask = null)}
	class="sm:max-w-md"
>
	<form
		id="rename-session"
		onsubmit={(e) => {
			e.preventDefault();
			void confirm();
		}}
	>
		<Field.Field>
			<Field.Label for="rename-session-name">Name</Field.Label>
			<Input
				id="rename-session-name"
				bind:value={name}
				maxlength={120}
				autocomplete="off"
				autofocus
			/>
		</Field.Field>
	</form>
	{#snippet footer()}
		<Button variant="outline" onclick={() => (ask = null)}>Cancel</Button>
		<Button type="submit" form="rename-session" disabled={busy || !name.trim()}>Rename</Button>
	{/snippet}
</Sheet>

<AlertDialog.Root open={ask?.kind === 'end'} onOpenChange={(v) => !v && (ask = null)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>End this session?</AlertDialog.Title>
			<AlertDialog.Description>
				<span class="font-medium text-foreground">{ask ? titleOf(ask.s) : ''}</span> stops now and leaves
				the list. Its conversation stays on the computer and can be resumed from the terminal.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" disabled={busy} onclick={confirm}>End session</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
