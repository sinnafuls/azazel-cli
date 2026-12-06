<script lang="ts">
	// The Code tab: Changes (the files the session touched, each with its diff) and Files
	// (one folder level at a time) with a viewer and, for a file that opens whole, an editor. Loaded when the tab is first opened. A file up to
	// WHOLE bytes opens whole in CodeMirror; a larger one is read one range (1 MiB) at a time, so a
	// 100 MB log never sits in the browser.
	import { onDestroy, untrack } from 'svelte';
	import { beforeNavigate, goto } from '$app/navigation';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import type { Session } from '$lib/session/session.svelte';
	import { projectSource } from '$lib/code/source';
	import type { FileRange, TextHit, TreeEntry } from '$lib/protocol';
	import Segmented from '$lib/components/Segmented.svelte';
	import { app } from '$lib/app.svelte';
	import { ui } from '$lib/ui.svelte';
	import GitPanel from '$lib/components/GitPanel.svelte';
	import CodeSearch from '$lib/components/CodeSearch.svelte';
	import QuickOpen from '$lib/components/QuickOpen.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import Folder from '@lucide/svelte/icons/folder';
	import FileSearch from '@lucide/svelte/icons/file-search';
	import FileText from '@lucide/svelte/icons/file-text';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import type { EditorView } from '@codemirror/view';
	import { toasts } from '$lib/toasts.svelte';
	import { basename } from '$lib/format';
	import { Alert, AlertDescription } from '$lib/components/ui/alert';
	import { changedOnDisk, textMatchesHash } from '$lib/code/disk';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Save from '@lucide/svelte/icons/save';

	// A session (changes, history, search, editing) or, with `project`, one project of `azazel serve`:
	// its files, read-only.
	let {
		session,
		project,
		active = true
	}: { session?: Session; project?: string; active?: boolean } = $props();
	const source = $derived(session ?? projectSource(project ?? ''));
	const canWrite = $derived(!!session && app.canControl);

	const WHOLE = 4 * 1024 * 1024;
	const RANGE = 1024 * 1024;

	let view = $state<'changes' | 'history' | 'files' | 'search'>(
		untrack(() => (session ? 'changes' : 'files'))
	);
	let quick = $state(false);
	let search = $state({
		query: '',
		regex: false,
		exact: false,
		hits: [] as TextHit[],
		truncated: false,
		done: ''
	});
	let line = 0;
	// The action `quick-open` asks through `ui.quick`; the visible panel answers.
	$effect(() => {
		if (active && ui.quick) {
			ui.quick = false;
			quick = true;
		}
	});
	let error = $state<string | null>(null);

	// Files
	let dir = $state('');
	let entries = $state.raw<TreeEntry[]>([]);
	let truncated = $state(false);
	let listed = $state(false);
	async function open(path: string) {
		try {
			const r = await source.listTree(path);
			dir = r.path;
			entries = r.entries;
			truncated = r.truncated;
			error = null;
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		} finally {
			listed = true;
		}
	}
	$effect(() => {
		if (view === 'files' && !listed && active) untrack(() => void open(''));
	});
	const join = (name: string) => (dir ? `${dir}/${name}` : name);
	const up = () => open(dir.split('/').slice(0, -1).join('/'));

	// The viewer
	let current = $state<{ path: string; range: FileRange } | null>(null);
	let note = $state<string | null>(null);
	let host = $state<HTMLElement | null>(null);
	let cm: EditorView | null = null;

	// Editing: the file is opened whole, with its hash as the base of the write. `disk` is the file as
	// it is now when it is not what the editor started from (the agent changed it, or a save conflicted).
	let edit = $state(false);
	let dirty = $state(false);
	let saving = $state(false);
	let disk = $state<FileRange | null>(null);
	let comparing = $state(false);
	// True when the text the server sent is not the file (secrets are masked on the way), so editing it would write the mask.
	let masked = $state(false);
	async function verify(r: FileRange) {
		masked = r.size <= WHOLE && !r.binary && !(await textMatchesHash(r.text, r.sha256));
	}
	const editable = $derived(
		canWrite &&
			current !== null &&
			!current.range.binary &&
			!current.range.invalid_utf8 &&
			current.range.size <= WHOLE &&
			!!current.range.sha256 &&
			!masked
	);
	async function save() {
		if (!edit || !cm || !current || saving || !dirty) return;
		const { path, range } = current;
		const sent = cm.state.sliceDoc();
		saving = true;
		try {
			if (!session) return;
			const done = await session.writeFile(path, sent, range.sha256 ?? '');
			// The user may have typed, gone Back or opened another file while the write was in flight.
			if (current?.path !== path) return;
			current = {
				path,
				range: { ...range, text: sent, size: done.size, len: done.size, sha256: done.sha256 }
			};
			dirty = cm ? cm.state.sliceDoc() !== sent : false;
			disk = null;
			toasts.push(`Saved ${path}`, 'info');
		} catch (e) {
			const why = e instanceof Error ? e.message : String(e);
			if (why.startsWith('conflict')) await checkDisk();
			else toasts.push(why, 'error');
		} finally {
			saving = false;
		}
	}
	async function checkDisk() {
		if (!current) return;
		const path = current.path;
		try {
			const now = await source.readFile(path, 0, undefined, true);
			if (current?.path !== path || now.binary || now.size > WHOLE) return;
			let text = now.text;
			for (let at = now.offset + now.len; at < now.size;) {
				const next = await source.readFile(path, at);
				if (next.len === 0) break;
				text += next.text;
				at = next.offset + next.len;
			}
			if (changedOnDisk(current.range.sha256, now.sha256)) disk = { ...now, text, len: now.size };
			else disk = null;
		} catch {
			/* the file is gone or unreadable: nothing to compare */
		}
	}
	// The agent finished a write while a file is open: look at the disk again.
	let seenWrites = untrack(() => session?.writes);
	$effect(() => {
		const n = session?.writes;
		if (n === seenWrites) return;
		seenWrites = n;
		if (current && !current.range.binary) untrack(() => void checkDisk());
	});
	function reload() {
		if (!current || !disk) return;
		const path = current.path;
		edit = false;
		dirty = false;
		current = { path, range: disk };
		rev++;
		void verify(disk);
		disk = null;
		comparing = false;
	}
	function keepMine() {
		// The editor's text stays; the next save is based on what is on disk now, so it replaces it.
		if (!current || !disk) return;
		current = { ...current, range: { ...current.range, sha256: disk.sha256 } };
		disk = null;
		comparing = false;
	}
	$effect(() => {
		if (!active || !ui.save) return;
		ui.save = false;
		void save();
	});

	// Leaving a file with unsaved edits asks first; `go` runs when the user agrees (or nothing is unsaved).
	let leaving = $state<(() => void) | null>(null);
	function leave(go: () => void) {
		if (edit && dirty) leaving = go;
		else go();
	}
	function guard(go: () => void) {
		if (!(edit && dirty)) return false;
		leaving = go;
		return true;
	}
	$effect(() => {
		if (!active) return;
		ui.guard = guard;
		return () => (ui.guard = null);
	});
	beforeNavigate((nav) => {
		if (!(edit && dirty) || !nav.to?.url) return;
		const to = nav.to.url.pathname + nav.to.url.search;
		nav.cancel();
		leaving = () => {
			edit = false;
			dirty = false;
			void goto(to);
		};
	});
	$effect(() => {
		if (!(edit && dirty)) return;
		const stop = (e: BeforeUnloadEvent) => e.preventDefault();
		window.addEventListener('beforeunload', stop);
		return () => window.removeEventListener('beforeunload', stop);
	});

	let wanted = '';
	let rev = $state(0);
	function show(path: string, at = 0) {
		leave(() => void load(path, at));
	}
	async function load(path: string, at = 0) {
		line = at;
		error = null;
		note = null;
		current = null;
		wanted = path;
		try {
			edit = false;
			dirty = false;
			disk = null;
			const first = await source.readFile(path, 0, undefined, true);
			if (wanted !== path) return;
			if (first.binary) {
				current = { path, range: first };
				note = 'This file is binary and is not shown.';
				return;
			}
			if (first.size <= WHOLE) {
				let text = first.text;
				let at = first.offset + first.len;
				while (at < first.size) {
					const next = await source.readFile(path, at);
					if (wanted !== path) return;
					if (next.len === 0) break;
					text += next.text;
					at = next.offset + next.len;
				}
				const range = { ...first, text, len: first.size };
				await verify(range);
				if (wanted !== path) return;
				current = { path, range };
			} else current = { path, range: first };
		} catch (e) {
			if (wanted !== path) return;
			// The list is what is shown when a file did not open, so the message goes there.
			error = e instanceof Error ? e.message : String(e);
		}
	}
	async function step(by: number) {
		if (!current) return;
		const { path, range } = current;
		const at = by > 0 ? range.offset + range.len : Math.max(0, range.offset - RANGE);
		if (at >= range.size) return;
		try {
			const next = await source.readFile(path, at);
			if (current?.path !== path) return;
			current = { path, range: { ...next, lines: range.lines, sha256: range.sha256 } };
			note = null;
		} catch (e) {
			if (current?.path !== path) return;
			note = e instanceof Error ? e.message : String(e);
		}
	}
	$effect(() => {
		// The view is rebuilt for another file, range or edit mode, not when a save only changes the hash.
		void current?.path;
		void current?.range.offset;
		void rev;
		const el = host;
		const editing = edit;
		const c = untrack(() => current);
		cm?.destroy();
		cm = null;
		if (!c || !el || c.range.binary) return;
		let gone = false;
		void import('$lib/code/cm').then(
			async ({ readOnlyView, revealLine, editView, lineBreakOf }) => {
				const lb = editing ? lineBreakOf(c.range.text) : null;
				if (editing && !lb) {
					edit = false;
					toasts.push('This file mixes line endings and is not edited here.', 'warn');
					return;
				}
				const v =
					editing && lb
						? await editView(el, c.range.text, c.path, lb, () => (dirty = true))
						: await readOnlyView(el, c.range.text, c.path, line > 0);
				if (gone) v.destroy();
				else {
					cm = v;
					if (line && !editing) revealLine(v, line);
					if (editing) v.focus();
				}
			}
		);
		return () => (gone = true);
	});
	onDestroy(() => cm?.destroy());

	const size = (n?: number) =>
		n === undefined
			? ''
			: n < 1024
				? `${n} B`
				: n < 1048576
					? `${(n / 1024).toFixed(1)} KB`
					: `${(n / 1048576).toFixed(1)} MB`;
	const paged = $derived(current !== null && current.range.size > WHOLE && !current.range.binary);
