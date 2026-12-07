<script lang="ts">
	// The git views inside the Code tab, read-only: Changes (the files git sees as a tree, with
	// staged/unstaged state and +/-, a folder rolling up its files) and History (commits beside a
	// lane graph; a commit opens its files and their diffs). A patch is fetched only when its file
	// is expanded; the file list shows 200 rows, then 300 more.
	import { untrack, type Snippet } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import type { Session } from '$lib/session/session.svelte';
	import type { GitCommit, GitCommitDetail, GitFileStatus, GitStatus } from '$lib/protocol';
	import {
		buildTree,
		canCommit,
		canStage,
		canUnstage,
		filesUnder,
		stagedCount,
		graph,
		morePage,
		rows as treeRows,
		FIRST_PAGE,
		type FileState
	} from '$lib/code/git';
	import DiffView from '$lib/components/DiffView.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Textarea } from '$lib/components/ui/textarea';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import { Label } from '$lib/components/ui/label';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import { Skeleton } from '$lib/components/ui/skeleton';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Plus from '@lucide/svelte/icons/plus';
	import Minus from '@lucide/svelte/icons/minus';
	import Undo2 from '@lucide/svelte/icons/undo-2';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import { app } from '$lib/app.svelte';
	import { viewport } from '$lib/media.svelte';
	import { api } from '$lib/api';
	import { projectFor } from '$lib/projects';
	import Sparkles from '@lucide/svelte/icons/sparkles';

	let {
		session,
		mode,
		active = true,
		onopen,
		notrepo,
		canWrite = false
	}: {
		session: Session;
		mode: 'changes' | 'history';
		active?: boolean;
		onopen?: (path: string) => void;
		/** Shown in place of the Changes view outside a repository. */
		notrepo?: Snippet;
		/** Control links may stage, discard and commit; view links see no buttons. */
		canWrite?: boolean;
	} = $props();

	let error = $state<string | null>(null);
	const fail = (e: unknown) => (error = e instanceof Error ? e.message : String(e));
	const notRepo = $derived(error?.startsWith('not_a_repo') ?? false);

	const LABEL: Record<FileState, string> = {
		conflicted: 'Conflict',
		partial: 'Partly staged',
		unstaged: 'Unstaged',
		staged: 'Staged',
		untracked: 'New'
	};
	const TONE: Record<FileState, string> = {
		conflicted: 'text-destructive',
		partial: 'text-warning',
		unstaged: 'text-muted-foreground',
		staged: 'text-success',
		untracked: 'text-muted-foreground'
	};

	// Changes
	let status = $state.raw<GitStatus | null>(null);
	const closed = new SvelteSet<string>();
	let limit = $state(FIRST_PAGE);
	let openFile = $state<string | null>(null);
	let patch = $state<string | null>(null);
	let patchError = $state(false);
	let seq = 0;
	async function loadStatus() {
		const mine = ++seq;
		try {
			const r = await session.gitStatus();
			if (mine !== seq) return;
			status = r;
			error = null;
		} catch (e) {
			fail(e);
		}
		const was = openFile;
		if (was && status?.files.some((f) => f.path === was)) await toggle(was, true);
	}
	async function toggle(path: string, keep = false) {
		if (!keep && openFile === path) {
			openFile = null;
			return;
		}
		openFile = path;
		patch = null;
		patchError = false;
		try {
			const r = await session.sessionDiff(path);
			if (openFile === path) patch = r.patch ?? '';
		} catch (e) {
			if (openFile !== path) return;
			patchError = true;
			patch = e instanceof Error ? e.message : String(e);
		}
	}
	$effect(() => {
		void session.writes;
		if (active && mode === 'changes') untrack(() => void loadStatus());
	});
	const tree = $derived(buildTree(status?.files ?? []));
	const all = $derived(treeRows(tree, closed));
	const shown = $derived(all.slice(0, limit));
	function fold(path: string) {
		if (!closed.delete(path)) closed.add(path);
	}

	// Writing: stage, unstage, discard and commit. Each action refreshes the status.
	let writeError = $state<string | null>(null);
	let working = $state(false);
	async function act(run: () => Promise<unknown>) {
		working = true;
		writeError = null;
		try {
			await run();
		} catch (e) {
			writeError = e instanceof Error ? e.message : String(e);
		} finally {
			working = false;
		}
		await loadStatus();
	}
	const filesOf = (path: string) => filesUnder(status?.files ?? [], path);
	const stagedN = $derived(stagedCount(status?.files ?? []));
	const planMode = $derived(session.state?.mode === 'plan');
	// The files the dialog names, captured when it opens: what is sent is what the user read.
	let discarding = $state<GitFileStatus[] | null>(null);
	const discardsNew = $derived((discarding ?? []).some((f) => f.index === '?'));
	async function discard(files: GitFileStatus[], untracked: boolean) {
		await act(async () => {
			for (let i = 0; i < files.length; i += 500)
				await session.gitDiscard(
					files.slice(i, i + 500).map((f) => f.path),
					untracked
				);
		});
	}
	// Amend needs a commit; ticking it brings the last message in to be edited.
	async function onAmend(on: boolean) {
		if (!on) return;
		try {
			const last = (await session.gitLog(undefined, 0, 1)).commits[0];
			if (!last) return;
			const shown = await session.gitShow(last.hash);
			if (!message.trim())
				message = shown.body
					? `${last.subject}

${shown.body}`
					: last.subject;
		} catch {
			// The message stays as typed; Commit reports a real problem.
		}
	}
	let message = $state('');
	// Write message: the server's small model drafts it from the staged (else all) changes. Only
	// on `azazel serve`, for a folder that is a project; typed text is replaced after asking.
	const canDraft = $derived(canWrite && app.accounts && app.fullAccess && !!session.state?.cwd);
	let drafting = $state(false);
	let replacing = $state<string | null>(null);
	async function draftMessage() {
		const cwd = session.state?.cwd;
		if (!cwd || drafting) return;
		drafting = true;
		writeError = null;
		try {
			const [rows, listing] = await Promise.all([api.projects(), api.folders()]);
			const root = listing.folders.find((f) => f.kind === 'root')?.path;
			const project = root ? projectFor(cwd, root, rows) : null;
			if (!project?.git) throw new Error('This folder is not a project of the workspaces.');
			const r = await api.projectGit<{ message: string }>(project.id, 'message');
			if (message.trim() && message.trim() !== r.message) replacing = r.message;
			else message = r.message;
		} catch (e) {
			writeError = e instanceof Error ? e.message : String(e);
		} finally {
			drafting = false;
		}
	}
	let amend = $state(false);
	async function commit() {
		await act(async () => {
			await session.gitCommit(message, amend);
			message = '';
			amend = false;
			session.writes++;
		});
	}

	// History
	let commits = $state.raw<GitCommit[]>([]);
	let more = $state(false);
	let loadedLog = $state(false);
	let loadingMore = $state(false);
	const lanes = $derived(graph(commits));
	// Pages count from the first page's top commit, which stays pinned while the history grows.
	let logSeq = 0;
	let top: string | undefined;
	async function loadLog(append = false) {
		if (append && loadingMore) return;
		const mine = ++logSeq;
		loadingMore = true;
		try {
			// A refresh keeps the depth already loaded.
			const r = append
				? await session.gitLog(top, commits.length)
				: await session.gitLog(undefined, 0, Math.min(200, Math.max(50, commits.length)));
			if (mine !== logSeq) return;
			if (append) {
				const had = new Set(commits.map((c) => c.hash));
				commits = [...commits, ...r.commits.filter((c) => !had.has(c.hash))];
			} else {
				commits = r.commits;
				top = r.commits[0]?.hash;
			}
			more = r.more;
			error = null;
		} catch (e) {
			if (mine === logSeq) fail(e);
		} finally {
			if (mine === logSeq) {
				loadedLog = true;
				loadingMore = false;
			}
		}
	}
	$effect(() => {
		void session.writes;
		if (active && mode === 'history') untrack(() => void loadLog());
	});
	let detail = $state.raw<GitCommitDetail | null>(null);
	let commitFile = $state<string | null>(null);
	let commitPatch = $state<string | null>(null);
	let commitPatchError = $state(false);
	async function openCommit(c: GitCommit) {
		detail = null;
		commitFile = null;
		try {
			detail = await session.gitShow(c.hash);
			error = null;
		} catch (e) {
			fail(e);
		}
	}
	async function toggleCommitFile(path: string) {
		if (commitFile === path) {
			commitFile = null;
			return;
		}
		const hash = detail?.commit.hash;
		if (!hash) return;
		commitFile = path;
		commitPatch = null;
		commitPatchError = false;
		try {
			const r = await session.gitShow(hash, path);
			if (commitFile === path) commitPatch = r.patch ?? '';
		} catch (e) {
			if (commitFile !== path) return;
			commitPatchError = true;
			commitPatch = e instanceof Error ? e.message : String(e);
		}
	}
	const when = (iso: string) =>
		new Date(iso).toLocaleDateString(undefined, { dateStyle: 'medium' });

	const ROW = 44;
	const LANE = 14;
	const x = (lane: number) => LANE / 2 + lane * LANE;
	const COLORS = [
		'var(--primary)',
		'var(--success)',
		'var(--chart-2)',
		'var(--warning)',
		'var(--chart-1)',
		'var(--chart-3)'
	];
	// Lanes past this are not drawn, so the row keeps room for the subject.
	const MAX_LANES = 8;
	const color = (lane: number) => COLORS[lane % COLORS.length];
