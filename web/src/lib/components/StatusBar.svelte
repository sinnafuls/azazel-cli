<script lang="ts">
	// The session's mode, model, profile, thinking level and primary agent: ghost Buttons, each
	// opening a Popover (the model: a Command list with a search) or a DropdownMenu anchored to it.
	// It sits inside the composer, so what the next message will be sent with is beside the message.
	// Under 768px there is room for one chip, as the phone boards draw it: an icon whose name says
	// the mode, model and thinking, opening a menu of the five; each picker then opens from it.
	import { Button } from '$lib/components/ui/button';
	import * as Popover from '$lib/components/ui/popover';
	import * as Command from '$lib/components/ui/command';
	import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import * as Tooltip from '$lib/components/ui/tooltip';
	import { badgeVariants } from '$lib/components/ui/badge';
	import { cn } from '$lib/utils';
	import type { Session } from '$lib/session/session.svelte';
	import { MODES, THINKING_LEVELS } from '$lib/protocol';
	import { app } from '$lib/app.svelte';
	import { ui } from '$lib/ui.svelte';
	import { viewport } from '$lib/media.svelte';
	import { toasts } from '$lib/toasts.svelte';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import SignalLow from '@lucide/svelte/icons/signal-low';
	import SignalMedium from '@lucide/svelte/icons/signal-medium';
	import SignalHigh from '@lucide/svelte/icons/signal-high';
	import Signal from '@lucide/svelte/icons/signal';
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import Bot from '@lucide/svelte/icons/bot';
	import Hourglass from '@lucide/svelte/icons/hourglass';
	import { cacheLeft, tokens } from '$lib/format';
	import { modelLabel, pickableRoles, shortModel, splitModel } from '$lib/models';
	import ProfileChip from './ProfileChip.svelte';

	let { session, canControl }: { session: Session; canControl: boolean } = $props();

	type Which = 'model' | 'profile' | 'thinking' | 'mode' | 'agent' | null;
	let which = $state<Which>(null);
	let more = $state(false);
	let anchor = $state<HTMLElement | null>(null);
	const phone = $derived(!viewport.wide);
	// On a phone the pickers open from the one chip, and give the focus back to it.
	const from = $derived(phone ? anchor : null);
	const back = (e: Event) => {
		if (!phone) return;
		e.preventDefault();
		anchor?.focus();
	};
	let query = $state('');
	let confirmBypass = $state(false);

	const st = $derived(session.state);
	// A lead that follows a role shows the role and the model it answers with.
	const label = $derived(modelLabel(st));
	const current = $derived(label.role ? `@${label.role}` : label.model);
	const model = $derived(
		(session.models ?? []).find((m) => m.model === (st?.model ?? label.model))
	);
	// Always the whole `provider/id`: that is what set_model takes. The provider is dimmed.
	const shown = $derived(splitModel(label.model));
	// The chip names the model short: its catalogue name, else the id without provider, vendor
	// prefix and version. The whole `provider/id` is in the popover, never cut off.
	const shortName = $derived(model?.name || shortModel(shown.id));
	const roles = $derived(pickableRoles(session.roles, query));
	// An unknown model (the list not read yet) offers every level rather than claiming it
	// cannot think; only a model the list says does not reason gets `off` alone.
	const levels = $derived(
		!model
			? [...THINKING_LEVELS]
			: model.reasoning
				? model.thinking_levels?.length
					? ['off', ...model.thinking_levels.filter((l) => l !== 'off')]
					: [...THINKING_LEVELS]
				: ['off']
	);
	const filtered = $derived(
		session.models
			.filter(
				(m) => m.usable && `${m.model} ${m.name ?? ''}`.toLowerCase().includes(query.toLowerCase())
			)
			.slice(0, 80)
	);
	const modes = $derived(MODES.filter((m) => m !== 'bypass' || app.me?.allow_bypass));

	// The prompt cache's clock: `get_state` gives the seconds left when it was made, and the
	// page counts down from when it arrived. It ticks only while there is time left.
	let cacheEnd = $state<number | null>(null);
	let now = $state(Date.now());
	$effect(() => {
		const left = st?.cache_left_secs;
		cacheEnd = left === undefined || left === null ? null : Date.now() + left * 1000;
		now = Date.now();
	});
	$effect(() => {
		if (cacheEnd === null || cacheEnd <= Date.now()) return;
		const timer = setInterval(() => {
			now = Date.now();
			if (cacheEnd !== null && now >= cacheEnd) clearInterval(timer);
		}, 1000);
		return () => clearInterval(timer);
	});
	const cacheText = $derived(cacheEnd === null ? null : cacheLeft((cacheEnd - now) / 1000));

	async function run(fn: () => Promise<void>) {
		try {
			await fn();
			which = null;
			confirmBypass = false;
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		}
	}
	// A `/model`, `/profile`, `/mode` or `/thinking` typed in the message box opens the picker here.
	$effect(() => {
		const w = ui.picker;
		if (!w) return;
		ui.picker = null;
		open(w);
	});
	function open(w: Which) {
		if (!canControl) return;
		query = '';
		which = w;
		if ((w === 'model' || w === 'thinking') && !session.models.length) {
			session.modelsError = null;
			void session.refreshModels();
		}
		if (w === 'model') void session.refreshRoles().catch(() => {});
	}
	// Binds one picker's open state to `which`; a click outside or Escape closes it.
	const isOpen = (w: Exclude<Which, null>) => which === w;
	const change = (w: Exclude<Which, null>) => (v: boolean) => {
		if (v) open(w);
		else if (which === w) which = null;
	};

	// Every chip is the same Button: ghost, 32px, its value in the text colour and medium weight.
	// Under 768px only the one chip shows.
	const chip =
		'max-w-full min-w-0 gap-1 pr-1.5 pl-2.5 font-medium max-md:hidden min-[1101px]:max-[1399px]:max-w-20';
	// What each mode is for, in the words of the permissions page.
	const MODE_NOTES: Record<string, string> = {
		plan: 'Investigating and writing a plan',
		manual: 'You approve each action',
		'accept-edits': 'Edits flow, commands are yours',
		auto: 'No approvals, every guard on',
		bypass: 'No approvals, almost no guards'
	};
	// The rows of the phone's menu, named as the chips they stand for.
	const rows = $derived([
		{ which: 'mode', label: 'Mode', value: st?.mode ?? '', name: `Mode: ${st?.mode ?? ''}` },
		{
			which: 'model',
			label: 'Model',
			value: label.role ? `@${label.role}` : shortName,
			name: `Model: ${label.role ? `@${label.role} (${label.model})` : label.model}`
		},
		...(st?.profiles?.length
			? [
					{
						which: 'profile',
						label: 'Profile',
						value: st?.profile ?? 'none',
						name: `Profile: ${st?.profile ?? 'none'}`
					}
				]
			: []),
		{
			which: 'thinking',
			label: 'Thinking',
			value: st?.thinking ?? 'off',
			name: `Thinking: ${st?.thinking ?? 'off'}`
		},
		...(st?.primary_agents && st.primary_agents.length > 1
			? [{ which: 'agent', label: 'Agent', value: st.agent, name: `Agent: ${st.agent}` }]
			: [])
	] as { which: Exclude<Which, null>; label: string; value: string; name: string }[]);
	// The thinking chip draws its level as bars: all of them for the highest, and for off the whole
	// meter dimmed (drawn below; lucide's own zero is one dot).
	const bars = $derived.by(() => {
		const level = st?.thinking ?? 'off';
		if (level === 'off') return null;
		const on = levels.filter((l) => l !== 'off');
		const at = on.indexOf(level);
		if (at < 0) return SignalMedium;
		const step = on.length > 1 ? Math.round((at / (on.length - 1)) * 3) : 3;
		return [SignalLow, SignalMedium, SignalHigh, Signal][step];
	});
