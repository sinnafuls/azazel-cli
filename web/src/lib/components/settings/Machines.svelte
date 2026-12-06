<script lang="ts">
	// The PCs connected to `azazel serve` (`azazel connect`): whether each is online, its system, the
	// folders it shares and what the server may do there; a sheet that pairs a new one with a
	// one-time code and waits until it connects; Revoke, after a confirmation. Full access only.
	import { untrack } from 'svelte';
	import { app } from '$lib/app.svelte';
	import { api, type MachineCode, type MachineRow } from '$lib/api';
	import { machines as known } from '$lib/machines.svelte';
	import { sessions } from '$lib/sessions.svelte';
	import { toasts } from '$lib/toasts.svelte';
	import { allowLabel, connectCommand, machineHint, minutesLeft, newcomer } from '$lib/machines';
	import Sheet from '$lib/components/Sheet.svelte';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import * as Alert from '$lib/components/ui/alert';
	import { Button } from '$lib/components/ui/button';
	import { Spinner } from '$lib/components/ui/spinner';
	import { Loaded } from './load.svelte';
	import Unavailable from './Unavailable.svelte';
	import Section from './Section.svelte';
	import Row from './Row.svelte';
	import Note from './Note.svelte';
	import Tag from './Tag.svelte';
	import Monitor from '@lucide/svelte/icons/monitor';
	import CircleCheck from '@lucide/svelte/icons/circle-check';

	const allowed = $derived(app.accounts && app.canControl && app.fullAccess);
	const rows = new Loaded<MachineRow[]>(async () => {
		const list = await api.machines();
		known.set(list);
		return list;
	});
	// Online and offline change while the pane is open: the list is read again every few seconds.
	$effect(() => {
		if (!allowed) return;
		untrack(() => void rows.load());
		const timer = setInterval(() => {
			if (document.visibilityState === 'visible') void rows.load(true);
		}, 5000);
		return () => clearInterval(timer);
	});

	const said = (e: unknown) => (e instanceof Error ? e.message : String(e));
	const working = (id: string) => sessions.list.filter((s) => s.machine === id).length;
	/** A clock for "last seen" and the code's minutes, ticking with the list. */
	let now = $state(Date.now());
	$effect(() => {
		const t = setInterval(() => (now = Date.now()), 15_000);
		return () => clearInterval(t);
	});

	// The sheet: a code, then the PC it paired once that one is online.
	let open = $state(false);
	let code = $state<MachineCode | null>(null);
	let minting = $state(false);
	let error = $state('');
	let copied = $state(false);
	let joined = $state<MachineRow | null>(null);
	/** The PCs there were when the code was made: the one that is not is the one it paired. */
	let before = new Set<string>();
	const command = $derived(code ? connectCommand(location.origin, code.code) : '');
	const left = $derived(code ? minutesLeft(code.expires, now) : 0);

	async function mint() {
		if (minting) return;
		minting = true;
		error = '';
		copied = false;
		joined = null;
		try {
			before = new Set((rows.data ?? []).map((m) => m.id));
			code = await api.machineCode();
			now = Date.now();
		} catch (e) {
			code = null;
			error = said(e);
		} finally {
			minting = false;
		}
	}
	function connect() {
		open = true;
		void mint();
	}
	function close() {
		open = false;
		code = null;
		joined = null;
		error = '';
	}
	// While the sheet waits, the list is read every two seconds for the new PC.
	$effect(() => {
		if (!open || !code || joined?.online) return;
		const timer = setInterval(async () => {
			now = Date.now();
			try {
				const list = await api.machines();
				known.set(list);
				rows.set(list);
				const found = newcomer(before, list);
				if (found) joined = found;
			} catch {
				// The next tick asks again; the sheet keeps waiting.
			}
		}, 2000);
		return () => clearInterval(timer);
	});
	async function copy() {
		try {
			await navigator.clipboard.writeText(command);
			copied = true;
		} catch {
			toasts.push('The browser did not allow copying: select the command and copy it.', 'error');
		}
	}

	let leaving = $state<MachineRow | null>(null);
	async function revoke(m: MachineRow) {
		leaving = null;
		try {
			await api.revokeMachine(m.id);
			toasts.push(`${m.name}: revoked. It is disconnected and forgets this server.`, 'success');
		} catch (e) {
			toasts.push(`${m.name}: ${said(e)}`, 'error');
		}
		void rows.load(true);
	}
</script>

<Section
	title="Connected PCs"
	foot="The model and the sessions stay on this server; only tool calls go to a PC, inside the folders it shares."
