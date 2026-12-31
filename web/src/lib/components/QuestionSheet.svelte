<script lang="ts">
	// Answers every kind of ui_request but `secrets` (SecretsSheet): ask, form, confirm, select, input, plan. The question is the
	// card's title; a choice is a RadioGroup or Checkboxes drawn as rows, and several questions are
	// taken one at a time ("1 of 3") with Back and Next, the answers kept while you move.
	import { onDestroy } from 'svelte';
	import type { OpenRequest } from '$lib/session/reduce';
	import type { Question } from '$lib/protocol';
	import { answerOf, emptyDraft, type Answer, type Draft } from '$lib/answers';
	import { viewport } from '$lib/media.svelte';
	import { cn } from '$lib/utils';
	import Prompt from './Prompt.svelte';
	import Markdown from './Markdown.svelte';
	import DiffView from './DiffView.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Textarea } from '$lib/components/ui/textarea';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import { Badge } from '$lib/components/ui/badge';
	import { Spinner } from '$lib/components/ui/spinner';
	import * as RadioGroup from '$lib/components/ui/radio-group';
	import * as Field from '$lib/components/ui/field';
	import * as Alert from '$lib/components/ui/alert';
	import * as CodeBlock from '$lib/components/ui/code-block';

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

	// One shape for everything the card shows: a list of questions.
	type Q = Question & { header?: string | null };
	const f = $derived(request.frame as unknown as Record<string, unknown> & { kind: string });
	const questions = $derived.by((): Q[] => {
		switch (f.kind) {
			case 'ask':
				return [f as unknown as Q];
			case 'form':
				return f.questions as Q[];
			case 'confirm':
				return [
					{ question: f.prompt as string, expects: 'confirm', options: [], multi: false } as Q
				];
			case 'select':
				return [
					{
						question: f.prompt as string,
						expects: 'select',
						options: f.options as string[],
						multi: false
					} as Q
				];
			case 'input':
				return [{ question: f.prompt as string, expects: 'text', options: [], multi: false } as Q];
			default:
				return [];
		}
	});
	const isPlan = $derived(f.kind === 'plan');
	const secret = $derived(f.kind === 'input' && f.secret === true);

	let drafts = $state<Draft[]>([]);
	let tab = $state(0);
	let feedback = $state('');
	let feedbackBox = $state<HTMLTextAreaElement | null>(null);
	let busy = $state(false);
	let sent = false;
	let error = $state<string | null>(null);

	$effect(() => {
		drafts = questions.map((q) => emptyDraft(q));
		tab = 0;
	});

	const q = $derived(questions[tab]);
	const d = $derived(drafts[tab]);
	const multiple = $derived(questions.length > 1);
	const last = $derived(tab >= questions.length - 1);
	const title = $derived(isPlan ? 'Approve this plan?' : (q?.question ?? ''));
	const agent = $derived(request.agent && request.agent !== 'lead' ? request.agent : undefined);
	// A finger gets the taller controls.
	const size = $derived(viewport.coarse ? 'lg' : 'default');
	const tall = $derived(viewport.coarse ? 'min-h-(--control-touch)' : 'min-h-(--control)');

	async function send(value: unknown) {
		if (busy) return;
		busy = true;
		error = null;
		try {
			await onanswer(value);
			sent = true;
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			busy = false;
		}
	}

	function submit() {
		if (f.kind === 'form') return send(drafts.map((dr, i) => answerOf(questions[i], dr)));
		const a: Answer = answerOf(questions[0], drafts[0]);
		if (f.kind === 'select') {
			const idx = a && Array.isArray(a) ? (f.options as string[]).indexOf(a[0]) : -1;
			return send(idx >= 0 ? idx : null);
		}
		return send(a);
	}

	function pick(opt: string) {
		if (!q || !d) return;
		if (q.expects === 'multiselect') {
			d.chosen = d.chosen.includes(opt) ? d.chosen.filter((o) => o !== opt) : [...d.chosen, opt];
		} else {
			d.chosen = [opt];
			d.text = '';
		}
	}
	/** Asking for changes needs the changes: without them the box takes the focus. */
	function revise() {
		const text = feedback.trim();
		if (text) void send(text);
		else feedbackBox?.focus();
	}

	const ready = $derived(
		isPlan ||
			(f.kind === 'form'
				? true // an open question may stay open
				: questions.length > 0 &&
					answerOf(questions[0], drafts[0] ?? emptyDraft(questions[0])) !== null)
	);
	const uid = $props.id();
	// The answer closed the request: the reader goes on in the composer, unless another one is open.
	onDestroy(() => {
		if (!sent) return;
		setTimeout(() => {
			if (!document.querySelector('[data-request]'))
				document.querySelector<HTMLElement>('[role=combobox][aria-label=Message]')?.focus();
		}, 100);
	});
