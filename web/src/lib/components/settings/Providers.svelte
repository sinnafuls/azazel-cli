<script lang="ts">
	// The model providers of the computer: which are signed in, and signing in or out from here.
	// A key goes to the computer and is never read back; a browser sign-in ends with a code or an
	// address pasted here. Both need a control device with full access.
	import { untrack } from 'svelte';
	import { app } from '$lib/app.svelte';
	import { ApiError, api, type ProviderRow } from '$lib/api';
	import { toasts } from '$lib/toasts.svelte';
	import Sheet from '$lib/components/Sheet.svelte';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Loaded } from './load.svelte';
	import {
		Turns,
		beginDevice,
		checkDevice,
		finishSignIn,
		saveKey,
		signOut,
		status,
		type DeviceSignIn,
		type SignIn
	} from './providers';
	import Unavailable from './Unavailable.svelte';
	import Section from './Section.svelte';
	import Row from './Row.svelte';
	import Note from './Note.svelte';
	import GitHub from './GitHub.svelte';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import Copy from '@lucide/svelte/icons/copy';

	const allowed = $derived(app.canControl && app.fullAccess);
	const rows = new Loaded<ProviderRow[]>(() => api.providers());
	// Without full access the server only refuses: it is not asked. Access can change while the
	// pane is open (a reload of /api/me), so the rows follow it.
	$effect(() => {
		if (allowed) untrack(() => void rows.load());
	});

	/** The provider the sheet is for; kept while the sheet closes, so its title does not change. */
	let target = $state<ProviderRow | null>(null);
	let open = $state(false);
	let key = $state('');
	let code = $state('');
	let begun = $state<SignIn | null>(null);
	let device = $state<DeviceSignIn | null>(null);
	let now = $state(Date.now());
	const left = $derived(device ? Math.max(0, Math.ceil((device.expires - now) / 1000)) : 0);
	const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
	// While a device code is shown the server polls the provider; the page asks it how that stands.
	$effect(() => {
		const d = device;
		if (!d) return;
		const tick = setInterval(() => (now = Date.now()), 1000);
		const poll = setInterval(async () => {
			const p = target;
			if (!p || p.id !== d.provider) return;
			// The code is dead at 0:00; the server answers for it only until then.
			if (Date.now() >= d.expires) {
				device = null;
				error = 'The code expired. Get a new one.';
				return;
			}
			const ticket = turns.ticket();
			let replaced = false;
			const r = await checkDevice(d).catch((e) => {
				replaced = e instanceof ApiError && e.status === 400;
				return null;
			});
			if (replaced && turns.current(ticket) && device === d) {
				device = null;
				error = 'This sign-in was replaced; get a new code.';
				return;
			}
			if (!r || r.status === 'pending' || !turns.current(ticket) || device !== d) return;
			if (r.status === 'done') {
				close();
				toasts.push(`${p.name}: signed in.`, 'success', 2500);
				void rows.load(true);
			} else {
				device = null;
				error =
					r.status === 'expired'
						? 'The code expired. Get a new one.'
						: (r.error ?? 'The sign-in failed.');
			}
		}, d.interval * 1000);
		return () => {
			clearInterval(tick);
			clearInterval(poll);
		};
	});
	async function copyCode(text: string) {
		try {
			await navigator.clipboard.writeText(text);
			toasts.push('Code copied.', 'success', 1500);
		} catch {
			toasts.push('Copy the code by hand.', 'error');
		}
	}
	let busy = $state(false);
	let error = $state('');
	let leaving = $state<ProviderRow | null>(null);

	const turns = new Turns();
	const said = (e: unknown) => (e instanceof Error ? e.message : String(e));
	function show(p: ProviderRow) {
		turns.start(p.id);
		target = p;
		key = code = error = '';
		begun = null;
		device = null;
		busy = false;
		open = true;
	}
	/** What was typed is forgotten with the sheet. */
	function close() {
		turns.start();
		open = false;
		key = code = error = '';
		begun = null;
		device = null;
		busy = false;
	}
	/**
	 * Sends what the sheet holds. An answer that comes back after the sheet closed or moved to
	 * another provider changes nothing in it: a success still says so and reloads the rows, a
	 * failure is said in a toast under the provider's name.
	 */
	async function run(p: ProviderRow, what: () => Promise<void>, done: string) {
		if (busy) return;
		const ticket = turns.ticket();
		busy = true;
		error = '';
		try {
			await what();
			if (turns.current(ticket)) close();
			toasts.push(done, 'success', 2500);
			void rows.load(true);
		} catch (e) {
			if (turns.current(ticket)) error = said(e);
			else toasts.push(`${p.name}: ${said(e)}`, 'error');
		} finally {
			// What was sent is not kept in the fields, whether or not it was taken.
			if (turns.current(ticket)) {
				key = code = '';
				busy = false;
			}
		}
	}
	const keep = (p: ProviderRow) =>
		run(p, () => saveKey(p.id, key), `${p.name}: the key is saved on the computer.`);
	const finish = (p: ProviderRow, s: SignIn) =>
		run(p, () => finishSignIn(s, code), `${p.name}: signed in.`);
	async function begin(p: ProviderRow, asDevice = false) {
		if (busy) return;
		const ticket = turns.ticket();
		busy = true;
		error = '';
		try {
			const s = await beginDevice(p.id, asDevice);
			if (turns.current(ticket) && s.provider === target?.id) {
				if ('code' in s) {
					device = s;
					now = Date.now();
				} else begun = s;
			}
		} catch (e) {
			if (turns.current(ticket)) error = said(e);
		} finally {
			if (turns.current(ticket)) busy = false;
		}
	}
	async function leave(p: ProviderRow) {
		leaving = null;
		try {
			await signOut(p.id);
			toasts.push(`${p.name}: signed out.`, 'success', 2500);
		} catch (e) {
			toasts.push(said(e), 'error');
		}
		void rows.load(true);
	}
