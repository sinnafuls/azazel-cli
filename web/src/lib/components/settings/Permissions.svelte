<script lang="ts">
	// The mode of the open session, and the allow, ask and deny rules: one row a rule, with Remove
	// and a field that adds one (with full access).
	import { onMount } from 'svelte';
	import { app } from '$lib/app.svelte';
	import { ui } from '$lib/ui.svelte';
	import { hostRpc } from '$lib/host';
	import { toasts } from '$lib/toasts.svelte';
	import { MODES } from '$lib/protocol';
	import type { SaveTo, SettingChanged, SettingList } from '$lib/protocol';
	import * as NativeSelect from '$lib/components/ui/native-select';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Loaded } from './load.svelte';
	import Unavailable from './Unavailable.svelte';
	import Note from './Note.svelte';
	import Section from './Section.svelte';
	import Row from './Row.svelte';

	const ABOUT: Record<string, string> = {
		plan: 'Reads and writes a plan. Nothing else is changed.',
		manual: 'You approve each change and each command.',
		'accept-edits': 'Edits inside the project go through; commands still ask.',
		auto: 'No approvals. Every guard stays on.',
		bypass:
			'No approvals. Only deny rules and the guards against pushing, killing azazel and deleting system or home folders stay.'
	};
	const RULES: [string, string, string][] = [
		['permissions.allow', 'Allow', 'Never asks.'],
		['permissions.ask', 'Ask', 'Always asks, whatever the mode.'],
		['permissions.deny', 'Deny', 'Always refused.']
	];

	const settings = new Loaded<SettingList>(() => hostRpc<SettingList>({ type: 'get_settings' }));
	onMount(() => void settings.load());

	const mode = $derived(ui.session?.state?.mode ?? null);
	const modes = $derived(MODES.filter((m) => m !== 'bypass' || app.me?.allow_bypass));
	let confirmBypass = $state(false);
	let scope = $state<SaveTo>('home');
	let draft = $state<Record<string, string>>({});
	const fail = (e: unknown) => toasts.push(e instanceof Error ? e.message : String(e), 'error');
	const rule = (path: string) => settings.data?.settings.find((r) => r.path === path);
	const list = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : []);

	async function setMode(m: string, confirmed = false) {
		if (m === 'bypass' && !confirmed) {
			confirmBypass = true;
			return;
		}
		confirmBypass = false;
		await ui.session?.setMode(m).catch(fail);
	}
	async function setRule(path: string, value: string[]) {
		try {
			const done = await hostRpc<SettingChanged>({ type: 'set_setting', path, value, scope });
			const list = settings.data;
			if (list)
				settings.set({
					...list,
					settings: list.settings.map((r) => (r.path === path ? done.setting : r))
				});
		} catch (e) {
			fail(e);
			void settings.load(true);
		}
	}
	function add(path: string, items: string[]) {
		const v = (draft[path] ?? '').trim();
		draft[path] = '';
		if (v && !items.includes(v)) void setRule(path, [...items, v]);
	}
</script>

<Section title="Mode of this session" id="perm-mode">
	{#if !ui.session}
		<Note>Open a session to see and change its mode.</Note>
	{:else}
		<!-- The select shows the session's mode, never a choice that was not confirmed. -->
		<Row
			label="Mode"
			hint={mode ? ABOUT[mode] : undefined}
			for="perm-mode-select"
			orientation="responsive"
		>
			<NativeSelect.Root
				id="perm-mode-select"
				size="sm"
				class="font-mono {mode === 'bypass' ? 'text-destructive' : ''}"
				value={mode ?? ''}
				disabled={!app.canControl}
				onchange={(e) => {
					const m = e.currentTarget.value;
					e.currentTarget.value = mode ?? '';
					void setMode(m);
				}}
			>
				{#each modes as m (m)}
					<NativeSelect.Option value={m}>{m}</NativeSelect.Option>
				{/each}
			</NativeSelect.Root>
		</Row>
	{/if}
</Section>

{#if settings.state !== 'ready'}
	<Section title="Rules">
		<Unavailable of={settings} what="rules" />
	</Section>
{:else}
	{#if app.fullAccess}
		<Section title="Rules">
			<Row
				label="Save changes for"
				hint="Where a rule you add or remove is written"
				for="perm-scope"
				orientation="responsive"
			>
				<NativeSelect.Root id="perm-scope" size="sm" bind:value={scope}>
					<NativeSelect.Option value="home">Every session</NativeSelect.Option>
					<NativeSelect.Option value="project" disabled={!settings.data?.project}
						>This project</NativeSelect.Option
					>
					<NativeSelect.Option value="session">This session</NativeSelect.Option>
				</NativeSelect.Root>
			</Row>
		</Section>
	{/if}
	{#each RULES as [path, label, hint] (path)}
		{@const r = rule(path)}
		{@const items = list(r?.value)}
		{@const editable = app.fullAccess && !!r}
		<Section title="Always {label.toLowerCase()}" foot={hint} data-rules={label.toLowerCase()}>
			<ul aria-label="{label} rules" class={editable ? 'border-b' : ''}>
				{#each items as it, i (it)}
					<li class="border-b last:border-b-0">
						<Row label={it} mono class="border-b-0">
							{#if editable}
								<Button
									variant="outline"
									size="sm"
									class="shrink-0"
									aria-label="Remove {it}"
									onclick={() =>
										setRule(
											path,
											items.filter((_, j) => j !== i)
										)}>Remove</Button
								>
							{/if}
						</Row>
					</li>
				{:else}
					<li><Note>None</Note></li>
				{/each}
			</ul>
			{#if editable}
				<Row
					label="Add a rule"
					hint="A tool name and a pattern"
					for="perm-add-{label}"
					orientation="responsive"
				>
					<form
						class="flex min-w-0 shrink-0 gap-2"
						onsubmit={(e) => {
							e.preventDefault();
							add(path, items);
						}}
					>
						<Input
							id="perm-add-{label}"
							class="h-(--control-sm) w-44 min-w-0 font-mono text-xs md:text-xs"
							bind:value={draft[path]}
							placeholder="tool(pattern)"
							autocomplete="off"
							spellcheck="false"
						/>
						<Button type="submit" variant="outline" size="sm" disabled={!draft[path]?.trim()}
							>Add</Button
						>
					</form>
				</Row>
			{/if}
		</Section>
	{/each}
	{#if !app.fullAccess}
		<p class="shrink-0 px-3 text-(length:--text-label) leading-[1.125rem] text-muted-foreground">
			Rules can be read here. Changing them changes what agents may do on the computer, so it needs
			full access.
		</p>
	{/if}
{/if}

<AlertDialog.Root open={confirmBypass} onOpenChange={(v) => !v && (confirmBypass = false)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Use bypass?</AlertDialog.Title>
			<AlertDialog.Description>
				Bypass lifts every guard except deny rules and the guards against pushing, killing azazel
				and deleting system or home folders. Agents will edit files and run commands without asking.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" onclick={() => setMode('bypass', true)}>Use bypass</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
