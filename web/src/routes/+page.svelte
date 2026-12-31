<script lang="ts">
	// No session is open. Beside the sidebar: a quiet start (the sessions are in the sidebar). Where
	// the sidebar is a drawer (768px and below): the list is the page, under a bar that opens it.
	import SessionList from '$lib/components/SessionList.svelte';
	import Brand from '$lib/components/Brand.svelte';
	import SidebarToggle from '$lib/components/SidebarToggle.svelte';
	import * as Empty from '$lib/components/ui/empty';
	import { Button } from '$lib/components/ui/button';
	import { ui } from '$lib/ui.svelte';
	import { viewport } from '$lib/media.svelte';
	import { aboveToasts } from '$lib/toast-area.svelte';
	import { sessions } from '$lib/sessions.svelte';
	import { inbox } from '$lib/attention';
	import { newChat } from '$lib/newchat.svelte';
	import { app } from '$lib/app.svelte';
	import { api } from '$lib/api';
	import { onMount } from 'svelte';
	import SquarePen from '@lucide/svelte/icons/square-pen';
	import QrCode from '@lucide/svelte/icons/qr-code';

	// No socket is open here to announce the host's version, so ask when the list is shown again; the
	// layout reloads on a different one, held like the session page.
	onMount(() => {
		const check = () => {
			if (document.visibilityState === 'visible')
				void api.me().then(
					(me) => app.seenVersion(me.version),
					() => {}
				);
		};
		check();
		document.addEventListener('visibilitychange', check);
		addEventListener('online', check);
		addEventListener('focus', check);
		return () => {
			document.removeEventListener('visibilitychange', check);
			removeEventListener('online', check);
			removeEventListener('focus', check);
		};
	});

	const waiting = $derived(inbox(sessions.list, sessions.unread).length);
	const summary = $derived(
		!sessions.loaded
			? 'Looking for sessions…'
			: sessions.list.length === 0
				? 'On this computer'
				: `${sessions.list.length} on this computer${waiting ? `, ${waiting} need${waiting === 1 ? 's' : ''} you` : ''}`
	);
</script>

{#if !viewport.beside}
	<div class="flex min-h-0 flex-1 flex-col">
		<header
			class="flex h-[calc(3.5rem+var(--safe-top))] shrink-0 items-center gap-2 border-b px-4 pt-(--safe-top)"
			{@attach aboveToasts}
		>
			<SidebarToggle />
			<span class="mr-auto"><Brand /></span>
			{#if newChat.available}
				<Button variant="ghost" size="icon-sm" aria-label="New chat" onclick={() => newChat.show()}
					><SquarePen /></Button
				>
			{/if}
		</header>
		<div
			class="scroll-thin min-h-0 flex-1 overflow-y-auto overscroll-contain pb-[max(1rem,var(--safe-bottom))]"
		>
			<div class="px-4 pt-6 pb-2">
				<h1 class="text-2xl font-semibold tracking-tight">Sessions</h1>
				<p class="mt-1 text-sm text-muted-foreground">{summary}</p>
			</div>
			<div class="px-2"><SessionList /></div>
		</div>
	</div>
{:else}
	<div class="relative flex min-h-0 flex-1 overflow-y-auto p-8">
		<SidebarToggle class="absolute top-2.5 left-2.5" />
		<Empty.Root>
			<Empty.Header>
				<Empty.Media><Brand size={32} word={false} /></Empty.Media>
				<Empty.Title class="text-2xl font-semibold">
					{waiting
						? `${waiting} session${waiting === 1 ? ' needs' : 's need'} you`
						: sessions.list.length
							? 'Pick up where an agent is'
							: 'What should azazel do?'}
				</Empty.Title>
				<Empty.Description>
					{sessions.list.length
						? 'Choose a session in the sidebar to follow it live. Those waiting for an answer are listed first.'
						: 'Start a chat in a folder of this computer. It keeps running when you close the browser.'}
				</Empty.Description>
			</Empty.Header>
			<Empty.Content class="flex-row flex-wrap justify-center">
				{#if newChat.available}
					<Button onclick={() => newChat.show()}><SquarePen /> New chat</Button>
				{/if}
				{#if !app.accounts && app.canControl}
					<Button variant="outline" onclick={() => (ui.pairing = true)}
						><QrCode /> Open on your phone</Button
					>
				{/if}
			</Empty.Content>
		</Empty.Root>
	</div>
{/if}