</script>

<AlertDialog.Root open={leaving !== null} onOpenChange={(o) => !o && (leaving = null)}>
	<AlertDialog.Content data-leave>
		<AlertDialog.Header>
			<AlertDialog.Title>Leave with unsaved changes?</AlertDialog.Title>
			<AlertDialog.Description>
				Your edits to {current?.path ?? 'this file'} have not been saved and will be lost.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Keep editing</AlertDialog.Cancel>
			<AlertDialog.Action
				onclick={() => {
					const go = leaving;
					leaving = null;
					edit = false;
					dirty = false;
					go?.();
				}}>Discard and leave</AlertDialog.Action
			>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>

<QuickOpen {source} bind:open={quick} onopen={(p) => show(p)} />

<div data-code class="flex h-full min-h-0 flex-col" aria-label="Code">
	{#if current}
		<!-- The file's row: 44px, its name as the one tab there is, then what can be done with it. -->
		<div class="flex h-11 shrink-0 items-center gap-2 border-b px-2.5">
			<Button
				variant="ghost"
				size="icon-sm"
				aria-label="Back to the list"
				onclick={() => leave(() => (current = null))}><ArrowLeft /></Button
			>
			<span class="min-w-0 flex-1 truncate text-sm font-medium" title={current.path}
				>{basename(current.path)}</span
			>
			{#if current.range.invalid_utf8}<Badge variant="outline">Not UTF-8</Badge>{/if}
			{#if dirty}<Badge variant="secondary" data-dirty>Unsaved</Badge>{/if}
			{#if masked && canWrite}
				<Badge variant="outline" data-masked>Edit unavailable</Badge>
			{/if}
			{#if editable && !edit}
				<Button variant="outline" size="sm" data-edit onclick={() => (edit = true)}
					><Pencil /> Edit</Button
				>
			{:else if edit}
				<Button size="sm" data-save disabled={!dirty || saving} onclick={save}><Save /> Save</Button
				>
				<Button
					variant="ghost"
					size="sm"
					data-done
					onclick={() => {
						edit = false;
						dirty = false;
					}}>{dirty ? 'Discard' : 'Done'}</Button
				>
			{/if}
		</div>
		<!-- Where the file is, one folder after another. -->
		<p
			class="shrink-0 truncate px-4 pt-2.5 pb-1.5 text-xs text-muted-foreground"
			title={current.path}
			data-code-path
		>
			{current.path.split(/[\\/]/).join(' / ')}
		</p>
		{#if masked && canWrite}
			<p class="px-4 py-2 text-xs text-muted-foreground" role="status" data-masked-why>
				Edit is unavailable: some lines are hidden as secrets, and saving would overwrite them.
			</p>
		{/if}
		{#if disk}
			<Alert class="m-2 w-auto shrink-0" data-changed role="alert">
				<AlertDescription class="flex min-w-0 flex-wrap items-center gap-2">
					<span class="min-w-0 flex-1 break-words">
						{dirty
							? 'This file changed on disk while you were editing it.'
							: 'This file changed on disk.'}
					</span>
					<Button size="sm" variant="outline" data-reload onclick={reload}>Reload</Button>
					{#if dirty}<Button size="sm" variant="outline" data-keep onclick={keepMine}
							>Keep mine</Button
						>{/if}
					<Button size="sm" variant="ghost" data-compare onclick={() => (comparing = !comparing)}
						>{comparing ? 'Hide' : 'Compare'}</Button
					>
				</AlertDescription>
			</Alert>
			{#if comparing}
				<pre
					class="scroll-thin mx-2 mb-2 max-h-48 shrink-0 overflow-auto rounded-md border p-2 font-mono text-xs"
					data-disk>{disk.text}</pre>
			{/if}
		{/if}
		{#if paged}
			<div
				class="flex shrink-0 items-center gap-2 border-b px-2.5 py-1.5 text-xs text-muted-foreground"
			>
				<Button
					variant="ghost"
					size="icon-sm"
					aria-label="Previous range"
					disabled={current.range.offset === 0}
					onclick={() => step(-1)}><ChevronLeft /></Button
				>
				<span class="flex-1 text-center tabular-nums" data-range
					>{size(current.range.offset)} to {size(current.range.offset + current.range.len)} of {size(
						current.range.size
					)}</span
				>
				<Button
					variant="ghost"
					size="icon-sm"
					aria-label="Next range"
					disabled={current.range.offset + current.range.len >= current.range.size}
					onclick={() => step(1)}><ChevronRight /></Button
				>
			</div>
		{/if}
		{#if note}
			<p class="p-4 text-sm text-muted-foreground" role="status">{note}</p>
		{:else}
			<div bind:this={host} data-viewer class="min-h-0 flex-1 overflow-hidden font-mono"></div>
		{/if}
	{:else}
		<div class="flex h-(--header-height) shrink-0 items-center gap-2 border-b px-2.5">
			{#if session}
				<Segmented
					label="Code view"
					bind:value={view}
					options={[
						{ value: 'changes', label: 'Changes' },
						{ value: 'history', label: 'History' },
						{ value: 'files', label: 'Files' },
						{ value: 'search', label: 'Search' }
					]}
				/>
			{:else}
				<span class="px-2 text-sm font-medium">Files</span>
			{/if}
			<Button
				variant="ghost"
				size="icon-sm"
				class="ml-auto pointer-coarse:max-md:size-(--control-touch)"
				aria-label="Quick open"
				onclick={() => (quick = true)}><FileSearch /></Button
			>
		</div>
		<div class="scroll-thin min-h-0 flex-1 overflow-y-auto overscroll-contain p-2">
			{#if error}<p class="p-2 text-sm text-destructive" role="alert">{error}</p>{/if}
			{#if session && view === 'history'}
				<GitPanel {session} mode="history" {active} />
			{:else if session && view === 'changes'}
				<GitPanel {session} mode="changes" {active} onopen={show} canWrite={app.canControl}>
					{#snippet notrepo()}
						<p class="p-2 text-sm text-muted-foreground">
							This folder is not a git repository, so there are no diffs. These are the files the
							session wrote:
						</p>
						<ul>
							{#each session.written as w (w)}
								<li>
									<button
										type="button"
										class="w-full truncate rounded-md px-2 py-1.5 text-left font-mono text-xs hover:bg-accent"
										onclick={() => show(w)}>{w}</button
									>
								</li>
							{/each}
						</ul>
					{/snippet}
				</GitPanel>
			{:else if session && view === 'search'}
				<CodeSearch {session} onopen={show} kept={search} />
			{:else}
				{#if dir}
					<Button
						variant="ghost"
						size="sm"
						class="mb-1 w-full justify-start font-mono text-xs"
						onclick={up}><ArrowLeft /> {dir}</Button
					>
				{/if}
				<ul class="flex flex-col gap-px">
					{#each entries as e (e.name)}
						<li>
							<button
								type="button"
								class="flex h-7 w-full items-center gap-1.5 rounded-md px-2 text-left text-sm hover:bg-accent disabled:opacity-50 pointer-coarse:max-md:h-11"
								disabled={e.kind === 'symlink' || e.kind === 'other'}
								onclick={() => (e.kind === 'dir' ? open(join(e.name)) : show(join(e.name)))}
							>
								{#if e.kind === 'dir'}<Folder
										class="size-3.5 shrink-0 text-muted-foreground"
									/>{:else}<FileText class="size-3.5 shrink-0 text-muted-foreground" />{/if}
								<span class="min-w-0 flex-1 truncate"
									>{e.name}{e.kind === 'symlink' ? ' (link)' : ''}</span
								>
								<span class="shrink-0 text-xs tabular-nums text-muted-foreground"
									>{size(e.size ?? undefined)}</span
								>
							</button>
						</li>
					{/each}
				</ul>
				{#if truncated}<p class="p-2 text-xs text-muted-foreground">
						Only the first 1000 entries are shown.
					</p>{/if}
			{/if}
		</div>
	{/if}
</div>
