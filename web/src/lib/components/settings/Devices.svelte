<script lang="ts">
	// This device, the others that are paired, a new link, and whether full access is on.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { api, type DeviceRow } from '$lib/api';
	import { app } from '$lib/app.svelte';
	import { Refused } from '$lib/host';
	import { ui } from '$lib/ui.svelte';
	import { toasts } from '$lib/toasts.svelte';
	import { ago } from '$lib/format';
	import { Button } from '$lib/components/ui/button';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import { Loaded } from './load.svelte';
	import Unavailable from './Unavailable.svelte';
	import Section from './Section.svelte';
	import Row from './Row.svelte';
	import Tag from './Tag.svelte';
	import QrCode from '@lucide/svelte/icons/qr-code';

	const devices = new Loaded<DeviceRow[]>(() =>
		// Only a control device may list the others: a view device does not ask.
		app.canControl ? api.devices() : Promise.reject(new Refused())
	);
	onMount(() => {
		// The account server has no paired devices to list.
		if (!app.accounts) void devices.load();
	});

	let confirmAll = $state(false);
	const access = $derived(app.canControl ? 'Full control' : 'Watch only');
	const until = $derived(
		app.me?.expires
			? new Date(app.me.expires).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })
			: ''
	);

	async function signOutAll() {
		try {
			await api.signOutAll();
			ui.settings = null;
			await app.init();
		} catch (e) {
			confirmAll = false;
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		}
	}
</script>

<Section
	title="Full access"
	foot={app.fullAccess
		? app.accounts
			? 'azazel serve always runs with full access.'
			: 'Turn it off in the terminal ([remote] full_access).'
		: 'It is turned on at the computer ([remote] full_access), never from here.'}
>
	<Row
		label={app.fullAccess ? 'This browser can do anything on this computer' : 'Full access'}
		hint={app.fullAccess
			? 'It may change the configuration and the permission rules, save for every session and run every command. Anyone holding this device holds the computer.'
			: 'This browser drives sessions but cannot change the configuration, edit permission rules or save for every session.'}
		data-full-access-status={app.fullAccess ? 'on' : 'off'}
	>
		<span
			class="flex shrink-0 items-center gap-1.5 text-sm {app.fullAccess
				? 'text-destructive'
				: 'text-muted-foreground'}"
		>
			<span
				aria-hidden="true"
				class="size-1.5 rounded-full {app.fullAccess ? 'bg-destructive' : 'bg-label'}"
			></span>{app.fullAccess ? 'On' : 'Off'}
		</span>
	</Row>
</Section>

{#if app.accounts}
	<Section title="Account">
		<Row label="Security" hint="Change the password, see the signed-in sessions">
			<Button
				variant="outline"
				size="sm"
				class="shrink-0"
				onclick={() => {
					ui.settings = null;
					void goto('/settings/security');
				}}>Open</Button
			>
		</Row>
		<Row label="This session">
			<Button
				variant="outline"
				size="sm"
				class="shrink-0"
				onclick={() => {
					ui.settings = null;
					void app.logout();
				}}>Sign out</Button
			>
		</Row>
	</Section>
{:else}
	<Section title="This device">
		<Row label={access} hint={until ? `Signed in until ${until}` : undefined}>
			<Button
				variant="outline"
				size="sm"
				class="shrink-0"
				onclick={() => {
					ui.settings = null;
					void app.logout();
				}}>Sign out</Button
			>
		</Row>
	</Section>

	{#if app.canControl}
		<Section title="Link another device">
			<Row
				label="Open on another device"
				hint="A QR code and a link that work once, for a few minutes"
			>
				<Button variant="outline" size="sm" class="shrink-0" onclick={() => (ui.pairing = true)}
					><QrCode /> New link</Button
				>
			</Row>
		</Section>
	{/if}

	<Section title="Paired devices">
		{#if devices.state !== 'ready'}
			<Unavailable of={devices} what="the list of paired devices" />
		{:else}
			<ul aria-label="Paired devices">
				{#each devices.data ?? [] as d (d.id)}
					<li class="border-b last:border-b-0">
						<Row
							label="Device {d.id}"
							hint="{d.access === 'control' ? 'Full control' : 'Watch only'} · paired {ago(
								d.paired
							)} · signed in until {new Date(d.expires).toLocaleString([], {
								dateStyle: 'medium',
								timeStyle: 'short'
							})}{d.terminal_opened
								? ` · opened a terminal ${ago(d.terminal_opened)} (${d.terminals_opened} in all)`
								: ''}"
							class="border-b-0"
						>
							{#snippet badges()}
								{#if d.current}<Tag>this one</Tag>{/if}
							{/snippet}
						</Row>
					</li>
				{/each}
			</ul>
		{/if}
		{#snippet below()}
			{#if devices.state === 'ready' && app.canControl}
				<Button
					variant="outline"
					size="sm"
					class="self-start border-destructive/40 text-destructive hover:text-destructive"
					onclick={() => (confirmAll = true)}>Sign everyone out…</Button
				>
			{/if}
		{/snippet}
	</Section>
{/if}

<AlertDialog.Root open={confirmAll} onOpenChange={(v) => !v && (confirmAll = false)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Sign everyone out?</AlertDialog.Title>
			<AlertDialog.Description>
				Every device is signed out, this one too. You will need a new link from the terminal to get
				back in.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" onclick={signOutAll}>Sign everyone out</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