</script>

<!-- One answer of a choice: a row as tall as a button, the mark, the words, and "suggested". -->
{#snippet choice(id: string, label: string, suggested: boolean, mark: import('svelte').Snippet)}
	<Field.Label for={id} class="font-normal">
		<Field.Field orientation="horizontal" class={cn('items-center gap-2.5 px-3! py-1.5!', tall)}>
			{@render mark()}
			<span class="min-w-0 flex-1 break-words">{label}</span>
			{#if suggested}
				<span class="shrink-0 text-(length:--text-label) text-muted-foreground">suggested</span>
			{/if}
		</Field.Field>
	</Field.Label>
{/snippet}

{#snippet body(q: Q, d: Draft)}
	<!-- A form names each of its questions in a word or two: which one of the steps this is. -->
	{#if multiple && q.header}
		<p
			class="-mt-1 text-(length:--text-label) font-medium text-muted-foreground"
			data-question-header
		>
			{q.header}
		</p>
	{/if}
	{#if q.context}
		<p class="whitespace-pre-wrap text-muted-foreground">{q.context}</p>
	{/if}
	{#if q.diff}
		<DiffView diff={q.diff} max={12} />
	{:else if q.code}
		<CodeBlock.Root size="sm" class="shrink-0">
			<CodeBlock.Content code={q.code} class="scroll-thin max-h-40" />
		</CodeBlock.Root>
	{/if}

	{#if q.expects === 'confirm'}
		<RadioGroup.Root
			class="gap-1.5"
			aria-label="Answer"
			disabled={!canControl}
			value={d.confirm === null ? '' : d.confirm ? 'yes' : 'no'}
			onValueChange={(v) => {
				d.confirm = v === 'yes';
				d.text = '';
			}}
			data-options
		>
			{#each [['yes', 'Yes'], ['no', 'No']] as [v, label] (v)}
				{#snippet mark()}<RadioGroup.Item value={v} id="{uid}-{v}" />{/snippet}
				{@render choice(`${uid}-${v}`, label, q.recommended === v, mark)}
			{/each}
		</RadioGroup.Root>
	{:else if q.expects === 'select'}
		<RadioGroup.Root
			class="gap-1.5"
			aria-label="Answer"
			disabled={!canControl}
			value={d.chosen[0] ?? ''}
			onValueChange={(v) => pick(v)}
			data-options
		>
			{#each q.options as opt, i (opt)}
				{#snippet mark()}<RadioGroup.Item value={opt} id="{uid}-o{i}" />{/snippet}
				{@render choice(`${uid}-o${i}`, opt, q.recommended === opt, mark)}
			{/each}
		</RadioGroup.Root>
	{:else if q.expects === 'multiselect'}
		<div class="grid gap-1.5" role="group" aria-label="Answers" data-options>
			{#each q.options as opt, i (opt)}
				{#snippet mark()}
					<Checkbox
						id="{uid}-o{i}"
						disabled={!canControl}
						checked={d.chosen.includes(opt)}
						onCheckedChange={() => pick(opt)}
					/>
				{/snippet}
				{@render choice(`${uid}-o${i}`, opt, q.recommended === opt, mark)}
			{/each}
		</div>
	{/if}

	{#if q.expects === 'text' || q.allow_freeform}
		<Input
			type={secret ? 'password' : 'text'}
			class={cn('shrink-0 px-3 max-md:text-[1rem]', viewport.coarse && 'h-(--control-touch)')}
			autocomplete="off"
			spellcheck="false"
			disabled={!canControl}
			aria-label={q.expects === 'text' ? 'Your answer' : 'Your own answer'}
			placeholder={q.expects === 'text' ? 'Type your answer' : 'Or type your own answer'}
			bind:value={d.text}
			onkeydown={(e) => {
				if (e.key !== 'Enter' || e.isComposing || !canControl) return;
				if (multiple && !last) tab++;
				else if (ready) void submit();
			}}
		/>
	{/if}
{/snippet}

<Prompt
	{title}
	from={agent}
	{position}
	{total}
	{onstep}
	focusKey={tab}
	data-request="ui"
	data-kind={f.kind}
>
	{#snippet badge()}
		{#if multiple}
			<span
				class="shrink-0 text-(length:--text-label) text-muted-foreground"
				data-question-step
				aria-label="Question {tab + 1} of {questions.length}">{tab + 1} of {questions.length}</span
			>
		{:else if !canControl}
			<Badge variant="secondary" class="self-center">View only</Badge>
		{/if}
	{/snippet}

	{#if isPlan}
		<p class="font-mono text-(length:--text-label) break-all text-muted-foreground">{f.path}</p>
		<div class="shrink-0 rounded-lg border bg-sunken px-3 py-2.5">
			<Markdown text={String(f.plan)} />
		</div>
		{#if canControl}
			<Textarea
				bind:ref={feedbackBox}
				bind:value={feedback}
				rows={2}
				class="min-h-0 shrink-0 resize-none px-3 py-2 max-md:text-[1rem]"
				placeholder="What should change?"
				aria-label="Feedback on the plan"
				disabled={busy}
			/>
		{/if}
	{:else if q && d}
		{@render body(q, d)}
	{/if}
	{#if error}
		<Alert.Root variant="destructive" role="alert">
			<Alert.Description>{error}</Alert.Description>
		</Alert.Root>
	{/if}
	{#if !canControl}
		<p class="flex items-center gap-2.5 text-muted-foreground">
			<Spinner aria-hidden="true" />Waiting for someone with a control link
		</p>
	{/if}

	{#snippet actions()}
		{#if !canControl}
			<!-- A view link answers nothing. -->
		{:else if isPlan}
			<div class="flex flex-wrap gap-1.5 max-sm:flex-col">
				<Button {size} class="px-3.5 font-semibold" disabled={busy} onclick={() => send(true)}
					>Approve plan</Button
				>
				<Button {size} variant="outline" class="px-3.5" disabled={busy} onclick={revise}
					>Ask for changes</Button
				>
			</div>
		{:else}
			<div class="flex flex-wrap items-center justify-between gap-1.5">
				<div class="flex gap-1.5">
					{#if multiple}
						<Button
							{size}
							variant="outline"
							class="px-3.5"
							disabled={busy || tab === 0}
							onclick={() => tab--}>Back</Button
						>
					{/if}
					<Button
						{size}
						variant="ghost"
						class="px-3.5 text-muted-foreground"
						disabled={busy}
						onclick={() => send(null)}>Dismiss</Button
					>
				</div>
				{#if multiple && !last}
					<Button {size} class="px-4.5 font-semibold" disabled={busy} onclick={() => tab++}
						>Next</Button
					>
				{:else}
					<Button
						{size}
						class="px-4.5 font-semibold"
						disabled={busy || !ready}
						onclick={() => void submit()}>Send answer</Button
					>
				{/if}
			</div>
		{/if}
	{/snippet}
</Prompt>