>
	{#if !allowed}
		<Note data-unavailable>
			{app.accounts
				? 'Connected PCs: not available from this device. They need full access.'
				: 'Connected PCs are part of azazel serve, the hosted server.'}
		</Note>
	{:else if rows.state !== 'ready'}
		<Unavailable of={rows} what="the connected PCs" />
	{:else}
		<ul aria-label="Connected PCs">
			{#each rows.data ?? [] as m (m.id)}
				<li class="border-b last:border-b-0" data-machine={m.id}>
					<Row
						label={m.name}
						hint={machineHint(m, working(m.id), now)}
						orientation="responsive"
						class="border-b-0"
						data-online={m.online}
					>
						{#snippet lead()}
							<span
								class="size-1.5 shrink-0 rounded-full {m.online ? 'bg-primary' : 'bg-label'}"
								aria-hidden="true"
							></span>
						{/snippet}
						{#snippet badges()}
							<Tag title="[connect] allow = &quot;{m.allow}&quot; on the PC"
								>{allowLabel(m.allow)}</Tag
							>
						{/snippet}
						{#snippet extra()}
							{#if m.folders.length}
								<ul class="mt-1 flex flex-col gap-0.5" aria-label="Folders {m.name} shares">
									{#each m.folders as f (f)}
										<li
											class="truncate font-mono text-xs leading-[1.125rem] text-muted-foreground"
											title={f}
										>
											{f}
										</li>
									{/each}
								</ul>
							{:else}
								<p class="mt-1 text-(length:--text-label) leading-[1.125rem] text-warning">
									Shares no folder yet: add some to [connect] folders on the PC.
								</p>
							{/if}
						{/snippet}
						<Button
							variant="outline"
							size="sm"
							class="shrink-0 pointer-coarse:h-(--control-touch)"
							aria-label="Revoke {m.name}"
							onclick={() => (leaving = m)}>Revoke</Button
						>
					</Row>
				</li>
			{:else}
				<li>
					<Note data-machines-empty>
						No PC is connected yet. Connect one to start sessions that work on its files.
					</Note>
				</li>
			{/each}
		</ul>
	{/if}
</Section>

{#if allowed}
	<Section title="Add a PC">
		<Row
			label="Connect a PC"
			hint="Run one command on it. The server reaches only the folders it shares."
			orientation="responsive"
		>
			<Button
				variant="outline"
				size="sm"
				class="shrink-0 pointer-coarse:h-(--control-touch)"
				onclick={connect}><Monitor /> Connect a PC</Button
			>
		</Row>
	</Section>
{/if}

<Sheet
	{open}
	title="Connect a PC"
	subtitle="The code works once, for 10 minutes"
	onclose={close}
	data-connect-sheet
>
	<ol class="flex flex-col gap-4 pt-1">
		<li class="flex flex-col gap-2">
			<p class="text-sm">
				<span class="text-muted-foreground">1.</span> On the PC, share folders in its
				<code class="font-mono text-xs">config.toml</code>. Nothing is shared without it.
			</p>
			<pre
				class="scroll-thin overflow-x-auto rounded-lg border bg-sunken px-3 py-2 font-mono text-xs"><code
					>[connect]
folders = ["~/projects"]</code
				></pre>
		</li>
		<li class="flex flex-col gap-2">
			<p class="text-sm">
				<span class="text-muted-foreground">2.</span> Run this on the PC. It keeps the pairing and reconnects
				by itself.
			</p>
			{#if code}
				<div class="flex min-w-0 items-stretch gap-2">
					<code
						class="min-w-0 flex-1 rounded-lg border bg-sunken px-3 py-2 font-mono text-xs break-all select-all"
						data-connect-command>{command}</code
					>
					<Button
						variant="outline"
						class="shrink-0 self-start pointer-coarse:h-(--control-touch)"
						onclick={copy}
						aria-label={copied ? 'Copied the command' : 'Copy the command'}
						>{copied ? 'Copied' : 'Copy'}</Button
					>
				</div>
			{:else if !error}
				<div
					class="h-9 animate-pulse rounded-lg border bg-sunken"
					aria-busy="true"
					aria-label="Making a code"
				></div>
			{/if}
		</li>
	</ol>

	<div class="mt-4" aria-live="polite">
		{#if error}
			<Alert.Root variant="destructive" role="alert">
				<Alert.Description>{error}</Alert.Description>
			</Alert.Root>
		{:else if joined?.online}
			<p class="flex items-center gap-2 text-sm" data-connect-state="online">
				<CircleCheck class="size-4 shrink-0 text-success" aria-hidden="true" />
				<span class="min-w-0"
					><span class="font-medium">{joined.name}</span> is connected. Start a chat and pick it under
					Where.</span
				>
			</p>
		{:else if code && left === 0}
			<p class="text-sm text-muted-foreground" data-connect-state="expired">
				The code has expired. Make a new one.
			</p>
		{:else if code}
			<p class="flex items-center gap-2 text-sm text-muted-foreground" data-connect-state="waiting">
				<Spinner class="size-4 shrink-0" aria-hidden="true" />
				{joined
					? `${joined.name} is paired; waiting for it to connect…`
					: `Waiting for the PC to connect… The code works for ${left} more ${left === 1 ? 'minute' : 'minutes'}.`}
			</p>
		{/if}
	</div>

	{#snippet footer()}
		{#if joined?.online}
			<Button class="pointer-coarse:max-md:h-(--control-touch)" onclick={close}>Done</Button>
		{:else}
			<Button
				variant="outline"
				class="pointer-coarse:max-md:h-(--control-touch)"
				disabled={minting}
				onclick={() => void mint()}>New code</Button
			>
			<Button variant="ghost" class="pointer-coarse:max-md:h-(--control-touch)" onclick={close}
				>Cancel</Button
			>
		{/if}
	{/snippet}
</Sheet>

<AlertDialog.Root open={leaving !== null} onOpenChange={(v) => !v && (leaving = null)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Revoke {leaving?.name}?</AlertDialog.Title>
			<AlertDialog.Description>
				The PC is disconnected and deletes its pairing. Sessions working on it can no longer reach
				its files or run commands there. Connecting it again needs a new code.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" onclick={() => leaving && revoke(leaving)}>Revoke</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