</script>

<div class="flex max-w-full min-w-0 flex-wrap items-center justify-end gap-1" data-statusbar>
	{#if phone}
		<DropdownMenu.Root bind:open={more}>
			<DropdownMenu.Trigger>
				{#snippet child({ props })}
					<!-- Icon only, as the phone boards draw the pill: +, the message, Send. Its name says
					     what the next message is sent with; bypass shows in the danger colour. -->
					<Button
						{...props}
						bind:ref={anchor}
						variant="ghost"
						size={viewport.coarse ? 'icon-lg' : 'icon-sm'}
						class={cn(st?.mode === 'bypass' ? 'text-destructive' : 'text-muted-foreground')}
						aria-label="Session: {st?.mode ?? ''}, {label.role
							? `@${label.role}`
							: shortName}, thinking {st?.thinking ?? 'off'}"
						data-session-chip
					>
						<SlidersHorizontal />
					</Button>
				{/snippet}
			</DropdownMenu.Trigger>
			<DropdownMenu.Content side="top" align="end" class="w-72 max-w-[calc(100vw-1.5rem)] p-1.5">
				{#each rows as r (r.which)}
					<DropdownMenu.Item
						class="min-h-11 gap-3"
						disabled={!canControl}
						aria-label={r.name}
						onSelect={() => setTimeout(() => open(r.which))}
					>
						<span class="shrink-0 text-muted-foreground">{r.label}</span>
						<span
							class={cn(
								'min-w-0 flex-1 truncate text-right font-medium',
								r.which === 'mode' && st?.mode === 'bypass' && 'text-destructive'
							)}>{r.value}</span
						>
						{#if canControl}<ChevronRight class="text-muted-foreground" />{/if}
					</DropdownMenu.Item>
				{/each}
				{#if cacheText !== null && !session.busy}
					<DropdownMenu.Separator />
					<DropdownMenu.Label
						class={cn(
							'flex items-center gap-1.5 font-mono font-normal',
							cacheText === 'cold' ? 'text-warning' : 'text-muted-foreground'
						)}><Hourglass class="size-3.5" />Prompt cache: {cacheText}</DropdownMenu.Label
					>
				{/if}
			</DropdownMenu.Content>
		</DropdownMenu.Root>
	{/if}
	<DropdownMenu.Root bind:open={() => isOpen('mode'), change('mode')}>
		<DropdownMenu.Trigger>
			{#snippet child({ props })}
				<Button
					{...props}
					variant="ghost"
					size="sm"
					class={cn(chip, st?.mode === 'bypass' && 'text-destructive')}
					disabled={!canControl}
					aria-label="Mode: {st?.mode ?? ''}"
				>
					<span class="truncate">{st?.mode ?? ''}</span>
					{#if canControl}<ChevronDown class="size-3 opacity-60" />{/if}
				</Button>
			{/snippet}
		</DropdownMenu.Trigger>
		<DropdownMenu.Content
			side="top"
			align="end"
			class="w-75 max-w-[calc(100vw-1.5rem)] p-1.5"
			customAnchor={from}
			onCloseAutoFocus={back}
		>
			<DropdownMenu.Label>Permission mode</DropdownMenu.Label>
			<DropdownMenu.RadioGroup
				value={st?.mode}
				onValueChange={(m) =>
					m === 'bypass' ? (confirmBypass = true) : run(() => session.setMode(m))}
			>
				{#each modes as m (m)}
					<DropdownMenu.RadioItem
						value={m}
						class={cn('min-h-11 py-1', m === 'bypass' && 'text-destructive')}
					>
						<span class="grid min-w-0 flex-1">
							<span class="font-medium">{m}</span>
							{#if MODE_NOTES[m]}
								<span class="text-(length:--text-label) text-muted-foreground">{MODE_NOTES[m]}</span
								>
							{/if}
						</span>
					</DropdownMenu.RadioItem>
				{/each}
			</DropdownMenu.RadioGroup>
		</DropdownMenu.Content>
	</DropdownMenu.Root>

	<Popover.Root bind:open={() => isOpen('model'), change('model')}>
		<Popover.Trigger>
			{#snippet child({ props })}
				<Button
					{...props}
					variant="ghost"
					size="sm"
					class={chip}
					disabled={!canControl}
					aria-label="Model: {label.role ? `@${label.role} (${label.model})` : label.model}"
				>
					<span class="truncate">{label.role ? `@${label.role}` : shortName}</span>
					{#if label.role}
						<span class="truncate font-normal text-muted-foreground max-sm:hidden">{shortName}</span
						>
					{/if}
					{#if canControl}<ChevronDown class="size-3 opacity-60" />{/if}
				</Button>
			{/snippet}
		</Popover.Trigger>
		<Popover.Content
			side="top"
			align="end"
			class="w-[min(24rem,calc(100vw-1.5rem))] gap-0 p-0"
			customAnchor={from}
			onCloseAutoFocus={back}
		>
			<p class="border-b px-3 py-2 text-xs break-all text-muted-foreground" data-current-model>
				<!-- The space is after the block: white space before the end of a block is dropped. -->
				{#if label.role}<span class="text-foreground">@{label.role}</span> answers with{/if}
				<span class="font-mono"
					>{shown.provider}<span class="text-foreground">{shown.id}</span></span
				>
			</p>
			<Command.Root shouldFilter={false} class="rounded-none! bg-transparent">
				<Command.Input
					placeholder="Search roles and models…"
					aria-label="Search roles and models"
					bind:value={query}
				/>
				<Command.List
					class="max-h-[min(22rem,calc(var(--shell-h)*0.50))]"
					aria-label="Roles and models"
				>
					{#if roles.length}
						<Command.Group heading="Roles">
							{#each roles as r (r.role)}
								<Command.Item
									value="@{r.role}"
									data-checked={`@${r.role}` === current}
									onSelect={() => run(() => session.setModel(`@${r.role}`))}
								>
									<span class="grid min-w-0 flex-1 gap-0.5">
										<span class="truncate font-mono text-xs">@{r.role}</span>
										<span class="truncate text-xs text-muted-foreground">
											{r.resolved[0]}{r.source !== 'builtin' ? ` · ${r.source}` : ''}
										</span>
									</span>
								</Command.Item>
							{/each}
						</Command.Group>
					{/if}
					{#if filtered.length}
						<Command.Group heading="Models">
							{#each filtered as m (m.model)}
								<Command.Item
									value={m.model}
									data-checked={m.model === current}
									onSelect={() => run(() => session.setModel(m.model))}
								>
									<span class="grid min-w-0 flex-1 gap-0.5">
										<span class="truncate font-mono text-xs">{m.model}</span>
										<span class="truncate text-xs text-muted-foreground">
											{tokens(m.context_window)} ctx{m.reasoning ? ' · thinks' : ''}{m.vision
												? ' · images'
												: ''}{m.cost ? ` · $${m.cost.input}/${m.cost.output} per M` : ''}
										</span>
									</span>
								</Command.Item>
							{/each}
						</Command.Group>
					{:else}
						<!-- Not Command.Empty: the list is filtered here, so the component cannot tell. -->
						<p class="px-3 py-6 text-center text-sm text-muted-foreground" role="status">
							{session.models.length
								? 'No model matches.'
								: session.modelsError
									? `Could not load models: ${session.modelsError}`
									: 'Loading models…'}
						</p>
					{/if}
				</Command.List>
			</Command.Root>
		</Popover.Content>
	</Popover.Root>

	<ProfileChip
		{session}
		{canControl}
		class={chip}
		bind:open={() => isOpen('profile'), change('profile')}
		anchor={from}
		onclosefocus={back}
		onpick={(name) => run(() => session.setProfile(name))}
	/>

	<DropdownMenu.Root bind:open={() => isOpen('thinking'), change('thinking')}>
		<DropdownMenu.Trigger>
			{#snippet child({ props })}
				<Button
					{...props}
					variant="ghost"
					size="sm"
					class={chip}
					disabled={!canControl}
					aria-label="Thinking: {st?.thinking ?? 'off'}"
				>
					{@const Bars = bars}
					{#if Bars}
						<Bars />
					{:else}
						<svg
							viewBox="0 0 24 24"
							fill="none"
							stroke="currentColor"
							stroke-width="2"
							stroke-linecap="round"
							aria-hidden="true"
							data-thinking-off
						>
							<path d="M2 20h.01" />
							<path d="M7 20v-4M12 20v-8M17 20V8M22 4v16" opacity="0.5" />
						</svg>
					{/if}
					<span class="truncate">{st?.thinking ?? 'off'}</span>
				</Button>
			{/snippet}
		</DropdownMenu.Trigger>
		<DropdownMenu.Content
			side="top"
			align="end"
			class="w-55 max-w-[calc(100vw-1.5rem)] p-1.5"
			customAnchor={from}
			onCloseAutoFocus={back}
		>
			<DropdownMenu.Label class="truncate">Thinking, for {shortName}</DropdownMenu.Label>
			<DropdownMenu.RadioGroup
				value={st?.thinking}
				onValueChange={(v) => run(() => session.setThinking(v))}
			>
				{#each levels as l (l)}
					<DropdownMenu.RadioItem value={l} class="min-h-9 font-medium">{l}</DropdownMenu.RadioItem>
				{/each}
			</DropdownMenu.RadioGroup>
			{#if model && levels.length === 1}
				<DropdownMenu.Separator />
				<DropdownMenu.Label class="font-normal">This model does not think.</DropdownMenu.Label>
			{/if}
		</DropdownMenu.Content>
	</DropdownMenu.Root>

	{#if st?.primary_agents && st.primary_agents.length > 1}
		<DropdownMenu.Root bind:open={() => isOpen('agent'), change('agent')}>
			<DropdownMenu.Trigger>
				{#snippet child({ props })}
					<Button
						{...props}
						variant="ghost"
						size="sm"
						class={chip}
						disabled={!canControl}
						aria-label="Agent: {st.agent}"
					>
						<Bot />
						<span class="truncate">{st.agent}</span>
						{#if canControl}<ChevronDown class="size-3 opacity-60" />{/if}
					</Button>
				{/snippet}
			</DropdownMenu.Trigger>
			<DropdownMenu.Content
				side="top"
				align="end"
				class="w-96 max-w-[calc(100vw-1.5rem)]"
				customAnchor={from}
				onCloseAutoFocus={back}
			>
				<DropdownMenu.Label>Primary agent</DropdownMenu.Label>
				<DropdownMenu.RadioGroup
					value={st.agent}
					onValueChange={(a) => run(() => session.setAgent(a))}
				>
					{#each st.primary_agents as a (a.name)}
						<DropdownMenu.RadioItem value={a.name}>
							<span class="grid min-w-0 gap-0.5">
								<span class="font-medium">{a.name}</span>
								<!-- Two lines for every agent, so the rows of the list are one height. -->
								<span class="line-clamp-2 min-h-8 text-xs text-muted-foreground"
									>{a.description}</span
								>
							</span>
						</DropdownMenu.RadioItem>
					{/each}
				</DropdownMenu.RadioGroup>
			</DropdownMenu.Content>
		</DropdownMenu.Root>
	{/if}
	{#if cacheText !== null && !session.busy}
		<Tooltip.Provider delayDuration={300}>
			<Tooltip.Root>
				<!-- The trigger is the Badge itself, as a button, so that the keyboard reaches its tooltip. -->
				<Tooltip.Trigger
					class={cn(
						badgeVariants({ variant: 'outline' }),
						'cursor-default font-mono font-normal max-md:hidden',
						cacheText === 'cold' ? 'border-warning/40 text-warning' : 'text-muted-foreground'
					)}
					aria-label="Prompt cache: {cacheText}"
					data-cache-clock
				>
					<Hourglass />
					{cacheText}
				</Tooltip.Trigger>
				<Tooltip.Content side="top" class="max-w-64">
					{cacheText === 'cold'
						? 'The prompt cache has run out: the next request sends the conversation anew'
						: 'Time until the prompt cache runs out unless a request reads it'}
				</Tooltip.Content>
			</Tooltip.Root>
		</Tooltip.Provider>
	{/if}
</div>

<AlertDialog.Root open={confirmBypass} onOpenChange={(v) => !v && (confirmBypass = false)}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Use bypass?</AlertDialog.Title>
			<AlertDialog.Description>
				For the lead and every sub-agent. Bypass lifts every guard except deny rules and the guards
				against pushing, killing azazel and deleting system or home folders. Agents will edit files
				and run commands without asking.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" onclick={() => run(() => session.setMode('bypass'))}
				>Use bypass</Button
			>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
