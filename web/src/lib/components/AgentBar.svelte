<script lang="ts">
	// The agents of the session as a row of chips: the lead first, then every agent it started. A
	// chip opens that agent's chat; the one being read is marked. Chips wrap to a second line rather
	// than scroll sideways, and a long name ends in an ellipsis.
	import type { Session } from '$lib/session/session.svelte';
	import AgentStopAllDialog from './AgentStopAllDialog.svelte';
	import AgentStopDialog from './AgentStopDialog.svelte';
	import StateDot from './StateDot.svelte';
	import { Button } from '$lib/components/ui/button';
	import { duration } from '$lib/format';
	import { viewport } from '$lib/media.svelte';
	import { liveAgents, treeOrder } from '$lib/session/reduce';
	import { onMount } from 'svelte';

	let { session, current, canControl }: { session: Session; current: string; canControl: boolean } =
		$props();

	const members = $derived(treeOrder(session.model.roster));
	const member = $derived(members.find((m) => m.id === current));
	let confirming = $state<string | null>(null);
	const live = $derived(liveAgents(members).length);
	let confirmingAll = $state(false);

	let now = $state(Date.now());
	onMount(() => {
		const t = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(t);
	});
	// What stands after a name: the time of an agent at work, the state of one that waits.
	const note = (m: (typeof members)[number]) => {
		if (m.id === 'lead') return '';
		if (m.state !== 'running') return m.state === 'done' ? '' : m.state;
		const ms = m.elapsed_ms + Math.max(0, now - session.model.rosterAt);
		return ms >= 1000 ? duration(ms) : '';
	};
	const stoppable = $derived(
		current !== 'lead' &&
			(member?.state === 'running' ||
				member?.state === 'queued' ||
				member?.state === 'waiting for approval')
	);
	const href = (id: string) =>
		id === 'lead'
			? `/s/${encodeURIComponent(session.id)}`
			: `/s/${encodeURIComponent(session.id)}/agents/${encodeURIComponent(id)}`;
	const touch = $derived(viewport.coarse && !viewport.wide);
</script>

<div class="shrink-0 px-3 pb-2" data-agent-bar>
	<div class="flex items-start gap-1.5">
		<nav aria-label="Agents in this session" class="flex min-w-0 flex-1 flex-wrap gap-1.5">
			{#each members as m (m.id)}
				<Button
					variant="outline"
					size={touch ? 'lg' : 'sm'}
					href={href(m.id)}
					aria-current={m.id === current ? 'page' : undefined}
					class="max-w-full min-w-0 gap-2 px-3 font-medium text-muted-foreground aria-[current=page]:bg-selected aria-[current=page]:text-foreground"
					data-agent-chip={m.id}
				>
					<StateDot state={m.state} class="size-2" />
					<span class="truncate {touch ? 'max-w-40' : 'max-w-56'}"
						>{m.id === 'lead' ? 'Lead' : m.id}</span
					>
					<!-- A phone has no room for it: the mark says the state, the line below the rest. -->
					{#if note(m) && !touch}
						<span class="num shrink-0 text-xs font-normal text-muted-foreground">{note(m)}</span>
					{/if}
				</Button>
			{/each}
		</nav>
		{#if canControl}
			<Button
				variant="outline"
				size={touch ? 'lg' : 'sm'}
				class="shrink-0 px-3"
				disabled={live === 0}
				onclick={() => (confirmingAll = true)}>Stop all</Button
			>
		{/if}
		{#if canControl && stoppable}
			<Button
				variant="outline"
				size={touch ? 'lg' : 'sm'}
				class="shrink-0 px-3"
				aria-label="Stop {current}"
				onclick={() => (confirming = current)}>Stop</Button
			>
		{/if}
	</div>
	{#if current !== 'lead'}
		<p class="mt-1.5 truncate px-1 text-xs text-muted-foreground" data-agent-state>
			{member?.state ?? 'gone'}{member?.activity ? ` · ${member.activity}` : ''}
		</p>
	{/if}
</div>

<AgentStopDialog {session} bind:id={confirming} />
<AgentStopAllDialog {session} count={live} bind:open={confirmingAll} />
