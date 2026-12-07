<script lang="ts">
	// One sub-agent: the bar of the session's agents, its transcript, and a box to message it.
	import { page } from '$app/state';
	import { getSession } from '$lib/context';
	import { app } from '$lib/app.svelte';
	import { rowsToItems, type Item } from '$lib/session/reduce';
	import type { Row } from '$lib/protocol';
	import { toasts } from '$lib/toasts.svelte';
	import { viewport } from '$lib/media.svelte';
	import AgentBar from '$lib/components/AgentBar.svelte';
	import Tip from '$lib/components/Tip.svelte';
	import Transcript from '$lib/components/Transcript.svelte';
	import * as InputGroup from '$lib/components/ui/input-group';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';

	const session = getSession();
	const agent = $derived(page.params.agent as string);
	const member = $derived(session.model.roster.find((m) => m.id === agent));
	const live = $derived(session.model.items.filter((i) => i.agent === agent));
	let history = $state.raw<Item[]>([]);
	let loaded = $state(false);
	let text = $state('');
	let sending = $state(false);

	// What happened before this page opened comes from the agent's transcript; what follows is live.
	$effect(() => {
		const a = agent;
		loaded = false;
		history = [];
		session
			.agentHistory(a)
			.then((rows: Row[]) => {
				if (a === agent) history = rowsToItems(rows, a, `ah-${a}-`);
			})
			.catch(() => {})
			.finally(() => (loaded = a === agent || loaded));
	});

	// A live run replays the same text the history already holds; show history first, then what is newer.
	const items = $derived.by(() => {
		if (!history.length) return live;
		const seen = new Set(
			history.filter((h) => h.kind === 'user').map((h) => (h as { text: string }).text)
		);
		return [...history, ...live.filter((i) => !(i.kind === 'user' && seen.has(i.text)))];
	});
	const busy = $derived(member?.state === 'running');

	async function send() {
		const msg = text.trim();
		if (!msg || sending) return;
		sending = true;
		try {
			await session.agentSend(agent, msg);
			text = '';
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		} finally {
			sending = false;
		}
	}
</script>

<AgentBar {session} current={agent} canControl={app.canControl} />

<Transcript
	{items}
	{busy}
	showAgent={false}
	empty={loaded ? 'This agent has not produced anything yet.' : 'Loading…'}
/>

{#if app.canControl}
	<!-- The same box as the lead's composer, on the same column. -->
	<form
		class="shrink-0 pt-1 pb-[max(0.75rem,var(--safe-bottom))] md:pb-4 [[data-keyboard]_&]:pb-3 max-md:[[data-typing]_&]:pb-3"
		onsubmit={(e) => (e.preventDefault(), send())}
	>
		<div class="mx-auto w-full max-w-[calc(var(--chat-measure)+3rem)] px-4 md:px-6">
			<InputGroup.Root class="min-h-14 rounded-[1.75rem] bg-card pr-1.5 pl-2.5 shadow-lift">
				<!-- Enter sends, as it did in the one-line field; Shift and Enter make a new line. -->
				<InputGroup.Textarea
					rows={1}
					placeholder="Message {agent} directly"
					aria-label="Message {agent}"
					enterkeyhint="send"
					class="scroll-thin max-h-50 min-h-0"
					bind:value={text}
					onkeydown={(e) => {
						if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
						e.preventDefault();
						void send();
					}}
				/>
				<InputGroup.Addon align="inline-end">
					<Tip
						type="submit"
						text="Send"
						variant="default"
						size={viewport.coarse && !viewport.wide ? 'icon-lg' : 'icon-sm'}
						class="shrink-0 bg-primary text-primary-foreground hover:bg-[color-mix(in_oklab,var(--primary),var(--foreground)_12%)]"
						aria-label="Send"
						disabled={sending || !text.trim()}><ArrowUp /></Tip
					>
				</InputGroup.Addon>
			</InputGroup.Root>
		</div>
	</form>
{/if}
