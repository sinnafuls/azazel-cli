<script lang="ts">
	// Needs you: one card per session that waits on the reader, most urgent first, saying what it is
	// stopped on and offering what can be decided without opening it (Deny, Approve plan). Everything
	// else opens the session, where the full approval or question is.
	import { onMount } from 'svelte';
	import { sessions } from '$lib/sessions.svelte';
	import { inbox, type Attention } from '$lib/attention';
	import { since, titleOf } from '$lib/sidebar';
	import { basename } from '$lib/format';
	import { summarize, toolKind } from '$lib/tools';
	import { viewport } from '$lib/media.svelte';
	import { app } from '$lib/app.svelte';
	import { aboveToasts } from '$lib/toast-area.svelte';
	import { toasts } from '$lib/toasts.svelte';
	import { oneShot } from '$lib/rpc/oneshot';
	import { peekRequests, type Waiting } from '$lib/rpc/peek';
	import SidebarToggle from '$lib/components/SidebarToggle.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Skeleton } from '$lib/components/ui/skeleton';
	import * as Alert from '$lib/components/ui/alert';
	import * as Empty from '$lib/components/ui/empty';
	import Inbox from '@lucide/svelte/icons/inbox';

	onMount(() => sessions.watch());

	const items = $derived(inbox(sessions.list, sessions.unread));
	const count = $derived(items.length);
	const summary = $derived(
		`${count === 1 ? 'One session waits' : `${count} sessions wait`} for you: on an approval, a question or a plan, or with a run that failed or finished while you were away.`
	);

	// What each waiting session is stopped on, read once while it waits; read again when it waits anew.
	let asked = $state<Record<string, Waiting[]>>({});
	// Not state: the effect below writes it, and must not run again because it did.
	const peeked: Record<string, true> = {};
	const waitingIds = $derived(items.filter((a) => a.mark === 'waiting').map((a) => a.session.id));
	$effect(() => {
		const ids = waitingIds;
		for (const id of ids)
			if (!peeked[id]) {
				peeked[id] = true;
				void peekRequests(id).then((r) => {
					if (peeked[id]) asked[id] = r;
				});
			}
		for (const id of Object.keys(peeked))
			if (!ids.includes(id)) {
				delete peeked[id];
				delete asked[id];
			}
	});

	let busy = $state<string | null>(null);
	async function decide(a: Attention, f: Waiting, how: 'deny' | 'approve-plan') {
		busy = f.request_id;
		try {
			await oneShot(
				a.session.id,
				how === 'deny'
					? { type: 'approval_response', request_id: f.request_id, decision: 'deny' }
					: { type: 'ui_response', request_id: f.request_id, value: true }
			);
			asked[a.session.id] = (asked[a.session.id] ?? []).filter(
				(r) => r.request_id !== f.request_id
			);
			toasts.push(how === 'deny' ? 'Denied.' : 'Plan approved.', 'success');
			await sessions.refresh();
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		} finally {
			busy = null;
		}
	}

	/** The words of a request, as short as the card can hold them. */
	function said(f: Waiting): { verb?: string; code?: string; text?: string } {
		if (f.type === 'approval_request') {
			const what = summarize(f.tool, f.input);
			const kind = toolKind(f.tool);
			if (kind === 'command') return { verb: 'Wants to run', code: what || f.tool };
			if (kind === 'edit' || kind === 'create')
				return { verb: 'Wants to change', code: what || f.tool };
			return { verb: `Wants to use ${f.tool}`, code: what || undefined };
		}
		switch (f.kind) {
			case 'plan': {
				const steps = (String(f.plan).match(/^\d+[.)]\s/gm) ?? []).length;
				return {
					text: `Plan ready${steps ? `, ${steps} step${steps === 1 ? '' : 's'}` : ''}. Nothing changes until you approve it.`
				};
			}
			case 'form':
				return {
					text: f.questions.length
						? `Question 1 of ${f.questions.length}: ${f.questions[0].question}`
						: 'A form to fill in.'
				};
			case 'ask':
				return { text: f.question };
			case 'secrets':
				return { text: `Credentials: ${f.purpose}` };
			case 'confirm':
			case 'select':
			case 'input':
				return { text: f.prompt };
			default:
				return { text: 'Waiting for an answer.' };
		}
	}
	const openLabel = (f: Waiting | undefined) =>
		!f
			? 'Open the session'
			: f.type === 'approval_request'
				? 'Open to decide'
				: f.kind === 'plan'
					? 'Open the plan'
					: 'Open to answer';
	const button = $derived(viewport.coarse ? 'lg' : 'default');
</script>

<svelte:head><title>{count ? `(${count}) ` : ''}Needs you · azazel</title></svelte:head>

