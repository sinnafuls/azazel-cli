<script lang="ts">
	// The form of a `secrets` ui_request: credentials the agent's tool writes to a file. What is
	// typed lives in this card alone: it is cleared once sent, and never goes into a draft, the
	// session model or the browser's storage.
	import { onDestroy } from 'svelte';
	import type { OpenRequest } from '$lib/session/reduce';
	import { viewport } from '$lib/media.svelte';
	import { cn } from '$lib/utils';
	import Prompt from './Prompt.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import * as InputGroup from '$lib/components/ui/input-group';
	import * as Field from '$lib/components/ui/field';
	import * as Alert from '$lib/components/ui/alert';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';

	type Ui = Extract<OpenRequest, { kind: 'ui' }>;
	let {
		request,
		canControl,
		onanswer,
		position = 1,
		total = 1,
		onstep
	}: {
		request: Ui;
		canControl: boolean;
		onanswer: (value: unknown) => Promise<void>;
		position?: number;
		total?: number;
		onstep?: (by: -1 | 1) => void;
	} = $props();

	type Asked = {
		purpose: string;
		path: string;
		fields: { name: string; description?: string | null; redact?: boolean }[];
		warnings?: string[];
	};
	const f = $derived(request.frame as unknown as Asked);

	let values = $state<string[]>([]);
	let shown = $state<boolean[]>([]);
	let busy = $state(false);
	let sent = false;
	let error = $state<string | null>(null);

	const ready = $derived(f.fields.every((_, i) => !!values[i]));
	const size = $derived(viewport.coarse ? 'lg' : 'default');
	const uid = $props.id();

	function clear() {
		values = [];
		shown = [];
	}

	async function send(value: string[] | null) {
		if (busy) return;
		busy = true;
		error = null;
		try {
			await onanswer(value);
			sent = true;
			clear();
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			busy = false;
		}
	}

	function submit(event: SubmitEvent) {
		event.preventDefault();
		if (ready && canControl) void send(f.fields.map((_, i) => values[i]));
	}

	onDestroy(() => {
		clear();
		if (!sent) return;
		setTimeout(() => {
			if (!document.querySelector('[data-request]'))
				document.querySelector<HTMLElement>('[role=combobox][aria-label=Message]')?.focus();
		}, 100);
	});
</script>

<Prompt
	title="Credentials"
	from={request.agent && request.agent !== 'lead' ? request.agent : undefined}
	{position}
	{total}
	{onstep}
	data-request="ui"
	data-kind="secrets"
>
	{#snippet badge()}
		{#if !canControl}
			<Badge variant="secondary" class="self-center">View only</Badge>
		{/if}
	{/snippet}

	<p class="text-muted-foreground">
		Written to <span class="font-mono text-(length:--text-label) break-all">{f.path}</span>. What
		you type goes into that file, not to the model.
	</p>
	<p class="break-words">{f.purpose}</p>
	{#each f.warnings ?? [] as warning (warning)}
		<Alert.Root variant="destructive">
			<Alert.Description>{warning}</Alert.Description>
		</Alert.Root>
	{/each}
	{#if canControl}
		<form id="{uid}-form" class="flex flex-col gap-3" autocomplete="off" onsubmit={submit}>
			{#each f.fields as field, i (field.name)}
				<Field.Field>
					<Field.Label for="{uid}-{i}" class="font-mono break-all">{field.name}</Field.Label>
					{#if field.description}
						<Field.Description class="break-words">{field.description}</Field.Description>
					{/if}
					{#if field.redact === false}
						<Field.Description>
							Not hidden: the model may see this value if it shows up later.
						</Field.Description>
					{/if}
					<InputGroup.Root class={cn(viewport.coarse && 'h-(--control-touch)')}>
						<InputGroup.Input
							id="{uid}-{i}"
							type={shown[i] ? 'text' : 'password'}
							class="px-3 max-md:text-[1rem]"
							autocomplete="new-password"
							autocapitalize="off"
							spellcheck="false"
							data-1p-ignore
							data-lpignore="true"
							disabled={busy}
							bind:value={values[i]}
						/>
						<InputGroup.Addon align="inline-end">
							<InputGroup.Button
								size="icon-sm"
								aria-label="{shown[i] ? 'Hide' : 'Show'} {field.name}"
								aria-pressed={!!shown[i]}
								onclick={() => (shown[i] = !shown[i])}
							>
								{#if shown[i]}<EyeOff />{:else}<Eye />{/if}
							</InputGroup.Button>
						</InputGroup.Addon>
					</InputGroup.Root>
				</Field.Field>
			{/each}
			<!-- Enter in a field submits only with a submit button in the form. -->
			<Button type="submit" class="hidden" tabindex={-1} aria-hidden="true">Save</Button>
		</form>
	{:else}
		<p class="text-muted-foreground">Waiting for someone with a control link</p>
	{/if}
	{#if error}
		<Alert.Root variant="destructive" role="alert">
			<Alert.Description>{error}</Alert.Description>
		</Alert.Root>
	{/if}

	{#snippet actions()}
		{#if canControl}
			<div class="flex flex-wrap items-center justify-between gap-1.5">
				<Button
					{size}
					variant="ghost"
					class="px-3.5 text-muted-foreground"
					disabled={busy}
					onclick={() => send(null)}>Cancel</Button
				>
				<Button
					type="submit"
					form="{uid}-form"
					{size}
					class="px-4.5 font-semibold"
					disabled={busy || !ready}>Save to file</Button
				>
			</div>
		{/if}
	{/snippet}
</Prompt>
