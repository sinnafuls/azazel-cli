<script lang="ts">
	// The question before every working sub-agent of the session is stopped; the lead goes on.
	import type { Session } from '$lib/session/session.svelte';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import { Button } from '$lib/components/ui/button';
	import { toasts } from '$lib/toasts.svelte';

	let {
		session,
		count,
		open = $bindable(false)
	}: { session: Session; count: number; open?: boolean } = $props();

	async function stop() {
		try {
			await session.agentStop('all');
			toasts.push('Stopped all agents.', 'success');
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		} finally {
			open = false;
		}
	}
</script>

<AlertDialog.Root bind:open>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Stop {count} {count === 1 ? 'agent' : 'agents'}?</AlertDialog.Title>
			<AlertDialog.Description>
				They stop now, and so do the agents they started. What they did so far stays in their
				transcripts.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Keep</AlertDialog.Cancel>
			<Button variant="destructive" onclick={stop}>Stop all</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
