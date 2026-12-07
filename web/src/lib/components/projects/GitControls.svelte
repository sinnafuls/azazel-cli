<script lang="ts">
	// The branch row of the Git panel on `azazel serve`, for a session whose folder is a project of
	// the workspaces: a branch switcher with New branch, and Fetch, Pull, Push and Open pull request.
	// Push and the pull request change GitHub, so each asks first. Loaded by GitPanel only on a
	// server with accounts; elsewhere, or outside a project, the panel's read-only box (`fallback`)
	// stays.
	import { onMount, type Snippet } from 'svelte';
	import { api, type Branches, type ProjectRow } from '$lib/api';
	import type { GitStatus } from '$lib/protocol';
	import { branchNameProblem, projectFor } from '$lib/projects';
	import { toasts } from '$lib/toasts.svelte';
	import { viewport } from '$lib/media.svelte';
	import Sheet from '$lib/components/Sheet.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Textarea } from '$lib/components/ui/textarea';
	import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import GitBranchPlus from '@lucide/svelte/icons/git-branch-plus';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import ArrowDownToLine from '@lucide/svelte/icons/arrow-down-to-line';
	import ArrowUpFromLine from '@lucide/svelte/icons/arrow-up-from-line';
	import ExternalLink from '@lucide/svelte/icons/external-link';

	let {
		cwd,
		status,
		fallback,
		onchanged
	}: {
		cwd: string;
		status: GitStatus;
		/** The read-only branch box, shown until the project is known and when there is none. */
		fallback: Snippet<[GitStatus]>;
		onchanged: () => void;
	} = $props();

	let project = $state<ProjectRow | null | undefined>(undefined);
	let branches = $state.raw<Branches | null>(null);
	let busy = $state<string | null>(null);
	let error = $state('');

	onMount(async () => {
		try {
			const [rows, listing] = await Promise.all([api.projects(), api.folders()]);
			const root = listing.folders.find((f) => f.kind === 'root')?.path;
			project = root ? projectFor(cwd, root, rows) : null;
			if (project && !project.git) project = null;
			if (project) await loadBranches();
		} catch {
			project = null;
		}
	});
	async function loadBranches() {
		if (!project) return;
		try {
			branches = await api.projectBranches(project.id);
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		}
	}

	/** Runs one operation; its failure is said under the row, as the server put it. */
	async function run(op: 'branch' | 'switch' | 'fetch' | 'pull' | 'push', args = {}, done = '') {
		if (!project || busy) return false;
		busy = op;
		error = '';
		try {
			await api.projectGit(project.id, op, args);
			if (done) toasts.push(done, 'success');
			onchanged();
			await loadBranches();
			return true;
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			return false;
		} finally {
			busy = null;
		}
	}

	const current = $derived(branches?.current ?? status.branch ?? null);
	const label = $derived(
		status.detached ? `detached at ${status.head ?? ''}` : (current ?? 'no commits')
	);
	const touch = $derived(viewport.coarse);
	const btn = $derived(touch ? 'lg' : 'sm');
	const icon = $derived(touch ? 'icon-lg' : 'icon-sm');
	const tall = $derived(touch ? 'h-(--control-touch)' : 'h-(--control-sm)');

	// New branch
	let naming = $state(false);
	let name = $state('');
	const nameProblem = $derived(name ? branchNameProblem(name) : null);

	// Push: asked first.
	let pushing = $state(false);

	// Open pull request: the form, then a step that says what will happen on GitHub.
	let pr = $state<'form' | 'confirm' | null>(null);
	let title = $state('');
	let body = $state('');
	let prError = $state('');
	let prUrl = $state('');
	function openPr() {
		title = body = prError = prUrl = '';
		pr = 'form';
	}
	async function sendPr() {
		if (!project || busy) return;
		busy = 'pr';
		prError = '';
		try {
			const r = await api.projectGit<{ url: string }>(project.id, 'pr', {
				title: title.trim(),
				body
			});
			prUrl = r.url;
		} catch (e) {
			prError = e instanceof Error ? e.message : String(e);
			pr = 'form';
		} finally {
			busy = null;
		}
	}
</script>

