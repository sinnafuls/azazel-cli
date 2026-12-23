<script lang="ts">
	// The conversation: your messages, the agent's replies, its runs of tool calls and what slash
	// commands answered. It follows its own bottom while you are there and leaves you alone when you
	// scrolled up.
	import type { Item } from '$lib/session/reduce';
	import {
		charsPerLine,
		estimateTurnHeight,
		groupParts,
		groupTurns,
		isQuiet,
		liveTailStart,
		followScroll,
		type Part,
		type Turn
	} from '$lib/transcript';
	import Markdown from './Markdown.svelte';
	import ToolSteps from './ToolSteps.svelte';
	import Brand from './Brand.svelte';
	import Tip from './Tip.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Spinner } from '$lib/components/ui/spinner';
	import * as Alert from '$lib/components/ui/alert';
	import * as Empty from '$lib/components/ui/empty';
	import * as Collapsible from '$lib/components/ui/collapsible';
	import * as CodeBlock from '$lib/components/ui/code-block';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import Copy from '@lucide/svelte/icons/copy';
	import Check from '@lucide/svelte/icons/check';
	import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
	import GitFork from '@lucide/svelte/icons/git-fork';
	import History from '@lucide/svelte/icons/history';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Terminal from '@lucide/svelte/icons/terminal';
	import X from '@lucide/svelte/icons/x';
	import ChevronUp from '@lucide/svelte/icons/chevron-up';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import { Input } from '$lib/components/ui/input';
	import { findHits, step, type Hit } from '$lib/find';
	import { isMac, layerOpen, matches } from '$lib/shortcuts';
	import { tokens } from '$lib/format';
	import { onMount, tick, untrack } from 'svelte';
	import { keyboard } from '$lib/keyboard.svelte';
	import { getSession } from '$lib/context';
	import { recovery } from '$lib/failure';
	import { toasts } from '$lib/toasts.svelte';
	import { app } from '$lib/app.svelte';
	import { ui } from '$lib/ui.svelte';

	let {
		items,
		busy = false,
		canLoadEarlier = false,
		loadingEarlier = false,
		onEarlier,
		showAgent = false,
		empty = 'Nothing has been said in this session yet.',
		jumpTo = null,
		ready = true,
		onaction
	}: {
		items: Item[];
		busy?: boolean;
		canLoadEarlier?: boolean;
		loadingEarlier?: boolean;
		onEarlier?: () => void | Promise<void>;
		showAgent?: boolean;
		empty?: string;
		/** An entry to bring into view (from the message search), once `ready` says the snapshot is in. */
		jumpTo?: string | null;
		ready?: boolean;
		/** Given when the reader may act on a message: retry, fork, rewind, edit. Copy needs nothing. */
		onaction?: (action: 'retry' | 'fork' | 'rewind' | 'edit', item: Item) => void;
	} = $props();

	// The last prompt can be rewritten and the last reply asked for again, once the agent is done.
	const live = getSession();
	async function recover(a: 'retry' | 'model' | 'compact') {
		try {
			if (a === 'model') ui.picker = 'model';
			else if (a === 'compact') await live.compact();
			else await live.retry();
		} catch (e) {
			toasts.push(e instanceof Error ? e.message : String(e), 'error');
		}
	}
	const lastUser = $derived(
		[...items].reverse().find((i) => i.kind === 'user' && i.agent === 'lead')
	);
	const lastReply = $derived(
		[...items].reverse().find((i) => i.kind === 'assistant' && i.agent === 'lead')
	);

	let copied = $state<string | null>(null);
	async function copy(id: string, text: string) {
		try {
			await navigator.clipboard.writeText(text);
			copied = id;
			setTimeout(() => copied === id && (copied = null), 1600);
		} catch {
			/* no clipboard here (an insecure origin): nothing to say */
		}
	}
	const replyText = (blocks: { type: string; text: string }[]) =>
		blocks
			.filter((b) => b.type === 'text')
			.map((b) => b.text)
			.join('\n\n');

	// Tool calls that follow one another are told as one run; the runs are kept between deltas, so
	// only the one that changed is made again.
	const groups = new Map<string, Part>();
	const parts = $derived(groupParts(items, groups));
	const turnCache = new Map<string, Turn>();
	const turns = $derived(groupTurns(parts, turnCache));

	// Turns that are over and off screen are skipped by the renderer (`content-visibility`). The last
	// ones are never skipped: they are where the reader is, and where the agent writes.
	const tailStart = $derived(liveTailStart(turns));
	const settledAt = (turn: Turn, index: number) => index < tailStart && isQuiet(turn);
	// Armed two frames after the first draw.
	let armed = $state(false);
	onMount(() => {
		let second = 0;
		const first = requestAnimationFrame(
			() => (second = requestAnimationFrame(() => (armed = true)))
		);
		return () => {
			cancelAnimationFrame(first);
			cancelAnimationFrame(second);
		};
	});

	// When a skipped turn above the reader is drawn, it grows or shrinks from its estimate to its real
	// height. Browsers that anchor the scroll (Chrome, Firefox) keep the reader's place themselves;
	// Safari, and so every browser on an iPhone, has no `overflow-anchor`, and here the height that
	// changed above the viewport is added to `scrollTop`.
	const anchors = typeof CSS !== 'undefined' && CSS.supports('overflow-anchor', 'auto');
	function keepPlace(node: HTMLElement) {
		if (anchors || typeof ResizeObserver === 'undefined') return;
		let height = node.offsetHeight;
		const watch = new ResizeObserver(() => {
			const grew = node.offsetHeight - height;
			height += grew;
			// Only a turn that ended above the viewport moves what the reader sees; one that
			// straddles its top is left as it is.
			if (
				grew &&
				scroller &&
				node.getBoundingClientRect().bottom - grew <= scroller.getBoundingClientRect().top
			)
				shift(grew);
		});
		watch.observe(node);
		return { destroy: () => watch.disconnect() };
	}

	// How many characters of text fit a line of the column, measured when it is resized: the
	// estimate of a turn that was never drawn depends on it.
	let perLine = $state(44);
	function measure(node: HTMLElement) {
		if (typeof ResizeObserver === 'undefined') return;
		const watch = new ResizeObserver(([entry]) => {
			perLine = charsPerLine(entry.contentRect.width, parseFloat(getComputedStyle(node).fontSize));
			// A turn that settles is skipped off screen and trades its height for an estimate at some
			// later frame; a reader at the bottom is put back there whenever the column changes size.
			stick();
		});
		watch.observe(node);
		return { destroy: () => watch.disconnect() };
	}

	// A turn is live while the agent works on it: the last one, from the person's last message on.
	// Everything before it is settled, and its machinery recedes. A steer, or a message to another
	// agent, sent while the lead works does not start a turn: the steps before it are still live.
	const liveFrom = $derived(
		busy
			? parts.findLastIndex((p) => p.kind === 'user' && p.via !== 'steer' && p.agent === 'lead')
			: parts.length
	);

	let scroller = $state<HTMLDivElement>();

	// Older messages are added above the reader: the turn at the top of their view stays where it
	// is, however the browser anchors (Safari does not). Where it stands is read when the rows are
	// about to be drawn, not when they were asked for: the reader may have scrolled on since. Turns
	// that were skipped are drawn at their real height a frame later, so the place is put right again
	// over two frames, unless the reader has moved in between.
	let stalled = false;
	let loading = false;
	type Place = { at: Element; offset: number };
	let place: Place | undefined;
	$effect.pre(() => {
		void items.length;
		if (!loading || !scroller) return;
		const top = scroller.getBoundingClientRect().top;
		const at = Array.from(scroller.querySelectorAll('[data-turn]')).find(
			(t) => t.getBoundingClientRect().bottom > top
		);
		place = at && { at, offset: at.getBoundingClientRect().top - top };
	});
	async function earlier() {
		if (!scroller) return;
		const had = items.length;
		place = undefined;
		loading = true;
		try {
			await onEarlier?.();
			await tick();
		} finally {
			loading = false;
		}
		// A load that added nothing failed: scrolling at the top must not ask again until it leaves.
		if (items.length === had) stalled = true;
		// Set by the effect above while the rows were awaited, which the type checker cannot see.
		const kept = place as Place | undefined;
		const put = () => {
			if (scroller && kept?.at.isConnected)
				shift(
					kept.at.getBoundingClientRect().top - scroller.getBoundingClientRect().top - kept.offset
				);
		};
		put();
		const since = inputAt;
		const settle = () => {
			look();
			if (!touching && inputAt === since) put();
		};
		requestAnimationFrame(() => {
			settle();
			requestAnimationFrame(settle);
		});
	}

	// Find (Ctrl/Cmd+F): the hits are looked for in the items, so a turn the renderer skipped is found
	// too, and the hit is brought into view. The Code tab's viewer has its own find: it keeps its keys.
	const mac = isMac(typeof navigator === 'undefined' ? '' : navigator.platform);
	let finding = $state(false);
	let query = $state('');
	let findInput = $state<HTMLInputElement | null>(null);
	const hits = $derived(finding ? findHits(items, query) : []);
	// The current hit is kept by where it is, not by its place in the list: older rows prepended
	// above it do not change which one it is.
	let curHit = $state<Hit | undefined>();
	const cur = $derived(
		curHit ? hits.findIndex((h) => h.id === curHit!.id && h.at === curHit!.at) : -1
	);
	const hitId = $derived(cur >= 0 ? hits[cur].id : undefined);
	const hitAt = $derived(cur >= 0 ? hits[cur].at : -1);
	$effect(() => {
		if (cur < 0 && hits.length) curHit = hits[0];
		else if (!hits.length) curHit = undefined;
	});
	const highlights = typeof CSS !== 'undefined' && 'highlights' in CSS;
	// The match itself is marked and scrolled to, not just its message: the n-th occurrence of the
	// query in what the row shows is the n-th hit of that item.
	function rangeOf(row: Element, n: number, q: string): Range | undefined {
		const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
		const nodes: Text[] = [];
		let all = '';
		for (let t = walker.nextNode(); t; t = walker.nextNode()) {
			nodes.push(t as Text);
			all += (t as Text).data;
		}
		const text = all.toLowerCase();
		let at = -1;
		for (let i = 0; i <= n; i++) {
			at = text.indexOf(q, at < 0 ? 0 : at + q.length);
			if (at < 0) return undefined;
		}
		const range = document.createRange();
		let pos = 0;
		let set = 0;
		for (const node of nodes) {
			const end = pos + node.data.length;
			if (!set && at < end) {
				range.setStart(node, at - pos);
				set = 1;
			}
			if (set && at + q.length <= end) {
				range.setEnd(node, at + q.length - pos);
				return range;
			}
			pos = end;
		}
	}
	$effect(() => {
		const id = hitId;
		const q = query.trim().toLowerCase();
		void hitAt;
		if (highlights) CSS.highlights.delete('find-current');
		if (!id || !scroller) return;
		const n = untrack(() => hits.filter((h) => h.id === id && h.at < hitAt).length);
		const box = scroller;
		// A jump is the reader's own move: the stream must not pull them back down.
		pinned = false;
		const row = box.querySelector(`[data-id="${CSS.escape(id)}"]`);
		row?.scrollIntoView({ block: 'center', behavior: 'instant' });
		if (!row) return;
		void tick().then(() => {
			const range = rangeOf(row, n, q);
			if (!range) return;
			if (highlights) CSS.highlights.set('find-current', new Highlight(range));
			const r = range.getBoundingClientRect();
			const b = box.getBoundingClientRect();
			if (r.top < b.top || r.bottom > b.bottom)
				box.scrollTop += r.top + r.height / 2 - (b.top + b.height / 2);
		});
		return () => {
			if (highlights) CSS.highlights.delete('find-current');
		};
	});
	function go(dir: 1 | -1) {
		curHit = hits[step(cur, hits.length, dir)];
	}
	let before: Element | null = null;
	function closeFind() {
		const back = before;
		before = null;
		void tick().then(() => {
			if (back instanceof HTMLElement && back.isConnected && back !== document.body) back.focus();
			else scroller?.focus({ preventScroll: true });
		});
		finding = false;
		query = '';
		curHit = undefined;
	}
	function onwindowkey(e: KeyboardEvent) {
		if (!matches(e, 'mod+f', mac) || e.defaultPrevented) return;
		const target = e.target as Element | null;
		if (target?.closest?.('[data-code]')) return;
		// Over a dialog or outside the chat column the browser's own find stays; so it does on a
		// second press while the bar's input already has focus.
		if (layerOpen()) return;
		const column = scroller?.closest('main');
		if (target && target !== document.body && column && !column.contains(target)) return;
		if (finding && document.activeElement === findInput) return;
		e.preventDefault();
		if (!finding) before = document.activeElement;
		finding = true;
		void tick().then(() => {
			findInput?.focus();
			findInput?.select();
		});
	}

	let pinned = $state(true);
	let announce = $state('');

	// Reads earlier pages until the entry's row is drawn (history rows are `h…`, paged ones `p…`);
	// ten pages is as far back as it looks, and then it says so.
	let jumpNote = $state('');
	$effect(() => {
		const entry = jumpTo;
		if (!entry || !ready) return;
		let gone = false;
		jumpNote = '';
		void (async () => {
			const id = CSS.escape(entry);
			for (let i = 0; i <= 10 && !gone; i++) {
				await tick();
				const row = scroller?.querySelector(`[data-id="h${id}"], [data-id="p${id}"]`);
				if (row) {
					// A jump is the reader's own move: the stream must not pull them back down.
					pinned = false;
					row.scrollIntoView({ block: 'center', behavior: 'instant' });
					return;
				}
				if (!canLoadEarlier) break;
				await onEarlier?.();
			}
			if (!gone) jumpNote = 'That message could not be found in this chat.';
		})();
		return () => (gone = true);
	});

	// Only the reader's own scroll unpins: a wheel, a touch, a key or a pointer dragging the bar.
	// `followScroll` decides; `lastTop` also follows what the page writes itself, so that the page's
	// own scrolls are not taken for the reader's.
	let inputAt = -Infinity;
	let lastTop = 0;
	let touching = false;
	const intent = () => (inputAt = performance.now());
	function look() {
		if (!scroller) return;
		const next = followScroll(
			{ pinned, top: lastTop, inputAt },
			{
				top: scroller.scrollTop,
				gap: scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight,
				touching,
				now: performance.now()
			}
		);
		({ pinned, top: lastTop, inputAt } = next);
	}
	function shift(by: number) {
		if (!scroller) return;
		look();
		scroller.scrollTop += by;
		lastTop = scroller.scrollTop;
	}
	// Puts a reader who is following back at the bottom; never under a finger. It looks first: the
	// reader may have moved and the scroll event not have arrived yet.
	function stick() {
		look();
		if (!scroller || touching || !pinned) return;
		scroller.scrollTop = scroller.scrollHeight;
		lastTop = scroller.scrollTop;
	}
	function reading(node: HTMLElement) {
		const events = ['wheel', 'touchmove', 'pointerdown'] as const;
		for (const e of events) node.addEventListener(e, intent, { passive: true });
		const drag = (e: PointerEvent) => e.buttons && intent();
		node.addEventListener('pointermove', drag, { passive: true });
		// A key that scrolls goes to whatever has focus, often the page: it is heard on the window.
		const key = (e: KeyboardEvent) => {
			if (
				['PageUp', 'PageDown', 'Home', 'End', 'ArrowUp', 'ArrowDown', ' '].includes(e.key) &&
				!(e.target as Element | null)?.closest?.('input, textarea, select, [contenteditable]')
			)
				intent();
		};
		window.addEventListener('keydown', key, { passive: true });
		// The end of a touch is heard on what was touched: a streaming reply may have replaced that
		// node since, and then the event never reaches this box.
		const lift = (e: Event) => {
			touching = (e as TouchEvent).touches.length > 0;
			if (touching) return;
			intent();
			stick();
		};
		const touch = (e: TouchEvent) => {
			touching = true;
			intent();
			e.target?.addEventListener('touchend', lift, { passive: true });
			e.target?.addEventListener('touchcancel', lift, { passive: true });
		};
		node.addEventListener('touchstart', touch, { passive: true });
		return {
			destroy: () => {
				node.removeEventListener('touchstart', touch);
				window.removeEventListener('keydown', key);
				events.forEach((e) => node.removeEventListener(e, intent));
				node.removeEventListener('pointermove', drag);
			}
		};
	}
	function onscroll() {
		if (!scroller) return;
		look();
		// Older rows load as the reader nears the top, with their place kept.
		if (scroller.scrollTop >= 240) stalled = false;
		else if (canLoadEarlier && !loadingEarlier && !pinned && !stalled) void earlier();
	}
	// The composer below grows and shrinks (an upload row, a wrapped toolbar), which resizes this box;
	// a reader at the bottom is kept there.
	function follow(node: HTMLElement) {
		if (typeof ResizeObserver === 'undefined') return;
		const watch = new ResizeObserver(stick);
		watch.observe(node);
		return { destroy: () => watch.disconnect() };
	}

	async function latest() {
		pinned = true;
		await tick();
		scroller?.scrollTo({ top: scroller.scrollHeight, behavior: 'smooth' });
		// The button leaves with the click; focus goes to the conversation.
		scroller?.focus({ preventScroll: true });
	}

	// Follow the stream while the reader is at the bottom; leave them alone when they scrolled up.
	let last = '';
	$effect(() => {
		const tail = items[items.length - 1];
		const sig = `${items.length}:${tail?.id}:${tail && 'blocks' in tail ? tail.blocks.map((b) => b.text.length).join(',') : ''}:${tail && 'live' in tail ? tail.live.length + tail.output.length : ''}`;
		if (sig === last) return;
		last = sig;
		void tick().then(stick);
	});

	// The soft keyboard shrinks the shell, and with it this box: a reader at the bottom stays there.
	$effect(() => {
		void keyboard.inset;
		void tick().then(stick);
	});

	// A screen reader gets finished replies, not every delta.
	$effect(() => {
		const done = [...items].reverse().find((i) => i.kind === 'assistant' && !i.streaming);
		if (done && done.kind === 'assistant')
			announce = done.blocks
				.filter((b) => b.type === 'text')
				.map((b) => b.text)
				.join(' ')
				.slice(0, 300);
	});

	// The terminal's `tui.show_thinking`, unless Settings > General > Thinking says otherwise.
	const showThinking = $derived(app.showsThinking(ui.session?.state?.show_thinking));
	let thinkingOpen = $state<Record<string, boolean>>({});
	const isOpen = (id: string, streaming: boolean) => thinkingOpen[id] ?? streaming;

	// The actions of a message: there on hover and on focus, always there on touch.
	const quiet =
		'opacity-0 transition-opacity duration-(--duration-fast) group-focus-within/msg:opacity-100 group-hover/msg:opacity-100 pointer-coarse:opacity-100';
