import { api } from '$lib/api';
import type { SessionInfo } from '$lib/protocol';
import { loadUnread, nextUnread, saveUnread, UNREAD_STORAGE_KEY } from '$lib/attention';
import { ui } from '$lib/ui.svelte';

class Sessions {
	list = $state.raw<SessionInfo[]>([]);
	loaded = $state(false);
	error = $state<string | null>(null);
	/** Sessions that finished while the reader was elsewhere; opening one clears it. */
	unread = $state.raw<ReadonlySet<string>>(
		typeof localStorage === 'undefined' ? new Set() : loadUnread(localStorage)
	);
	private states = new Map<string, string>();
	private timer: ReturnType<typeof setInterval> | null = null;
	private users = 0;

	async refresh() {
		try {
			const list = await api.sessions();
			this.list = list;
			const unread = nextUnread(this.states, list, this.unread, ui.session?.id ?? null);
			if (unread.size !== this.unread.size || [...unread].some((i) => !this.unread.has(i))) {
				this.unread = unread;
				saveUnread(localStorage, unread);
			}
			this.states = new Map(list.map((s) => [s.id, s.state]));
			this.error = null;
		} catch (e) {
			this.error = e instanceof Error ? e.message : String(e);
		} finally {
			this.loaded = true;
		}
	}
	/** Polls while at least one component wants the list and the page is visible. */
	watch() {
		this.users++;
		void this.refresh();
		this.timer ??= setInterval(() => {
			if (document.visibilityState === 'visible') void this.refresh();
		}, 5000);
		return () => {
			if (--this.users === 0 && this.timer) {
				clearInterval(this.timer);
				this.timer = null;
			}
		};
	}
}
export const sessions = new Sessions();

// Another tab opened a session or saw one finish: follow its marks.
if (typeof window !== 'undefined')
	window.addEventListener('storage', (e) => {
		if (e.key === UNREAD_STORAGE_KEY) sessions.unread = loadUnread(localStorage);
	});

/** The states the list shows, in the words of the page. */
export const STATE_LABEL: Record<string, string> = {
	working: 'Working',
	'waiting for you': 'Needs you',
	idle: 'Idle',
	interrupted: 'Interrupted',
	lost: 'Lost'
};
