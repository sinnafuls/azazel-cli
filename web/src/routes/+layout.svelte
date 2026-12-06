<script lang="ts">
	// The frame of the app, as sin-api's admin shell: Sidebar.Provider, the sidebar (a rail of icons
	// when folded, a sheet on a phone) and the inset with the page; and what floats over it
	// (settings, search, pairing, toasts).
	import '../app.css';
	import { onMount, type Snippet } from 'svelte';
	import { navigating, page } from '$app/state';
	import { goto } from '$app/navigation';
	import { loginUrl } from '$lib/login';
	import { loadBar } from '$lib/load-bar.svelte';
	import { app } from '$lib/app.svelte';
	import { registerWorker } from '$lib/push';
	import { ui } from '$lib/ui.svelte';
	import { viewport } from '$lib/media.svelte';
	import { watchKeyboard } from '$lib/keyboard.svelte';
	import { version } from '$app/environment';
	import { isStaleChunk, reloadHeld, reloadIfBuildChanged, reloadOnce } from '$lib/recover';
	import ErrorFallback from '$lib/components/ErrorFallback.svelte';
	import { aboveToasts, toastArea } from '$lib/toast-area.svelte';
	import { newChat } from '$lib/newchat.svelte';
	import { isMac, layerOpen } from '$lib/shortcuts';
	import { ACTIONS, dispatch } from '$lib/actions';
	import { makeCtx } from '$lib/actionctx.svelte';
	import { keys } from '$lib/keys.svelte';
	import Brand from '$lib/components/Brand.svelte';
	import AppSidebar from '$lib/components/Sidebar.svelte';
	import * as Sidebar from '$lib/components/ui/sidebar';
	import { Spinner } from '$lib/components/ui/spinner';
	import PairDevice from '$lib/components/PairDevice.svelte';
	import NewChat from '$lib/components/NewChat.svelte';
	import ResumePicker from '$lib/components/ResumePicker.svelte';
	import { resume } from '$lib/resume.svelte';
	import InstallSheet from '$lib/components/InstallSheet.svelte';
	import Welcome from '$lib/components/Welcome.svelte';
	import { Toaster } from '$lib/components/ui/sonner';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';

	import { tabs } from '$lib/tabs.svelte';

	let { children }: { children: Snippet } = $props();
	let mac = false;
	// From 769 to 1100px a pane open beside the chat leaves the sidebar its rail of icons.
	const squeezed = $derived(
		viewport.beside && !viewport.roomy && ui.pane !== null && !!page.params.id
	);

	onMount(() => {
		mac = isMac(navigator.platform);
		app.applyTheme();
		void registerWorker();
		app.guard();
		ui.init();
		viewport.init();
		const stopKeyboard = watchKeyboard();
		void app.init();
		tabs.start();
		const stopAuth = tabs.watchAuth((s) =>
			s === 'out' ? app.otherTabSignedOut() : app.otherTabSignedIn()
		);
		// A tab left open across an upgrade asks for files that are gone: load the page again, once.
		// Only when the server serves another build and a reload may be tried; otherwise the import is
		// left to reject (no preventDefault), and the fallback says so.
		// A navigation that failed is repeated as a page load of its target; reloading the current
		// address would land the user on the page they were leaving.
		const again = () =>
			void reloadIfBuildChanged(version, {
				reload: () => {
					const to = navigating.to?.url;
					if (to) location.assign(to.href);
					else location.reload();
				}
			});
		const stale = again;
		const rejected = (e: PromiseRejectionEvent) => {
			if (isStaleChunk(e.reason)) again();
		};
		addEventListener('vite:preloadError', stale);
		addEventListener('unhandledrejection', rejected);
		const onHash = () => {
			if (location.hash.startsWith('#pair=')) void app.init();
		};
		addEventListener('hashchange', onHash);
		return () => {
			stopAuth();
			tabs.stop();
			removeEventListener('hashchange', onHash);
			removeEventListener('vite:preloadError', stale);
			removeEventListener('unhandledrejection', rejected);
			stopKeyboard();
		};
	});

	// The server came back as another version: reload once nobody is writing a message or answering
	// a request (the draft is kept either way, but a sheet that vanishes under a tap is no way to find out).
	$effect(() => {
		if (app.reloadWanted && !reloadHeld(ui.composing, ui.session?.model.requests.length ?? 0))
			reloadOnce();
	});

	// Signed out on any page but the sign-in page (Back after signing out): go there, or the page would
	// say "Connecting…" for good.
	$effect(() => {
		if (app.auth === 'login' && page.url.pathname !== '/login')
			void goto(loginUrl(page.url.pathname + page.url.search), { replaceState: true }).catch(
				() => {}
			);
	});

	let searchSeen = $state(false);
	let settingsSeen = $state(false);
	$effect(() => {
		if (ui.search) searchSeen = true;
		if (ui.settings !== null) settingsSeen = true;
	});

	$effect(() => loadBar.set(navigating.to !== null));
	// Signing in does not remount this layout, so the bindings are read whenever the device is in.
	$effect(() => {
		if (app.auth === 'ok') void keys.load();
	});

	function onkeydown(e: KeyboardEvent) {
		if (app.auth !== 'ok' || e.defaultPrevented || e.isComposing || e.repeat) return;
		const a = dispatch(e, mac, ACTIONS, keys.map, makeCtx());
		if (!a) return;
		const modal = layerOpen();
		// Escape belongs first to whatever is open: a menu, a dialog, the `/` list, a pane that lies
		// over the chat (the session's layout closes that one).
		if (a.id === 'stop' && (modal || document.querySelector('[data-pane-cover]'))) return;
		// Find is the transcript's own: it decides whether the browser's find stays.
		if (a.id === 'find') return;
		// The palette closes itself; any other action waits while another dialog is open. Saving does
		// not: on a phone the Code viewer is itself in a sheet, which is a dialog.
		if (
			modal &&
			a.id !== 'palette' &&
			a.id !== 'stop' &&
			a.id !== 'save-file' &&
			!a.id.startsWith('settings')
		)
			return;
		e.preventDefault();
		a.run(makeCtx());
	}
	// The message search loads the first time it is asked for.
	let messagesSeen = $state(false);
	$effect(() => {
		if (ui.messages) messagesSeen = true;
	});