</script>

<Section title="Providers" foot="Signing in from a remote page needs full access.">
	{#if !allowed}
		<Note data-unavailable>
			{app.canControl
				? 'Providers are set up at the computer (azazel login). This page can do it once full access is turned on there ([remote] full_access).'
				: 'Providers: not available from this device.'}
		</Note>
	{:else if rows.state !== 'ready'}
		<Unavailable of={rows} what="providers" />
	{:else}
		<ul aria-label="Providers">
			{#each rows.data ?? [] as p (p.id)}
				<li class="border-b last:border-b-0" data-provider={p.id}>
					<Row label={p.name} hint={status(p)} orientation="responsive" class="border-b-0">
						<div class="flex shrink-0 flex-wrap items-center gap-2">
							{#if p.signed_in}
								<Button
									variant="outline"
									size="sm"
									aria-label="Replace the key or sign-in of {p.name}"
									onclick={() => show(p)}>Replace key</Button
								>
								<Button
									variant="outline"
									size="sm"
									aria-label="Sign out of {p.name}"
									onclick={() => (leaving = p)}>Sign out</Button
								>
							{:else}
								<Button
									variant="outline"
									size="sm"
									aria-label="Sign in to {p.name}"
									onclick={() => show(p)}>Sign in</Button
								>
							{/if}
						</div>
					</Row>
				</li>
			{:else}
				<li><Note>This computer lists no provider that takes a key or a sign-in.</Note></li>
			{/each}
		</ul>
	{/if}
</Section>

<!-- `azazel serve` signs GitHub in on the server for cloning, pushing and pull requests. -->
{#if allowed && app.accounts}<GitHub />{/if}

<Sheet {open} title="Sign in to {target?.name ?? ''}" onclose={close} data-provider-sheet>
	{#if target}
		{@const p = target}
		<div class="flex flex-col gap-5 pt-1">
			<Section
				title="Paste an API key"
				foot="Kept on the computer. A saved key is never shown back."
			>
				<Row label="API key" for="provider-key" orientation="vertical">
					<form
						class="flex min-w-0 gap-2"
						onsubmit={(e) => {
							e.preventDefault();
							void keep(p);
						}}
					>
						<!-- Masked, but not a password field: a password manager neither offers to keep the key
						     nor fills the page's own password into it. -->
						<Input
							id="provider-key"
							type="text"
							class="h-(--control-sm) min-w-0 flex-1 font-mono text-xs [-webkit-text-security:disc] md:text-xs"
							bind:value={key}
							autocomplete="off"
							autocapitalize="off"
							spellcheck="false"
							data-1p-ignore
							data-lpignore="true"
						/>
						<Button type="submit" variant="outline" size="sm" disabled={busy || !key.trim()}
							>Save key</Button
						>
					</form>
				</Row>
			</Section>

			<Section
				title="Sign in with the browser"
				foot="A sign-in stays open for 10 minutes. Some providers show a code to enter on their page instead; the computer waits for it."
			>
				<Row
					label="Open the sign-in page"
					hint="Sign in there, on any device, then come back with what it ends at"
					orientation="responsive"
				>
					{#if device}
						<Button
							variant="outline"
							size="sm"
							class="min-h-11 shrink-0 md:min-h-0"
							href={device.url}
							target="_blank"
							rel="noopener noreferrer"
							data-provider-link>Open <ExternalLink /></Button
						>
					{:else if begun}
						<Button
							variant="outline"
							size="sm"
							class="shrink-0"
							href={begun.url}
							target="_blank"
							rel="noopener noreferrer"
							data-provider-link>Open <ExternalLink /></Button
						>
					{:else}
						<Button
							variant="outline"
							size="sm"
							class="shrink-0"
							disabled={busy}
							onclick={() => begin(p)}>Get a link</Button
						>
					{/if}
				</Row>
				{#if p.id === 'openai-codex' && !begun && !device}
					<Row
						label="No browser on the computer"
						hint="Shows a code to enter on any device"
						orientation="responsive"
					>
						<Button
							variant="outline"
							size="sm"
							class="min-h-11 shrink-0 md:min-h-0"
							disabled={busy}
							onclick={() => begin(p, true)}>Get a code</Button
						>
					</Row>
				{/if}
				{#if device}
					<Row
						label="Enter this code"
						hint="Waiting for you to finish. Expires in {clock(left)}."
						orientation="vertical"
					>
						<div class="flex min-w-0 items-center gap-2">
							<code
								class="min-w-0 flex-1 rounded-md bg-sunken px-3 py-2 text-center font-mono text-2xl tracking-widest select-all"
								data-device-code>{device.code}</code
							>
							<Button
								variant="outline"
								size="icon"
								class="size-11 shrink-0 md:size-8"
								aria-label="Copy the code"
								onclick={() => copyCode(device!.code)}><Copy /></Button
							>
						</div>
					</Row>
				{/if}
				{#if begun}
					{@const s = begun}
					<Row
						label="Paste the code or the address"
						hint="The code the page shows, or the address you land on"
						for="provider-code"
						orientation="vertical"
					>
						<form
							class="flex min-w-0 gap-2"
							onsubmit={(e) => {
								e.preventDefault();
								void finish(p, s);
							}}
						>
							<Input
								id="provider-code"
								class="h-(--control-sm) min-w-0 flex-1 font-mono text-xs md:text-xs"
								bind:value={code}
								autocomplete="off"
								autocapitalize="off"
								spellcheck="false"
							/>
							<Button type="submit" variant="outline" size="sm" disabled={busy || !code.trim()}
								>Finish</Button
							>
						</form>
					</Row>
				{/if}
			</Section>
			{#if error}
				<p class="px-3 text-(length:--text-label) leading-[1.125rem] text-destructive" role="alert">
					{error}
				</p>
			{/if}
		</div>
	{/if}
</Sheet>

<AlertDialog.Root open={leaving !== null} onOpenChange={(v) => !v && (leaving = null)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Sign out of {leaving?.name}?</AlertDialog.Title>
			<AlertDialog.Description>
				The computer forgets its stored key or sign-in. Every session on it stops using this
				provider, unless a key comes from the environment.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" onclick={() => leaving && leave(leaving)}>Sign out</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