{#if !project}
	{@render fallback(status)}
{:else}
	<div class="flex flex-col gap-1.5 pb-2" data-git-status data-git-controls>
		<div class="flex items-center gap-1.5">
			<DropdownMenu.Root onOpenChange={(o) => o && void loadBranches()}>
				<DropdownMenu.Trigger>
					{#snippet child({ props })}
						<button
							{...props}
							type="button"
							class="flex min-w-0 flex-1 items-center gap-2 rounded-lg border pr-2 pl-2.5 text-left outline-none hover:bg-accent focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50 {tall}"
							aria-label="Branch {label}, switch or make a branch"
							disabled={!!busy}
							data-branch-switcher
						>
							<GitBranch class="size-3.5 shrink-0 text-muted-foreground" />
							<span class="min-w-0 flex-1 truncate font-mono text-(length:--text-label)"
								>{label}</span
							>
							<ChevronDown class="size-3.5 shrink-0 text-muted-foreground" />
						</button>
					{/snippet}
				</DropdownMenu.Trigger>
				<DropdownMenu.Content
					align="start"
					class="max-h-80 w-(--bits-dropdown-menu-anchor-width) min-w-56 p-1.5"
				>
					<DropdownMenu.Label class="text-xs text-muted-foreground">Switch to</DropdownMenu.Label>
					<DropdownMenu.RadioGroup
						value={current ?? ''}
						onValueChange={(v) => {
							if (v && v !== current) void run('switch', { name: v }, `Switched to ${v}.`);
						}}
					>
						{#each branches?.branches ?? [] as b (b)}
							<DropdownMenu.RadioItem
								value={b}
								closeOnSelect
								class="font-mono text-(length:--text-label) pointer-coarse:min-h-(--control-touch)"
								>{b}</DropdownMenu.RadioItem
							>
						{/each}
					</DropdownMenu.RadioGroup>
					<DropdownMenu.Separator class="mx-1 my-1.25" />
					<DropdownMenu.Item
						class="pointer-coarse:min-h-(--control-touch)"
						onSelect={() => {
							name = '';
							naming = true;
						}}
					>
						<GitBranchPlus class="text-muted-foreground" />New branch…
					</DropdownMenu.Item>
				</DropdownMenu.Content>
			</DropdownMenu.Root>
			{#if status.upstream}
				<div
					class="flex shrink-0 items-center rounded-lg border px-2.5 font-mono text-xs text-muted-foreground {tall}"
					title={status.upstream}
				>
					<span aria-hidden="true">↑{status.ahead} ↓{status.behind}</span><span class="sr-only"
						>{status.ahead} ahead, {status.behind} behind {status.upstream}</span
					>
				</div>
			{/if}
		</div>
		<div class="flex items-center gap-1.5" role="group" aria-label="Remote">
			<Button
				variant="outline"
				size={btn}
				class="flex-1"
				disabled={!!busy}
				onclick={() => run('fetch', {}, 'Fetched.')}
				><RefreshCw class={busy === 'fetch' ? 'animate-spin' : ''} />Fetch</Button
			>
			<Button
				variant="outline"
				size={btn}
				class="flex-1"
				disabled={!!busy}
				onclick={() => run('pull', {}, 'Pulled.')}
				><ArrowDownToLine />{busy === 'pull' ? 'Pulling…' : 'Pull'}</Button
			>
			<Button
				variant="outline"
				size={btn}
				class="flex-1"
				disabled={!!busy || status.detached}
				onclick={() => (pushing = true)}
				><ArrowUpFromLine />{busy === 'push' ? 'Pushing…' : 'Push'}</Button
			>
			<Button
				variant="outline"
				size={icon}
				aria-label="Open a pull request"
				title="Open a pull request"
				disabled={!!busy || status.detached}
				onclick={openPr}
				data-open-pr><GitPullRequest /></Button
			>
		</div>
		{#if error}<p class="px-0.5 text-sm text-destructive" role="alert">{error}</p>{/if}
	</div>

	<AlertDialog.Root open={pushing} onOpenChange={(o) => (pushing = o)}>
		<AlertDialog.Content>
			<AlertDialog.Header>
				<AlertDialog.Title>Push {current ?? 'this branch'} to GitHub?</AlertDialog.Title>
				<AlertDialog.Description>
					{status.upstream
						? `Its commits are sent to ${status.upstream}, where everyone with access sees them.`
						: 'The branch is new on GitHub: it is sent to origin and tracked from now on.'}
				</AlertDialog.Description>
			</AlertDialog.Header>
			<AlertDialog.Footer>
				<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
				<AlertDialog.Action
					onclick={() => {
						pushing = false;
						void run('push', {}, `Pushed ${current ?? 'the branch'}.`);
					}}>Push</AlertDialog.Action
				>
			</AlertDialog.Footer>
		</AlertDialog.Content>
	</AlertDialog.Root>

	<Sheet
		open={naming}
		title="New branch"
		subtitle="Made from {label} and switched to"
		onclose={() => (naming = false)}
		data-branch-sheet
	>
		<form
			id="new-branch"
			class="flex flex-col gap-2 pt-1"
			onsubmit={async (e) => {
				e.preventDefault();
				if (!name || nameProblem) return;
				if (await run('branch', { name }, `Made ${name} and switched to it.`)) naming = false;
			}}
		>
			<label for="branch-name" class="text-sm font-medium">Name</label>
			<Input
				id="branch-name"
				class="font-mono pointer-coarse:h-(--control-touch)"
				bind:value={name}
				autocomplete="off"
				autocapitalize="off"
				spellcheck="false"
				placeholder="feature/my-change"
				aria-invalid={nameProblem ? 'true' : undefined}
			/>
			{#if nameProblem || (naming && error)}
				<p class="text-(length:--text-label) text-destructive" role="alert">
					{nameProblem ?? error}
				</p>
			{/if}
		</form>
		{#snippet footer()}
			<Button
				type="submit"
				form="new-branch"
				size={touch ? 'lg' : 'default'}
				disabled={!name || !!nameProblem || !!busy}
				>{busy === 'branch' ? 'Making…' : 'Make branch'}</Button
			>
		{/snippet}
	</Sheet>

	<Sheet
		open={pr !== null}
		title={prUrl ? 'Pull request opened' : 'Open a pull request'}
		subtitle="From {current ?? 'this branch'} into the default branch"
		onclose={busy === 'pr' ? undefined : () => (pr = null)}
		dismissible={busy !== 'pr'}
		onback={pr === 'confirm' && !prUrl && busy !== 'pr' ? () => (pr = 'form') : undefined}
		data-pr-sheet
	>
		{#if prUrl}
			<p class="pt-1 text-sm">
				It is on GitHub now:
				<a
					class="inline-flex items-center gap-1 font-mono break-all underline underline-offset-2"
					href={prUrl}
					target="_blank"
					rel="noopener noreferrer">{prUrl} <ExternalLink class="size-3.5 shrink-0" /></a
				>
			</p>
		{:else if pr === 'confirm'}
			<div class="flex flex-col gap-2 pt-1 text-sm">
				<p>
					This opens a pull request on GitHub, where everyone with access to the repository sees it.
					Commit your changes first: a branch with uncommitted changes is refused.
				</p>
				<p class="rounded-lg border bg-sunken px-3 py-2 font-medium break-words">{title.trim()}</p>
			</div>
		{:else}
			<form
				id="open-pr"
				class="flex flex-col gap-3 pt-1"
				onsubmit={(e) => {
					e.preventDefault();
					if (title.trim()) pr = 'confirm';
				}}
			>
				<div class="flex flex-col gap-2">
					<label for="pr-title" class="text-sm font-medium">Title</label>
					<Input
						id="pr-title"
						class="pointer-coarse:h-(--control-touch)"
						maxlength={256}
						bind:value={title}
						autocomplete="off"
					/>
				</div>
				<div class="flex flex-col gap-2">
					<label for="pr-body" class="text-sm font-medium">Description</label>
					<Textarea id="pr-body" class="min-h-28" maxlength={20000} bind:value={body} />
				</div>
			</form>
		{/if}
		{#if prError}<p class="pt-2 text-sm text-destructive" role="alert">{prError}</p>{/if}
		{#snippet footer()}
			{#if prUrl}
				<Button size={touch ? 'lg' : 'default'} onclick={() => (pr = null)}>Done</Button>
			{:else if pr === 'confirm'}
				<Button size={touch ? 'lg' : 'default'} disabled={busy === 'pr'} onclick={sendPr}
					>{busy === 'pr' ? 'Opening…' : 'Open on GitHub'}</Button
				>
			{:else}
				<Button
					type="submit"
					form="open-pr"
					size={touch ? 'lg' : 'default'}
					disabled={!title.trim()}>Review</Button
				>
			{/if}
		{/snippet}
	</Sheet>
{/if}