</script>

{#snippet copyBtn(id: string, text: string)}
	<Tip
		text={copied === id ? 'Copied' : 'Copy'}
		aria-label={copied === id ? 'Copied' : 'Copy'}
		onclick={() => copy(id, text)}
		>{#if copied === id}<Check class="text-success" />{:else}<Copy />{/if}</Tip
	>
{/snippet}
{#snippet act(label: string, Icon: typeof Copy, run: () => void)}
	<Tip text={label} aria-label={label} onclick={run}><Icon /></Tip>
{/snippet}

<svelte:window onkeydown={onwindowkey} />

<div class="relative min-h-0 flex-1">
	<div
		bind:this={scroller}
		{onscroll}
		use:reading
		use:follow
		class="scroll-thin absolute inset-0 overflow-y-auto overscroll-contain"
		style:overflow-anchor={anchors ? undefined : 'none'}
		data-transcript
		tabindex="-1"
		role="log"
		aria-label="Conversation"
		aria-live="off"
		data-cv={armed || undefined}
	>
		<div
			class="mx-auto flex min-h-full w-full max-w-[calc(var(--chat-measure)+3rem)] flex-col gap-4 px-4 py-6 md:px-6"
			use:measure
		>
			{#if canLoadEarlier}
				<Button
					variant="outline"
					size="sm"
					class="mx-auto"
					disabled={loadingEarlier}
					onclick={earlier}
				>
					{#if loadingEarlier}<Spinner />{/if}
					{loadingEarlier ? 'Loading…' : 'Load earlier messages'}
				</Button>
			{/if}

			{#if items.length === 0}
				<Empty.Root class="flex-1">
					<Empty.Header>
						<Empty.Media><Brand size={32} word={false} /></Empty.Media>
						<Empty.Description>{empty}</Empty.Description>
					</Empty.Header>
				</Empty.Root>
			{/if}

			{#each turns as turn, ti (turn.id)}
				<div
					class="flex flex-col gap-4"
					use:keepPlace
					data-turn
					data-skippable={settledAt(turn, ti)}
					style:contain-intrinsic-size="auto {estimateTurnHeight(turn, perLine)}px"
				>
					{#each turn.parts as item, j (item.id)}
						{@const at = turn.start + j}
						{#if item.kind === 'user'}
							<div
								class="group/msg flex flex-col items-end"
								data-item="user"
								data-id={item.id}
								data-found={hitId === item.id || undefined}
							>
								<!-- The person's own message: no component is a chat bubble, so this is the secondary
						     surface at the card's radius. -->
								<div
									class="max-w-[86%] rounded-bubble bg-selected px-4 py-2.5 text-chat text-foreground md:max-w-[78%]"
								>
									{#if item.previews?.length}
										<div class="mb-2 flex flex-wrap justify-end gap-2" data-previews>
											{#each item.previews as src, i (i)}
												<img
													{src}
													alt="Sent image {i + 1}"
													class="max-h-40 max-w-full rounded-md border object-contain"
												/>
											{/each}
										</div>
									{/if}
									<p class="text-sm leading-relaxed whitespace-break-spaces wrap-anywhere">
										{item.text}
									</p>
								</div>
								<div class="mt-1.5 flex gap-2 px-1 text-xs text-muted-foreground empty:hidden">
									{#if item.via !== 'prompt'}<span class="text-warning"
											>{item.via === 'steer' ? 'steering' : 'follow-up'}</span
										>{/if}
									{#if showAgent && item.agent !== 'lead'}<span>{item.agent}</span>{/if}
									{#if item.images}<span>{item.images} image{item.images > 1 ? 's' : ''}</span>{/if}
								</div>
								<div class="-mr-1.5 mt-1 flex items-center gap-0.5 {quiet}" data-actions>
									{@render copyBtn(item.id, item.text)}
									{#if onaction && item.agent === 'lead'}
										{#if item === lastUser && !busy}
											{@render act('Edit and resend', Pencil, () => onaction('edit', item))}
										{/if}
										{@render act('Fork from here', GitFork, () => onaction('fork', item))}
										{@render act('Rewind to here', History, () => onaction('rewind', item))}
									{/if}
								</div>
							</div>
						{:else if item.kind === 'assistant'}
							<!-- One column that cannot grow past the chat: a long code line scrolls inside its block. -->
							<div
								class="group/msg grid grid-cols-1 gap-3"
								data-item="assistant"
								data-id={item.id}
								data-found={hitId === item.id || undefined}
							>
								{#if showAgent && item.agent !== 'lead'}
									<div class="text-xs text-muted-foreground">{item.agent}</div>
								{/if}
								{#each item.blocks as b (b.index + b.type)}
									{#if b.type === 'thinking'}
										{#if showThinking}
											{@const waiting =
												item.streaming && !item.blocks.some((x) => x.type === 'text')}
											<Collapsible.Root
												open={isOpen(item.id, item.streaming)}
												onOpenChange={(v) => (thinkingOpen[item.id] = v)}
											>
												<Collapsible.Trigger>
													{#snippet child({ props })}
														<Button
															{...props}
															variant="ghost"
															size="xs"
															class="-ml-2 font-normal text-muted-foreground"
														>
															<ChevronRight
																class="transition-transform duration-(--duration-base) ease-(--ease-out) {isOpen(
																	item.id,
																	item.streaming
																)
																	? 'rotate-90'
																	: ''}"
															/>
															<span class={waiting ? 'shimmer' : ''}
																>{waiting ? 'Thinking' : 'Thought'}</span
															>
														</Button>
													{/snippet}
												</Collapsible.Trigger>
												<Collapsible.Content>
													<p
														class="mt-1 ml-1 border-l pl-3 text-sm leading-relaxed whitespace-break-spaces wrap-anywhere text-muted-foreground"
													>
														{b.text}
													</p>
												</Collapsible.Content>
											</Collapsible.Root>
										{/if}
									{:else}
										<Markdown
											text={b.text}
											streaming={item.streaming && b === item.blocks[item.blocks.length - 1]}
										/>
									{/if}
								{/each}
								{#if item.streaming && item.blocks.length === 0}
									<span class="shimmer text-xs">Waiting for the model</span>
								{/if}
								{#if !item.streaming && item.blocks.some((b) => b.type === 'text')}
									<div
										class="-ml-1.5 flex items-center gap-0.5 {item === lastReply && !busy
											? ''
											: quiet}"
										data-actions
									>
										{@render copyBtn(item.id, replyText(item.blocks))}
										{#if onaction && item.agent === 'lead'}
											{#if item === lastReply && !busy}
												{@render act('Retry', RotateCcw, () => onaction('retry', item))}
											{/if}
											{@render act('Fork from here', GitFork, () => onaction('fork', item))}
										{/if}
										{#if item.tokens}
											<!-- What the turn cost: beside the icons, shown with them on hover or focus. -->
											<span
												class="num ml-2 text-xs text-label opacity-0 transition-opacity duration-(--duration-fast) group-focus-within/msg:opacity-100 group-hover/msg:opacity-100 pointer-coarse:hidden"
												data-turn-meta
												>{tokens(item.tokens.input)} in · {tokens(item.tokens.output)} out{item.model
													? ` · ${item.model}`
													: ''}</span
											>
										{/if}
									</div>
								{/if}
							</div>
						{:else if item.kind === 'steps'}
							<ToolSteps tools={item.tools} settled={at < liveFrom} />
						{:else if item.kind === 'command'}
							<!-- What a slash command answered: shown here only, it is not part of the conversation. -->
							<CodeBlock.Root
								size="sm"
								role="group"
								aria-label="Result of /{item.name}"
								data-item="command"
								data-id={item.id}
								data-found={hitId === item.id || undefined}
								data-command={item.name}
							>
								<CodeBlock.Header>
									<CodeBlock.Title class="font-mono font-normal">
										<Terminal /><span>/{item.name.replace(/^skill:/, '')}</span>{#if item.args}<span
												class="text-muted-foreground">{` ${item.args}`}</span
											>{/if}
									</CodeBlock.Title>
									<span class="ml-auto hidden text-xs sm:inline">Only you see this</span>
									<CodeBlock.Actions class="ms-0 sm:ms-0">
										<CodeBlock.CopyButton value={item.text} />
									</CodeBlock.Actions>
								</CodeBlock.Header>
								{#if item.name === 'btw'}
									<div class="px-2.5 pt-1.5 pb-2.5"><Markdown text={item.text} /></div>
								{:else}
									<CodeBlock.Content code={item.text} class="scroll-thin max-h-96" />
								{/if}
							</CodeBlock.Root>
						{:else if item.summary}
							<!-- What happened on the branch that was left, told to the agent: a quiet note, not a message of yours. -->
							<aside
								class="border-l-2 py-1 pl-3 text-xs leading-relaxed text-muted-foreground"
								aria-label="Summary of the branch you left"
								data-item="branch-summary"
								data-id={item.id}
								data-found={hitId === item.id || undefined}
							>
								<p class="mb-0.5 font-medium">
									The agent was told what happened on the branch you left
								</p>
								<p class="whitespace-break-spaces wrap-anywhere">{item.text}</p>
							</aside>
						{:else}
							<Alert.Root
								variant={item.level === 'error' ? 'destructive' : 'default'}
								role={item.level === 'error' ? 'alert' : 'note'}
								data-level={item.level}
								data-id={item.id}
								data-found={hitId === item.id || undefined}
							>
								<Alert.Description class="break-words {item.level === 'warn' ? 'text-warning' : ''}"
									>{item.text}</Alert.Description
								>
								{#if item.failure}
									{@const r = recovery(item.failure)}
									<div class="mt-2 flex flex-wrap items-center gap-2" data-recovery={item.failure}>
										{#if r.hint}<p class="w-full text-xs text-muted-foreground">{r.hint}</p>{/if}
										<!-- Retry sends the last prompt again: only the newest failure, once the run is over. -->
										{#each onaction && !busy && item === items[items.length - 1] ? r.actions : [] as a (a)}
											<Button variant="outline" size="xs" onclick={() => recover(a)}
												>{a === 'retry'
													? 'Retry'
													: a === 'model'
														? 'Switch model'
														: 'Compact'}</Button
											>
										{/each}
									</div>
								{/if}
							</Alert.Root>
						{/if}
					{/each}
				</div>
			{/each}

			{#if busy && items[items.length - 1]?.kind !== 'assistant'}
				<div class="shimmer w-fit text-sm" aria-hidden="true">Working</div>
			{/if}
		</div>
	</div>

	{#if finding}
		<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
		<div
			class="absolute top-3 right-3 z-10 flex items-center gap-1 rounded-lg border bg-popover p-1 text-popover-foreground shadow-md"
			role="search"
			aria-label="Find"
			data-find
			onkeydown={(e) => {
				// Escape closes the bar; it must not reach the page's stop-the-agent shortcut.
				if (e.key === 'Escape') {
					e.stopPropagation();
					closeFind();
				}
			}}
		>
			<Input
				bind:ref={findInput}
				bind:value={query}
				class="h-8 w-40 sm:w-56"
				placeholder="Find in this chat"
				aria-label="Find in this chat"
				autocomplete="off"
				onkeydown={(e) => {
					if (e.key === 'Enter') {
						e.preventDefault();
						go(e.shiftKey ? -1 : 1);
					}
				}}
			/>
			<span
				class="num min-w-12 text-center text-xs text-muted-foreground"
				role="status"
				data-find-count
				>{query.trim()
					? hits.length
						? `${Math.max(cur, 0) + 1} of ${hits.length}`
						: canLoadEarlier
							? 'No matches in the loaded messages'
							: 'No matches'
					: ''}</span
			>
			{#if query.trim() && !hits.length && canLoadEarlier}
				<Button variant="ghost" size="sm" disabled={loadingEarlier} onclick={earlier}
					>Load earlier</Button
				>
			{/if}
			<Button
				variant="ghost"
				size="icon-sm"
				aria-label="Previous match"
				disabled={!hits.length}
				onclick={() => go(-1)}><ChevronUp /></Button
			>
			<Button
				variant="ghost"
				size="icon-sm"
				aria-label="Next match"
				disabled={!hits.length}
				onclick={() => go(1)}><ChevronDown /></Button
			>
			<Button variant="ghost" size="icon-sm" aria-label="Close find" onclick={closeFind}
				><X /></Button
			>
		</div>
	{/if}
	{#if !pinned}
		<Button
			variant="secondary"
			size="sm"
			class="absolute bottom-3 left-1/2 z-10 -translate-x-1/2"
			aria-label="Scroll to the latest message"
			data-to-bottom
			onclick={latest}
		>
			<ArrowDown /> Latest
		</Button>
	{/if}
	<div class="sr-only" aria-live="polite" aria-atomic="true">{announce}</div>
	{#if jumpNote}
		<p
			class="absolute top-3 left-1/2 z-10 -translate-x-1/2 rounded-md bg-secondary px-3 py-1.5 text-sm"
			role="status"
			data-jump-note
		>
			{jumpNote}
		</p>
	{/if}
</div>
