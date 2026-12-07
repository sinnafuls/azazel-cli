<script lang="ts">
	// What fills the context window: how full it is with one stacked bar and Compact, then a row
	// for each part.
	import { onMount } from 'svelte';
	import { app } from '$lib/app.svelte';
	import { ui } from '$lib/ui.svelte';
	import { hostRpc } from '$lib/host';
	import { toasts } from '$lib/toasts.svelte';
	import type { ContextReport } from '$lib/protocol';
	import { tokens } from '$lib/format';
	import { Loaded } from './load.svelte';
	import Unavailable from './Unavailable.svelte';
	import Section from './Section.svelte';
	import Row from './Row.svelte';
	import Note from './Note.svelte';
	import Tip from '$lib/components/Tip.svelte';
	import Shrink from '@lucide/svelte/icons/shrink';

	const report = new Loaded<ContextReport | null>(() =>
		hostRpc<ContextReport | null>({ type: 'get_context' })
	);
	onMount(() => void report.load());

	// The chart colours of the design system: its greys and the accent. `chart-5` is the colour of
	// an empty track (1.1:1 on a card), so no segment is drawn in it.
	const TONES = ['bg-chart-1', 'bg-chart-2', 'bg-chart-3', 'bg-chart-4'];

	const r = $derived(report.data);
	const used = $derived(r ? r.tokens : 0);
	const window = $derived(r?.window || 0);
	const pct = (n: number) => (window ? (n / window) * 100 : 0);
	const cats = $derived(
		(r?.categories ?? []).map((c, i) => ({
			...c,
			size: c.tokens,
			tone: TONES[i % TONES.length]
		}))
	);
	let compacting = $state(false);

	async function compact() {
		const s = ui.session;
		if (!s) return;
		compacting = true;
		try {
			await s.compact();
			toasts.push('Compacting the conversation.', 'info', 2500);
			setTimeout(() => void report.load(true), 1200);
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		} finally {
			compacting = false;
		}
	}
	const FIGURE = 'num shrink-0 font-mono text-(length:--text-label)';
</script>

{#if report.state !== 'ready' || !r}
	<Section title="Window">
		{#if report.state === 'ready'}
			<Note data-context-empty>
				Nothing has been sent to the model yet. The breakdown appears after the first request.
			</Note>
		{:else}
			<Unavailable of={report} what="the context report" />
		{/if}
	</Section>
{:else}
	<Section
		title="Window"
		foot={ui.session?.busy && app.canControl ? 'Compact waits until the agent is done.' : undefined}
	>
		<Row
			label="{tokens(used)} of {tokens(window)} tokens"
			hint="{Math.round(pct(used))}% used · {r.model ?? 'no model yet'}{r.reported
				? ''
				: ' · estimated'}"
			data-context-used
		>
			{#snippet extra()}
				<!-- No stock component is a stacked bar (Progress has one value): the track of a
				     Progress, with one segment per part in the chart colours. -->
				<div
					class="mt-1.5 mb-1 flex h-1 gap-0.5 overflow-hidden rounded-full bg-muted"
					role="img"
					aria-label="Context: {Math.round(pct(used))}% used. {cats
						.map((c) => `${c.label} ${tokens(c.size)}`)
						.join(', ')}"
					data-context-bar
				>
					{#each cats as c (c.kind + c.name)}
						<span
							class="h-full min-w-0.5 {c.tone}"
							style="width: {pct(c.size)}%"
							title="{c.label}: {tokens(c.size)}"
						></span>
					{/each}
				</div>
			{/snippet}
			{#if ui.session && app.canControl}
				<Tip
					text="Summarise the conversation"
					variant="outline"
					size="sm"
					class="shrink-0"
					disabled={compacting || ui.session.busy}
					onclick={compact}><Shrink /> Compact</Tip
				>
			{/if}
		</Row>
	</Section>

	<Section title="What fills it">
		{#each cats as c (c.kind + c.name)}
			<Row label={c.label} hint="{c.items} {c.items === 1 ? 'item' : 'items'}">
				{#snippet lead()}
					<span class="size-2 shrink-0 rounded-full {c.tone}" aria-hidden="true"></span>
				{/snippet}
				<span class="{FIGURE} text-secondary-foreground"
					>{r?.reported ? '' : '~'}{tokens(c.size)}</span
				>
				<span class="{FIGURE} w-12 text-right text-muted-foreground">{pct(c.size).toFixed(1)}%</span
				>
			</Row>
		{/each}
		<Row label="Free">
			{#snippet lead()}
				<span class="size-2 shrink-0 rounded-full bg-muted ring-1 ring-input" aria-hidden="true"
				></span>
			{/snippet}
			<span class="{FIGURE} text-muted-foreground">{tokens(Math.max(window - used, 0))}</span>
			<span class="{FIGURE} w-12 text-right text-muted-foreground"
				>{Math.max(100 - pct(used), 0).toFixed(1)}%</span
			>
		</Row>
	</Section>
{/if}
