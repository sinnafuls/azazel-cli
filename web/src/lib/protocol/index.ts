// Types of the RPC protocol, from the generated schema, plus what the schema does not carry yet:
// the optional members of the remote protocol (`at`, `since`, `cursor`, `gap`, paged history).
import type { Frame, Request, Attached, Snapshot, MessageRow, ThemeColors } from './rpc';

export type {
	TreeList,
	TreeEntry,
	FileRange,
	ToolOutputRange,
	FileWritten,
	FoundFiles,
	TextHits,
	TextHit,
	SessionHit,
	SessionChanges,
	ChangedFile,
	GitStatus,
	GitDone,
	GitCommitted,
	GitFileStatus,
	GitLog,
	GitCommit,
	GitCommitDetail,
	Frame,
	Request,
	State,
	Member,
	Question,
	ModelRow,
	AccountUsage,
	Window,
	Todo,
	Usage1 as Usage,
	PrimaryAgent,
	ProfileInfo,
	RoleRow,
	Roles,
	CommandRow,
	CommandResult,
	SaveTo,
	SettingRow,
	SettingList,
	SettingChanged,
	ContextReport,
	ContextCategory,
	CostReport,
	ModelSpend,
	SideSpend,
	TrustState,
	DirList,
	Forgotten,
	Image,
	Decision,
	MessageRow,
	Attached,
	Snapshot,
	Streaming,
	RunningTool,
	Queued,
	StreamEvent,
	BrowserInput,
	BrowserState
} from './rpc';

/** What `get_theme` answers and the `theme` frame carries beside its `type`. */
export type TerminalTheme = ThemeColors;

/** One frame of a given `type`, with the log position the host added. */
export type FrameOf<T extends Frame['type']> = Extract<Frame, { type: T }> & { at?: number };
export type AnyFrame = Frame & { at?: number };

/** `Attached` as a remote host answers it: with a cursor and a gap flag. */
export type AttachedRemote = Attached & { cursor?: number; gap?: boolean };
export type SnapshotRemote = Snapshot;

/** Commands the page sends. `id` is added by the client. */
export type Command = Request extends infer R
	? R extends { type: string }
		? Omit<R, 'id'>
		: never
	: never;
export type CommandType = Command['type'];

/** Content blocks of a message, as `azazel-ai` writes them. */
export type Block =
	| { type: 'text'; text: string }
	| { type: 'thinking'; text: string; redacted?: boolean }
	| { type: 'image'; mime: string; data: string }
	| { type: 'tool_call'; id: string; name: string; input: unknown }
	| { type: 'tool_result'; call_id: string; content: Block[]; is_error?: boolean }
	| { type: 'opaque'; provider: string; item: unknown };

export interface WireMessage {
	role: 'user' | 'assistant' | 'tool' | 'system';
	content: Block[];
	meta?: {
		provider?: string;
		model?: string;
		usage?: { input: number; output: number; cache_read?: number; cache_write?: number };
		stop?: string;
		duration_ms?: number;
	};
}

export type Row = Omit<MessageRow, 'message'> & { message: WireMessage };

/** `GET /api/me`. */
export interface Me {
	access: 'view' | 'control';
	expires: string;
	allow_bypass: boolean;
	/** `[remote] full_access`: this device may do anything the terminal can. */
	full_access: boolean;
	/** `[remote] view_files`: a view device may read the session's files. */
	view_files?: boolean;
	/** This device may open a terminal (control link, `[remote] full_access`). */
	terminal?: boolean;
	/** Whether this device may start sessions (`POST /api/sessions`). */
	can_start?: boolean;
	/** The server has speech-to-text set up (`POST /api/transcribe`). */
	transcribe?: boolean;
	/** A newer release than this server, found by its daily check; `container`: pull the new image. */
	update?: { latest: string; container: boolean } | null;
	protocol: number;
	version: string;
}

/** One folder of `POST /api/folders`. */
export interface Folder {
	path: string;
	/** The path as people read it, `~` for the home directory. */
	name: string;
	kind: 'project' | 'root' | 'dir';
	trusted: boolean;
	startable: boolean;
}

/** `POST /api/folders`: the folders to start in, or those inside `at`. */
export interface Folders {
	at: string | null;
	parent: string | null;
	folders: Folder[];
	/** Any folder of the machine may be typed in. */
	anywhere: boolean;
}

/** `POST /api/sessions`. */
export interface NewSession {
	/** Not needed with `resume`: the earlier session works where it did. */
	cwd?: string;
	prompt?: string;
	mode?: string;
	request_id?: string;
	/** The id of an earlier session (`POST /api/history`) to go on with. */
	resume?: string;
	/** Says yes to an untrusted folder, where the server asks the page (`azazel serve`). */
	trust?: boolean;
	/** The id of a connected PC (`GET /api/machines`) whose files and commands it uses. */
	machine?: string;
}

/** One earlier session of `POST /api/history`. */
export interface SavedSession {
	id: string;
	name: string | null;
	cwd: string;
	created: string;
	updated: string;
	first_prompt: string | null;
	messages: number;
	/** The background session that has it open now, if one does. */
	running: string | null;
}

/** One entry of `GET /api/sessions`. */
export interface SessionInfo {
	id: string;
	name: string | null;
	kind: 'background' | 'terminal';
	state: string;
	cwd: string;
	cost_usd: number | null;
	mode: string | null;
	started: string;
	/** Why the last run failed, until the next one starts. */
	error?: string | null;
	/** Sub-agents at work. */
	agents?: number;
	/** The id of the connected PC it works on; absent on the server. */
	machine?: string | null;
}

export const MODES = ['plan', 'manual', 'accept-edits', 'auto', 'bypass'] as const;
export const THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'] as const;
export const TIERS = ['priority', 'standard', 'economy'] as const;
