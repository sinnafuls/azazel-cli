<script lang="ts">
	// Projects (`azazel serve`): the folders of the workspaces, the most recently changed first, as
	// cards in a grid that is one column on a phone. A card starts a session in its folder through
	// the New chat sheet (which asks to trust a folder nobody trusted yet). Clone from GitHub and
	// New folder add one; their sheets are loaded when first opened.
	import { onMount } from 'svelte';
	import { api, type ProjectRow } from '$lib/api';
	import { app } from '$lib/app.svelte';
	import { sessions } from '$lib/sessions.svelte';
	import { newChat } from '$lib/newchat.svelte';
	import { toasts } from '$lib/toasts.svelte';
	import { viewport } from '$lib/media.svelte';
	import { aboveToasts } from '$lib/toast-area.svelte';
	import { byRecency, projectPath, searchProjects, sessionsIn } from '$lib/projects';
	import { since } from '$lib/sidebar';
	import SidebarToggle from '$lib/components/SidebarToggle.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Skeleton } from '$lib/components/ui/skeleton';
	import * as InputGroup from '$lib/components/ui/input-group';
	import * as Alert from '$lib/components/ui/alert';
	import * as Empty from '$lib/components/ui/empty';
	import Search from '@lucide/svelte/icons/search';
	import Folders from '@lucide/svelte/icons/folders';
	import FolderGit from '@lucide/svelte/icons/folder-git-2';
	import FolderIcon from '@lucide/svelte/icons/folder';
	import FolderPlus from '@lucide/svelte/icons/folder-plus';
	import FolderDown from '@lucide/svelte/icons/folder-down';
	import SquareTerminal from '@lucide/svelte/icons/square-terminal';
	import FileText from '@lucide/svelte/icons/file-text';

	let projects = $state.raw<ProjectRow[] | null>(null);
	let root = $state<string | null>(null);
	let error = $state('');
	let query = $state('');
	let sheet = $state<'clone' | 'folder' | null>(null);
	let seen = $state({ clone: false, folder: false });
	let tools = $state<{ kind: 'terminal' | 'files'; p: ProjectRow } | null>(null);

	async function load() {
		try {
			const [rows, listing] = await Promise.all([api.projects(), api.folders().catch(() => null)]);
			projects = rows;
			root = listing?.folders.find((f) => f.kind === 'root')?.path ?? root;
			error = '';
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			projects ??= [];
		}
	}
	onMount(() => {
		if (!app.accounts) return;
		void load();
		const stop = sessions.watch();
		const again = () => document.visibilityState === 'visible' && void load();
		document.addEventListener('visibilitychange', again);
		return () => {
			stop?.();
			document.removeEventListener('visibilitychange', again);
		};
	});

	const shown = $derived(searchProjects(projects ?? [], query));
	const groups = $derived(byRecency(shown));
	const cloned = $derived(new Set((projects ?? []).filter((p) => p.git).map((p) => p.name)));
	const pathOf = (p: ProjectRow) => (root ? projectPath(root, p.name) : p.name);
	const size = $derived(viewport.coarse ? 'lg' : 'default');

	function open(kind: 'clone' | 'folder') {
		seen[kind] = true;
		sheet = kind;
	}
	function added(p: ProjectRow, verb: string) {
		sheet = null;
		projects = [p, ...(projects ?? []).filter((q) => q.id !== p.id)];
		toasts.push(`${verb} ${p.name}.`, 'success');
		void load();
	}
	function start(p: ProjectRow) {
		if (newChat.available) newChat.show(pathOf(p));
	}
</script>

<svelte:head><title>Projects · azazel</title></svelte:head>