</script>

<svelte:head><title>azazel</title></svelte:head>
<svelte:window {onkeydown} />

<svelte:boundary
	onerror={(e) => {
		console.error(e);
		if (isStaleChunk(e)) void reloadIfBuildChanged(version);
	}}
>
	{#if loadBar.visible}
		<div
			class="pointer-events-none fixed inset-x-0 top-(--notch) z-50 h-0.5 overflow-hidden"
			role="progressbar"
			aria-label="Loading"
			data-load-bar
		>
			<div class="load-bar h-full w-full bg-primary"></div>
		</div>
	{/if}
	{#if page.url.pathname === '/login'}
		{@render children()}
	{:else if app.auth === 'ok'}
		<Sidebar.Provider
			open={!ui.collapsed && !squeezed}
			onOpenChange={(open) => {
				// Brought back from the rail a pane folded it to, the sidebar takes the pane's room.
				if (open && squeezed) ui.openPane(null);
				ui.setCollapsed(!open);
			}}
			class="h-[calc(var(--shell-h)-var(--keyboard-inset,0px))] min-h-0"
		>
			<AppSidebar />
			<Sidebar.Inset
				class="h-[calc(var(--shell-h)-var(--keyboard-inset,0px))] min-w-0 overflow-hidden"
			>
				{#if app.fullAccess}
					<div
						class="flex shrink-0 items-center justify-center gap-2 border-b bg-destructive/10 px-4 py-1.5 pt-[max(0.375rem,var(--notch))] text-center text-xs font-medium"
						role="note"
						aria-label="Full access warning"
						data-full-access
						{@attach aboveToasts}
					>
						<ShieldAlert class="size-4 shrink-0 text-destructive" />
						<span>Full access: this browser can do anything on this computer</span>
					</div>
				{/if}
				{#if app.me?.update}
					<div
						class="flex shrink-0 items-center justify-center gap-2 border-b bg-muted/50 px-4 py-1 text-center text-xs text-muted-foreground"
						role="note"
						data-update-notice
					>
						Azazel {app.me.update.latest} is out.
						{app.me.update.container
							? 'Pull the new image and start it again.'
							: 'Run `azazel update` on the server.'}
					</div>
				{/if}
				<div class="flex min-h-0 min-w-0 flex-1 flex-col">
					{#key page.params.id}{@render children()}{/key}
				</div>
			</Sidebar.Inset>
		</Sidebar.Provider>

		<!-- Loaded when first opened: they are not needed to draw the page. -->
		{#if ui.search || searchSeen}{#await import('$lib/components/SearchPalette.svelte') then m}<m.default
				/>{/await}{/if}
		{#if messagesSeen}{#await import('$lib/components/MessageSearch.svelte') then m}<m.default
				/>{/await}{/if}
		{#if ui.settings !== null || settingsSeen}{#await import('$lib/components/settings/SettingsWindow.svelte') then m}<m.default
				/>{/await}{/if}
		<!-- Mounted when opened, so it stacks above a Settings window that was loaded later. -->
		{#if ui.pairing}<PairDevice open onclose={() => (ui.pairing = false)} />{/if}
		{#if newChat.available}<NewChat />{/if}
		{#if resume.available}<ResumePicker />{/if}
		<InstallSheet />
	{:else if app.auth === 'checking' || app.auth === 'pairing' || app.auth === 'login'}
		<div class="grid h-(--shell-h) place-items-center bg-background p-6">
			<div class="flex flex-col items-center gap-4 text-sm text-muted-foreground" role="status">
				<Brand size={32} word={false} />
				<span class="flex items-center gap-2"
					><Spinner />{app.auth === 'pairing' ? 'Pairing this device…' : 'Connecting…'}</span
				>
			</div>
		</div>
	{:else}
		<Welcome
			mode={app.auth === 'needs-link' ? 'needs-link' : 'error'}
			error={app.error}
			left={app.left}
			onretry={() => app.init()}
		/>
	{/if}

	<!-- At the top of the chat's column, under the banner and the header (src/lib/toast-area.svelte.ts):
     at the bottom right a toast lay on the composer's Send button, at the very top on the header. -->
	<Toaster
		position={viewport.wide ? 'top-right' : 'top-center'}
		offset={{ top: toastArea.top + 16, right: toastArea.right + 16 }}
		mobileOffset={{ top: toastArea.top + 16 }}
		closeButton
	/>

	{#snippet failed(error)}
		<ErrorFallback {error} />
	{/snippet}
</svelte:boundary>