</script>

{#snippet skeleton()}
	<div class="flex flex-col gap-2 p-2" role="status" aria-label="Loading">
		{#each [0, 1, 2, 3] as i (i)}<Skeleton class="h-8 w-full" />{/each}
	</div>
{/snippet}

<!-- The branch in a box as tall as a small control, and beside it how far it is from its upstream.
     Neither is a button here: on `azazel remote` the page does not push, pull or switch branches. -->
{#snippet branchBox(status: GitStatus)}
	<div class="flex items-center gap-1.5 pb-2" data-git-status>
		<div class="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg border pr-2 pl-2.5">
			<GitBranch class="size-3.5 shrink-0 text-muted-foreground" />
			<span class="min-w-0 truncate font-mono text-(length:--text-label)"
				>{status.detached
					? `detached at ${status.head ?? ''}`
					: (status.branch ?? 'no commits')}</span
			>
		</div>
		{#if status.upstream}
			<div
				class="flex h-8 shrink-0 items-center rounded-lg border px-2.5 font-mono text-xs text-muted-foreground"
				title={status.upstream}
			>
				<span aria-hidden="true">↑{status.ahead} ↓{status.behind}</span><span class="sr-only"
					>{status.ahead} ahead, {status.behind} behind {status.upstream}</span
				>
			</div>
		{/if}
	</div>
{/snippet}

{#if error && !notRepo}<p class="p-2 text-sm text-destructive" role="alert">{error}</p>{/if}
{#if notRepo}
	{#if notrepo && mode === 'changes'}{@render notrepo()}{:else}
		<p class="p-2 text-sm text-muted-foreground">This folder is not in a git repository.</p>
	{/if}
{:else if mode === 'changes'}
	{#if !status}
		{#if !error}{@render skeleton()}{/if}
	{:else}
		{#if canWrite && app.accounts && app.fullAccess && session.state?.cwd}
			<!-- On `azazel serve` a project of the workspaces gets branch and remote controls, loaded
			     when first needed; until then, and outside a project, the read-only box. -->
			{#await import('$lib/components/projects/GitControls.svelte')}
				{@render branchBox(status)}
			{:then m}
				<m.default
					cwd={session.state.cwd}
					{status}
					fallback={branchBox}
					onchanged={() => {
						session.writes++;
					}}
				/>
			{/await}
		{:else}
			{@render branchBox(status)}
		{/if}
		{#if writeError}<p class="px-2 pb-2 text-sm text-destructive" role="alert">{writeError}</p>{/if}
		{#if status.files.length === 0}
			<p class="p-2 text-sm text-muted-foreground">Nothing has changed yet.</p>
		{/if}
		{#if status.truncated}<p class="px-2 pb-2 text-xs text-muted-foreground">
				Only the first {status.files.length} changed files are listed.
			</p>{/if}
		<ul class="flex flex-col gap-px">
			{#each shown as { node, depth } (node.path + node.dir)}
				<li aria-level={depth + 1} class="flex flex-wrap items-center">
					<button
						type="button"
						class="flex h-8.5 min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left text-sm hover:bg-accent pointer-coarse:max-md:h-11"
						style="padding-left: {depth * 12 + 8}px"
						aria-expanded={node.dir ? !closed.has(node.path) : openFile === node.path}
						onclick={() => (node.dir ? fold(node.path) : toggle(node.path))}
					>
						{#if node.dir}
							{#if closed.has(node.path)}<ChevronRight class="size-4 shrink-0" />{:else}<ChevronDown
									class="size-4 shrink-0"
								/>{/if}
						{/if}
						<span class="min-w-0 flex-1 truncate" title={node.path}
							>{node.name}{node.dir ? '/' : ''}</span
						>
						<span class="shrink-0 text-xs {TONE[node.state]}">{LABEL[node.state]}</span>
						<span class="num shrink-0 text-xs text-success">+{node.added}</span>
						<span class="num shrink-0 text-xs text-destructive">−{node.removed}</span>
					</button>
					{#if canWrite}
						<div class="flex shrink-0 gap-1">
							{#if canStage(filesOf(node.path))}<Button
									variant="outline"
									size="icon-sm"
									class="pointer-coarse:max-md:size-(--control-touch)"
									disabled={working || planMode}
									aria-label="Stage {node.path}"
									onclick={() => act(() => session.gitStage([node.path]))}
									title="Stage"><Plus /></Button
								>{/if}
							{#if canUnstage(filesOf(node.path))}<Button
									variant="outline"
									size="icon-sm"
									class="pointer-coarse:max-md:size-(--control-touch)"
									disabled={working || planMode}
									aria-label="Unstage {node.path}"
									onclick={() => act(() => session.gitUnstage([node.path]))}
									title="Unstage"><Minus /></Button
								>{/if}
							{#if canStage(filesOf(node.path))}<Button
									variant="outline"
									size="icon-sm"
									class="pointer-coarse:max-md:size-(--control-touch)"
									disabled={working || planMode || session.busy}
									aria-label="Discard {node.path}"
									onclick={() => (discarding = filesOf(node.path))}
									title="Discard"><Undo2 /></Button
								>{/if}
						</div>
					{/if}
					{#if !node.dir && openFile === node.path}
						<div class="my-1 w-full" data-code-diff>
							{#if patch === null}{@render skeleton()}
							{:else if patchError}<p class="p-2 text-xs text-destructive" role="alert">{patch}</p>
							{:else if patch}<DiffView diff={patch} file={node.path} />
							{:else}<p class="p-2 text-xs text-muted-foreground">No patch to show.</p>{/if}
							{#if onopen}<Button
									variant="outline"
									size="sm"
									class="mt-1"
									onclick={() => onopen(node.path)}>Open the file</Button
								>{/if}
						</div>
					{/if}
				</li>
			{/each}
		</ul>
		{#if all.length > shown.length}
			<Button
				variant="outline"
				size="sm"
				class="mt-2 w-full"
				onclick={() => (limit = morePage(limit))}
				>Show more ({all.length - shown.length} left)</Button
			>
		{/if}
		{#if canWrite}
			<form
				class="mt-3 flex flex-col gap-2 border-t pt-3"
				data-git-commit
				onsubmit={(e) => {
					e.preventDefault();
					void commit();
				}}
			>
				<Textarea
					id="git-message"
					rows={2}
					aria-label="Commit message"
					placeholder="Commit message"
					class="min-h-14 resize-none"
					bind:value={message}
				/>
				<div class="flex flex-wrap items-center gap-x-3 gap-y-2">
					{#if status?.head}
						<div class="flex items-center gap-2">
							<Checkbox
								id="git-amend"
								bind:checked={amend}
								onCheckedChange={(on) => void onAmend(on === true)}
							/>
							<Label for="git-amend">Amend the last commit</Label>
						</div>
					{/if}
					{#if canDraft}
						<Button
							type="button"
							variant="outline"
							size={viewport.coarse ? 'lg' : 'sm'}
							data-git-draft
							disabled={drafting || working || planMode}
							onclick={() => void draftMessage()}
						>
							<Sparkles />{drafting ? 'Writing…' : 'Write message'}
						</Button>
					{/if}
					<Button
						type="submit"
						size="sm"
						class="min-w-32 flex-1 pointer-coarse:max-md:h-(--control-touch) bg-primary text-primary-foreground hover:bg-[color-mix(in_oklab,var(--primary),var(--foreground)_12%)]"
						disabled={working || planMode || !canCommit(message, stagedN, amend)}
						>Commit{stagedN ? ` ${stagedN} file${stagedN === 1 ? '' : 's'}` : ''}</Button
					>
				</div>
			</form>
			<AlertDialog.Root
				open={replacing !== null}
				onOpenChange={(o) => {
					if (!o) replacing = null;
				}}
			>
				<AlertDialog.Content>
					<AlertDialog.Header>
						<AlertDialog.Title>Replace your message?</AlertDialog.Title>
						<AlertDialog.Description>
							The written message replaces the text in the box.
						</AlertDialog.Description>
					</AlertDialog.Header>
					<AlertDialog.Footer>
						<AlertDialog.Cancel>Keep mine</AlertDialog.Cancel>
						<AlertDialog.Action
							onclick={() => {
								if (replacing !== null) message = replacing;
								replacing = null;
							}}>Replace</AlertDialog.Action
						>
					</AlertDialog.Footer>
				</AlertDialog.Content>
			</AlertDialog.Root>
			<AlertDialog.Root
				open={discarding !== null}
				onOpenChange={(o) => {
					if (!o) discarding = null;
				}}
			>
				<AlertDialog.Content>
					<AlertDialog.Header>
						<AlertDialog.Title>Discard changes?</AlertDialog.Title>
						<AlertDialog.Description>
							{discardsNew
								? 'New files are deleted and changes are thrown away. This cannot be undone.'
								: 'Changes are thrown away. This cannot be undone.'}
						</AlertDialog.Description>
					</AlertDialog.Header>
					<ul class="max-h-40 overflow-y-auto font-mono text-xs">
						{#each (discarding ?? []).slice(0, 20) as f (f.path)}<li class="truncate">
								{f.path}
							</li>{/each}
						{#if (discarding?.length ?? 0) > 20}<li>
								and {(discarding?.length ?? 0) - 20} more
							</li>{/if}
					</ul>
					<AlertDialog.Footer>
						<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
						<AlertDialog.Action
							disabled={working}
							onclick={() => {
								const files = discarding;
								discarding = null;
								if (files)
									void discard(
										files,
										files.some((f) => f.index === '?')
									);
							}}>Discard</AlertDialog.Action
						>
					</AlertDialog.Footer>
				</AlertDialog.Content>
			</AlertDialog.Root>
		{/if}
	{/if}
{:else if detail}
	<div class="flex items-center gap-2 pb-2">
		<Button
			variant="ghost"
			size="icon-sm"
			class="pointer-coarse:max-md:size-(--control-touch)"
			aria-label="Back to the history"
			onclick={() => (detail = null)}><ArrowLeft /></Button
		>
		<span class="min-w-0 flex-1 truncate text-sm" data-commit-subject>{detail.commit.subject}</span>
	</div>
	<p class="px-2 pb-2 text-xs text-muted-foreground">
		<span class="font-mono">{detail.commit.short}</span> · {detail.commit.author} · {when(
			detail.commit.date
		)}
	</p>
	{#if detail.body}<p class="px-2 pb-2 text-xs whitespace-pre-wrap">{detail.body}</p>{/if}
	<ul class="flex flex-col gap-0.5">
		{#each detail.files as f (f.path)}
			<li>
				<button
					type="button"
					class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-accent"
					aria-expanded={commitFile === f.path}
					onclick={() => toggleCommitFile(f.path)}
				>
					<Badge variant="outline" class="font-mono">{f.status}</Badge>
					<span class="min-w-0 flex-1 truncate font-mono text-xs" title={f.path}>{f.path}</span>
					<span class="shrink-0 text-xs tabular-nums text-muted-foreground"
						>+{f.added} −{f.removed}</span
					>
				</button>
				{#if commitFile === f.path}
					<div class="my-1" data-commit-diff>
						{#if commitPatch === null}{@render skeleton()}
						{:else if commitPatchError}<p class="p-2 text-xs text-destructive" role="alert">
								{commitPatch}
							</p>
						{:else if commitPatch}<DiffView diff={commitPatch} file={f.path} />
						{:else}<p class="p-2 text-xs text-muted-foreground">No patch to show.</p>{/if}
					</div>
				{/if}
			</li>
		{/each}
	</ul>
{:else if !loadedLog}
	{@render skeleton()}
{:else}
	{#if commits.length === 0 && !error}<p class="p-2 text-sm text-muted-foreground">
			No commits yet.
		</p>{/if}
	<ul data-git-log>
		{#each commits as c, i (c.hash)}
			{@const g = lanes.rows[i]}
			<li>
				<button
					type="button"
					class="flex w-full items-center gap-1 rounded-md pr-2 text-left hover:bg-accent"
					style="height: {ROW}px"
					onclick={() => openCommit(c)}
				>
					<svg
						width={Math.min(lanes.lanes, MAX_LANES) * LANE}
						height={ROW}
						class="shrink-0"
						aria-hidden="true"
						data-lanes
					>
						{#each g.passing as p (p)}
							<line x1={x(p)} y1="0" x2={x(p)} y2={ROW} stroke={color(p)} stroke-width="2" />
						{/each}
						{#each g.incoming as p (p)}
							<line
								x1={x(p)}
								y1="0"
								x2={x(g.col)}
								y2={ROW / 2}
								stroke={color(p)}
								stroke-width="2"
							/>
						{/each}
						{#each g.outgoing as p (p)}
							<line
								x1={x(g.col)}
								y1={ROW / 2}
								x2={x(p)}
								y2={ROW}
								stroke={color(p)}
								stroke-width="2"
							/>
						{/each}
						<circle cx={x(g.col)} cy={ROW / 2} r="4" fill={color(g.col)} />
					</svg>
					<span class="flex min-w-0 flex-1 flex-col">
						<span class="truncate text-sm">{c.subject}</span>
						<span class="truncate text-xs text-muted-foreground"
							><span class="font-mono">{c.short}</span> · {c.author} · {when(c.date)}</span
						>
					</span>
					{#each c.refs.slice(0, 2) as r (r)}<Badge
							variant="outline"
							class="max-w-24 min-w-0 shrink truncate max-sm:hidden">{r}</Badge
						>{/each}
				</button>
			</li>
		{/each}
	</ul>
	{#if more}
		<Button
			variant="outline"
			size="sm"
			class="mt-2 w-full"
			disabled={loadingMore}
			onclick={() => loadLog(true)}>Show older commits</Button
		>
	{/if}
{/if}