<div class="flex min-h-0 flex-1 flex-col" data-projects-page>
	<header
		class="flex h-[calc(var(--header-height)+var(--safe-top))] shrink-0 items-center gap-1 px-2.5 pt-(--safe-top) max-md:px-1.5"
		{@attach aboveToasts}
	>
		<SidebarToggle />
		{#if !viewport.beside}
			<h1 class="min-w-0 flex-1 truncate pl-1 text-title font-semibold">Projects</h1>
		{/if}
	</header>
	<div
		class="scroll-thin min-h-0 flex-1 overflow-y-auto overscroll-contain px-8 pt-3 pb-8 max-md:px-3 max-md:pt-1 max-md:pb-[max(1.25rem,var(--safe-bottom))]"
	>
		<div class="flex w-full flex-col gap-5">
			{#if !app.accounts}
				<Empty.Root class="min-h-50 rounded-xl border border-solid bg-sidebar p-6">
					<Empty.Header>
						<Empty.Media variant="icon"><Folders /></Empty.Media>
						<Empty.Title>Projects are part of azazel serve</Empty.Title>
						<Empty.Description>
							This page belongs to a hosted server with a workspaces folder. Here, start a session
							in a folder with New chat.
						</Empty.Description>
					</Empty.Header>
				</Empty.Root>
			{:else}
				<div class="flex flex-wrap items-center gap-2" data-projects-bar>
					{#if viewport.beside}
						<h1 class="min-w-0 flex-[1_1_12.5rem] text-page font-semibold">Projects</h1>
					{/if}
					<InputGroup.Root
						class="min-w-0 flex-[1_1_13.75rem] sm:max-w-80 pointer-coarse:h-(--control-touch)"
					>
						<InputGroup.Addon><Search /></InputGroup.Addon>
						<InputGroup.Input
							type="search"
							aria-label="Search projects"
							placeholder="Search projects"
							autocomplete="off"
							bind:value={query}
						/>
					</InputGroup.Root>
					<div class="flex gap-2 max-sm:w-full max-sm:[&>*]:flex-1">
						<Button variant="outline" {size} onclick={() => open('folder')}>
							<FolderPlus />New folder
						</Button>
						<Button {size} onclick={() => open('clone')}><FolderDown />Clone from GitHub</Button>
					</div>
				</div>

				{#if error}
					<Alert.Root variant="destructive" role="alert">
						<Alert.Description>{error}</Alert.Description>
					</Alert.Root>
				{/if}

				{#if projects === null}
					<div
						class="grid grid-cols-[repeat(auto-fill,minmax(min(16.25rem,100%),1fr))] gap-3"
						aria-busy="true"
						aria-label="Looking for projects"
					>
						{#each [0, 1, 2] as i (i)}<Skeleton class="h-28 rounded-xl" />{/each}
					</div>
				{:else if projects.length === 0}
					<Empty.Root class="min-h-50 rounded-xl border border-solid bg-sidebar p-6">
						<Empty.Header>
							<Empty.Media variant="icon"><Folders /></Empty.Media>
							<Empty.Title>No projects yet</Empty.Title>
							<Empty.Description>
								Clone a repository from GitHub or make an empty folder; sessions then start in it.
							</Empty.Description>
						</Empty.Header>
					</Empty.Root>
				{:else if shown.length === 0}
					<p class="text-muted-foreground">No project matches “{query.trim()}”.</p>
				{:else}
					{#each groups as g (g.label)}
						<section class="flex flex-col gap-2" aria-labelledby="projects-{g.label}">
							<h2
								id="projects-{g.label}"
								class="text-(length:--text-label) font-medium text-muted-foreground"
							>
								{g.label}
							</h2>
							<ul class="grid grid-cols-[repeat(auto-fill,minmax(min(16.25rem,100%),1fr))] gap-3">
								{#each g.projects as p (p.id)}
									{@const n = sessionsIn(pathOf(p), sessions.list)}
									<li class="flex flex-col gap-1">
										<button
											type="button"
											class="flex w-full flex-col gap-2.5 rounded-xl border bg-card p-4 text-left transition-colors outline-none hover:bg-accent focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:cursor-default disabled:hover:bg-card"
											disabled={!newChat.available}
											aria-label="Start a session in {p.name}"
											data-project={p.name}
											onclick={() => start(p)}
										>
											<span class="flex min-w-0 items-baseline gap-2">
												<span class="min-w-0 flex-1 truncate font-semibold">{p.name}</span>
												<span class="shrink-0 text-(length:--text-label) text-muted-foreground"
													>{since(new Date(p.modified * 1000).toISOString())}</span
												>
											</span>
											<span class="truncate font-mono text-xs text-muted-foreground"
												>{pathOf(p)}</span
											>
											<span
												class="flex min-w-0 items-center gap-2 text-(length:--text-label) text-muted-foreground"
											>
												<span class="flex items-center gap-1 rounded-md bg-sunken px-2 py-px">
													{#if p.git}<FolderGit class="size-3.5" />git{:else}<FolderIcon
															class="size-3.5"
														/>folder{/if}
												</span>
												<span class="flex-1 truncate"
													>{n.sessions === 0
														? 'No sessions'
														: `${n.sessions} session${n.sessions === 1 ? '' : 's'}`}</span
												>
												{#if n.waiting}<span class="font-semibold text-warning"
														>{n.waiting} need{n.waiting === 1 ? 's' : ''} you</span
													>{/if}
											</span>
										</button>
										<div class="flex gap-1">
											<Button
												variant="ghost"
												size="sm"
												class="flex-1 pointer-coarse:max-md:h-(--control-touch)"
												data-project-files={p.name}
												onclick={() => (tools = { kind: 'files', p })}><FileText />Files</Button
											>
											{#if app.canTerminal}
												<Button
													variant="ghost"
													size="sm"
													class="flex-1 pointer-coarse:max-md:h-(--control-touch)"
													data-project-terminal={p.name}
													onclick={() => (tools = { kind: 'terminal', p })}
													><SquareTerminal />Terminal</Button
												>
											{/if}
										</div>
									</li>
								{/each}
							</ul>
						</section>
					{/each}
				{/if}
			{/if}
		</div>
	</div>
</div>

{#if seen.clone}
	{#await import('$lib/components/projects/CloneSheet.svelte') then m}
		<m.default
			open={sheet === 'clone'}
			{cloned}
			onclose={() => (sheet = null)}
			ondone={(p) => added(p, 'Cloned')}
		/>
	{/await}
{/if}
{#if seen.folder}
	{#await import('$lib/components/projects/NewFolderSheet.svelte') then m}
		<m.default
			open={sheet === 'folder'}
			onclose={() => (sheet = null)}
			ondone={(p) => added(p, 'Made')}
		/>
	{/await}
{/if}
{#if tools}
	{#await import('$lib/components/projects/ProjectTools.svelte') then m}
		<m.default
			kind={tools.kind}
			id={tools.p.id}
			name={tools.p.name}
			onclose={() => (tools = null)}
		/>
	{/await}
{/if}
