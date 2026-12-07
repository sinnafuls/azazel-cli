<script lang="ts">
	// The shells of one session or project as tabs: the first is the server's default shell, the
	// rest are named `s2`, `s3`, … and kept in this tab's session storage so a reload finds them.
	import Plus from '@lucide/svelte/icons/plus';
	import X from '@lucide/svelte/icons/x';
	import Tip from './Tip.svelte';
	import TerminalShell from './TerminalShell.svelte';
	import { viewport } from '$lib/media.svelte';

	let {
		id,
		project = false,
		cwd = '',
		active = true
	}: { id: string; project?: boolean; cwd?: string; active?: boolean } = $props();

	const MAX = 3;
	const store = () => `shells:${project ? 'p' : 's'}:${id}`;
	const saved = () => {
		try {
			const list = JSON.parse(sessionStorage.getItem(store()) ?? '[]');
			return Array.isArray(list)
				? [...new Set(list)]
						.filter((s): s is string => typeof s === 'string' && /^s\d$/.test(s))
						.slice(0, MAX - 1)
				: [];
		} catch {
			return [];
		}
	};
	let shells = $state<string[]>(['', ...saved()]);
	// Bumped to start the only shell again once it has ended.
	let gen = $state(0);
	let current = $state('');
	let states = $state<Record<string, 'connecting' | 'open' | 'ended' | 'failed'>>({});
	let panes: Record<string, TerminalShell | undefined> = {};

	$effect(() => {
		const rest = shells.filter((s) => s);
		try {
			sessionStorage.setItem(store(), JSON.stringify(rest));
		} catch {
			/* storage may be off; the tabs just do not survive a reload */
		}
	});
	function add() {
		if (shells.length >= MAX) return;
		let n = 2;
		while (shells.includes(`s${n}`)) n++;
		shells = [...shells, `s${n}`];
		current = `s${n}`;
	}
	function gone(shell: string) {
		// The only shell stays, ended; its Close button starts it again.
		if (shells.length === 1) return;
		shells = shells.filter((s) => s !== shell);
		if (current === shell) current = shells[0];
	}
	const touch = $derived(viewport.coarse && !viewport.wide);
	const ended = $derived(states[current] === 'ended' || states[current] === 'failed');
</script>

<section aria-label="Terminal" class="flex h-full min-h-0 flex-col bg-terminal" data-terminal>
	<div class="flex min-h-11 shrink-0 items-center gap-1 px-2.5 py-1" data-terminal-head>
		<div class="flex min-w-0 items-center gap-1" role="tablist" aria-label="Shells">
			{#each shells as shell, i (shell)}
				<button
					role="tab"
					type="button"
					aria-selected={current === shell}
					data-shell-tab={shell || 'main'}
					class="flex h-8 shrink-0 items-center gap-2 rounded-lg px-3 text-sm font-medium {current ===
					shell
						? 'bg-selected'
						: 'text-muted-foreground hover:bg-accent'}"
					onclick={() => (current = shell)}
				>
					<span
						class="size-1.5 rounded-full {states[shell] === 'open'
							? 'bg-primary'
							: 'bg-muted-foreground/70'}"
						aria-hidden="true"
					></span>
					Shell {i + 1}
				</button>
			{/each}
		</div>
		<Tip
			text="New shell"
			side="top"
			size={touch ? 'icon-lg' : 'icon-sm'}
			class="shrink-0"
			aria-label="New shell"
			disabled={shells.length >= MAX}
			onclick={add}><Plus /></Tip
		>
		<span class="ml-auto min-w-0 truncate px-2 font-mono text-xs text-muted-foreground" title={cwd}
			>{cwd}</span
		>
		<Tip
			text={ended && shells.length === 1 ? 'Restart shell' : 'Close shell'}
			side="top"
			size={touch ? 'icon-lg' : 'icon-sm'}
			class="shrink-0"
			aria-label={ended && shells.length === 1 ? 'Restart shell' : 'Close shell'}
			onclick={() =>
				ended ? (shells.length === 1 ? gen++ : gone(current)) : panes[current]?.closeShell()}
			><X /></Tip
		>
	</div>
	<div class="min-h-0 flex-1">
		{#each shells as shell (`${shell}:${gen}`)}
			<div class="h-full {current === shell ? '' : 'hidden'}">
				<TerminalShell
					bind:this={panes[shell]}
					{id}
					{project}
					{shell}
					active={active && current === shell}
					bind:status={() => states[shell] ?? 'connecting', (v) => (states[shell] = v)}
					onexit={() => gone(shell)}
				/>
			</div>
		{/each}
	</div>
</section>
