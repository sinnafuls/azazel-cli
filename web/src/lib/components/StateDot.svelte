<script lang="ts">
	// One mark for every state, so the same thing looks the same in the list, the header and the hub.
	// It fills the 16px box an icon fills, so a row with a mark and a row with an icon line up.
	// Only work in progress moves; the accent means "running", amber "needs you", red "failed".
	// With a `tag` it is the end of a session row: a 6px dot for work in progress and for unread,
	// else the tag itself (Needs you, Failed, the time) in the state's colour.
	import { cn } from '$lib/utils';
	let { state, tag, class: className }: { state: string; tag?: string; class?: string } = $props();
	const kind = $derived(
		state === 'working' || state === 'running'
			? 'working'
			: state === 'waiting for you' || state === 'waiting for approval'
				? 'waiting'
				: state === 'interrupted' || state === 'lost' || state === 'failed'
					? 'failed'
					: state === 'done'
						? 'done'
						: state === 'sub-agents'
							? 'agents'
							: state === 'unread'
								? 'unread'
								: state === 'queued'
									? 'queued'
									: 'idle'
	);
	const dotted = $derived(kind === 'working' || kind === 'agents' || kind === 'unread');
</script>

{#if tag !== undefined}
	<!-- At least 16px wide and right-aligned, so the ••• that takes its place on hover covers it. -->
	<span
		class={cn(
			'flex min-w-4 shrink-0 items-center justify-end text-xs whitespace-nowrap',
			kind === 'waiting'
				? 'font-semibold text-warning'
				: kind === 'failed'
					? 'font-medium text-destructive'
					: 'font-normal text-label',
			className
		)}
		data-slot="state-dot"
		data-state={kind}
		aria-hidden="true"
	>
		{#if dotted}
			<span
				class="size-1.5 rounded-full bg-primary {kind === 'unread' ? 'ring-2 ring-primary/30' : ''}"
			></span>
		{:else}{tag}{/if}
	</span>
{:else}
	<span
		class={cn('relative grid size-4 shrink-0 place-items-center', className)}
		data-slot="state-dot"
		data-state={kind}
		aria-hidden="true"
	>
		{#if kind === 'working'}
			<span class="absolute size-2 animate-ping rounded-full bg-primary opacity-60"></span>
			<span class="size-2 rounded-full bg-primary"></span>
		{:else if kind === 'waiting'}
			<span class="size-2 rounded-full bg-warning ring-2 ring-warning/30"></span>
		{:else if kind === 'failed'}
			<span class="size-2 rounded-full bg-destructive"></span>
		{:else if kind === 'done'}
			<span class="size-2 rounded-full bg-success"></span>
		{:else if kind === 'agents'}
			<span
				class="absolute size-3 animate-ping rounded-full border-[1.5px] border-primary opacity-60"
			></span>
			<span class="size-2 rounded-full bg-primary"></span>
		{:else if kind === 'unread'}
			<span class="size-2 rounded-full bg-primary ring-2 ring-primary/30"></span>
		{:else if kind === 'queued'}
			<span class="size-2 rounded-full border-[1.5px] border-muted-foreground"></span>
		{:else}
			<span class="size-2 rounded-full bg-muted-foreground/70"></span>
		{/if}
	</span>
{/if}