<div class="flex min-h-0 flex-1 flex-col" data-inbox>
	<header
		class="flex h-[calc(var(--header-height)+var(--safe-top))] shrink-0 items-center gap-1 px-2.5 pt-(--safe-top) max-md:px-1.5"
		{@attach aboveToasts}
	>
		<SidebarToggle />
		{#if !viewport.beside}
			<h1 class="min-w-0 flex-1 truncate pl-1 text-title font-semibold">Needs you</h1>
			{#if count}
				<span
					class="num mr-3 grid h-5.5 min-w-5.5 place-items-center rounded-full bg-warning px-1.75 text-xs font-semibold text-background"
					aria-label="{count} waiting">{count}</span
				>
			{/if}
		{/if}
	</header>
	<div
		class="scroll-thin min-h-0 flex-1 overflow-y-auto overscroll-contain px-6 pt-5 pb-8 max-md:px-3 max-md:pt-2 max-md:pb-[max(1.25rem,var(--safe-bottom))]"
	>
		<div class="mx-auto flex w-full max-w-180 flex-col gap-5">
			{#if viewport.beside}
				<div class="flex flex-col gap-1">
					<h1 class="text-page font-semibold">Needs you</h1>
					{#if sessions.loaded && count}<p class="text-muted-foreground">{summary}</p>{/if}
				</div>
			{/if}

			{#if !sessions.loaded}
				<div class="flex flex-col gap-2" aria-busy="true" aria-label="Looking for sessions">
					{#each [0, 1] as i (i)}<Skeleton class="h-32 rounded-xl" />{/each}
				</div>
			{:else if sessions.error}
				<Alert.Root variant="destructive" role="alert">
					<Alert.Description>{sessions.error}</Alert.Description>
				</Alert.Root>
			{:else if count === 0}
				<Empty.Root class="min-h-50 rounded-xl border border-solid bg-sidebar p-6">
					<Empty.Header>
						<Empty.Media variant="icon"><Inbox /></Empty.Media>
						<Empty.Title>Nothing needs you</Empty.Title>
						<Empty.Description>
							A session that stops on an approval, a question or a plan shows up here, and so does a
							run that failed or finished while you were away.
						</Empty.Description>
					</Empty.Header>
				</Empty.Root>
			{:else}
				<ul class="flex flex-col gap-2" aria-label="Sessions that need you">
					{#each items as a (a.session.id)}
						{@const s = a.session}
						{@const requests = asked[s.id]}
						{@const f = requests?.[0]}
						{@const words = f ? said(f) : null}
						{@const danger = f?.type === 'approval_request' && f.destructive === true}
						<li
							class="flex flex-col gap-2.5 rounded-xl border bg-card p-3.5 {danger
								? 'border-destructive/45'
								: ''}"
							data-inbox-item
							data-mark={a.mark}
						>
							<div class="flex min-w-0 items-baseline gap-2">
								<h2 class="min-w-0 flex-1 truncate font-semibold">{titleOf(s)}</h2>
								<span class="shrink-0 text-(length:--text-label) text-muted-foreground"
									>{basename(s.cwd)} · {since(s.started)}</span
								>
							</div>
							{#if a.mark === 'error'}
								<div class="flex flex-wrap items-center gap-2 text-sidebar-foreground/85">
									<Badge variant="destructive" class="rounded-md">Failed</Badge>
									<span class="min-w-0 break-words"
										>{s.error ?? 'The last run stopped before it finished.'}</span
									>
								</div>
							{:else if a.mark === 'unread'}
								<p class="text-sidebar-foreground/85">Finished while you were away.</p>
							{:else if requests === undefined}
								<Skeleton class="h-5 w-2/3" aria-label="Reading what it waits for" />
							{:else if !words}
								<p class="text-sidebar-foreground/85">Waiting for an answer.</p>
							{:else if words.verb}
								<div class="flex flex-wrap items-center gap-2 text-sidebar-foreground/85">
									<span>{words.verb}</span>
									{#if words.code}<code
											class="max-w-full truncate rounded-[5px] bg-sunken px-1.5 py-px font-mono text-xs"
											>{words.code}</code
										>{/if}
									{#if danger}<Badge variant="destructive" class="rounded-md">Destroys work</Badge
										>{/if}
								</div>
							{:else}
								<p class="line-clamp-3 text-sidebar-foreground/85">{words.text}</p>
							{/if}
							{#if requests && requests.length > 1}
								<p class="text-(length:--text-label) text-muted-foreground">
									{requests.length - 1} more after this one
								</p>
							{/if}
							<div class="flex gap-1.5 pointer-coarse:flex-col">
								<Button size={button} href="/s/{encodeURIComponent(s.id)}"
									>{a.mark === 'waiting' ? openLabel(f) : 'Open the session'}</Button
								>
								{#if app.canControl && f?.type === 'approval_request'}
									<Button
										size={button}
										variant="outline"
										disabled={busy !== null}
										onclick={() => decide(a, f, 'deny')}>Deny</Button
									>
								{:else if app.canControl && f?.type === 'ui_request' && f.kind === 'plan'}
									<Button
										size={button}
										variant="outline"
										disabled={busy !== null}
										onclick={() => decide(a, f, 'approve-plan')}>Approve plan</Button
									>
								{/if}
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		</div>
	</div>
</div>
