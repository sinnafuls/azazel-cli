/* Generated from docs/rpc.schema.json by `bun run gen:types`. Do not edit. */

/**
 * One line from the client: a command and the id its response repeats.
 */
export type Request = {
	/**
	 * Any JSON value of the client's choosing; `null` when left out.
	 */
	id?: unknown;
} & Request1;
export type Request1 =
	| {
			type: 'prompt';
			text: string;
			images?: Image[];
			/**
			 * A name of the client's choosing for this prompt, to send it again safely.
			 */
			request_id?: string | null;
	  }
	| {
			type: 'continue_run';
	  }
	| {
			type: 'steer';
			text: string;
			images?: Image[];
			request_id?: string | null;
	  }
	| {
			type: 'follow_up';
			text: string;
			request_id?: string | null;
	  }
	| {
			type: 'queue_edit';
			entry: string;
			text: string;
	  }
	| {
			type: 'queue_remove';
			entry: string;
	  }
	| {
			type: 'queue_move';
			entry: string;
			to: number;
	  }
	| {
			type: 'queue_send_now';
			entry: string;
	  }
	| {
			type: 'abort';
	  }
	| {
			type: 'get_state';
	  }
	| {
			type: 'ping';
	  }
	| {
			type: 'set_model';
			chain: string[];
	  }
	| {
			type: 'set_mode';
			mode: string;
	  }
	| {
			type: 'set_agent';
			agent: string;
	  }
	| {
			type: 'agent_send';
			to: string;
			message: string;
	  }
	| {
			type: 'agent_stop';
			agent: string;
	  }
	| {
			type: 'agent_mention';
			name: string;
			text: string;
	  }
	| {
			type: 'approval_response';
			request_id: string;
			decision: Decision;
			feedback?: string | null;
	  }
	| {
			type: 'ui_response';
			request_id: string;
			/**
			 * The value of a `ui_response`. It may hold credentials, so it is never printed.
			 */
			value?: unknown;
	  }
	| {
			type: 'new_session';
			name?: string | null;
	  }
	| {
			type: 'resume_session';
			session_id?: string | null;
			path?: string | null;
	  }
	| {
			type: 'fork_session';
			entry_id?: string | null;
	  }
	| {
			type: 'list_sessions';
			query?: string | null;
	  }
	| {
			type: 'get_messages';
			leaf?: string | null;
			before?: string | null;
			limit?: number | null;
	  }
	| {
			type: 'get_tool_output';
			call_id: string;
			agent?: string | null;
			redact?: boolean;
			offset?: number | null;
			len?: number | null;
	  }
	| {
			type: 'get_agent_messages';
			agent: string;
			before?: string | null;
			limit?: number | null;
	  }
	| {
			type: 'get_tree';
	  }
	| {
			type: 'set_leaf';
			entry_id: string;
			before?: boolean;
	  }
	| {
			type: 'set_label';
			entry_id: string;
			label: string;
	  }
	| {
			type: 'get_session';
	  }
	| {
			type: 'set_name';
			name: string;
	  }
	| {
			type: 'set_thinking';
			level: string;
	  }
	| {
			type: 'set_tier';
			tier: string;
	  }
	| {
			type: 'compact';
			instructions?: string | null;
	  }
	| {
			type: 'retry';
	  }
	| {
			type: 'rewind';
			entry_id: string;
			/**
			 * What `rewind` takes back.
			 */
			what?: 'both' | 'code' | 'conversation';
	  }
	| {
			type: 'shell';
			command: string;
			share?: boolean;
	  }
	| {
			type: 'export';
			format?: ExportFormat | null;
			path?: string | null;
	  }
	| {
			type: 'btw';
			question: string;
	  }
	| {
			type: 'handoff';
			focus?: string | null;
	  }
	| {
			type: 'list_models';
			all?: boolean;
	  }
	| {
			type: 'list_providers';
	  }
	| {
			type: 'refresh_models';
			provider: string;
	  }
	| {
			type: 'get_logins';
	  }
	| {
			type: 'login_begin';
			provider: string;
	  }
	| {
			type: 'login_finish';
			login_id: string;
			code_or_url: string;
	  }
	| {
			type: 'list_roles';
	  }
	| {
			type: 'set_role';
			role: string;
			chain?: string[] | null;
			/**
			 * Where `set_role` keeps a change.
			 */
			save?: 'session' | 'home' | 'project';
	  }
	| {
			type: 'save_preset';
			name: string;
	  }
	| {
			type: 'apply_preset';
			name: string;
	  }
	| {
			type: 'set_profile';
			name: string;
	  }
	| {
			type: 'save_profile';
			name: string;
	  }
	| {
			type: 'list_commands';
	  }
	| {
			type: 'list_files';
	  }
	| {
			type: 'list_tree';
			path?: string | null;
	  }
	| {
			type: 'read_file';
			path: string;
			offset?: number | null;
			len?: number | null;
			/**
			 * Asks for `lines` and `sha256` (the whole file is read for them); left out otherwise.
			 */
			summary?: boolean | null;
	  }
	| {
			type: 'write_file';
			path: string;
			text: string;
			base_sha256: string;
	  }
	| {
			type: 'find_files';
			query: string;
			limit?: number | null;
	  }
	| {
			type: 'search_text';
			query: string;
			regex?: boolean | null;
			case?: boolean | null;
			limit?: number | null;
	  }
	| {
			type: 'search_sessions';
			query: string;
			limit?: number | null;
			folder?: string | null;
	  }
	| {
			type: 'session_diff';
			path?: string | null;
	  }
	| {
			type: 'git_status';
	  }
	| {
			type: 'git_log';
			limit?: number | null;
			from?: string | null;
			skip?: number | null;
	  }
	| {
			type: 'git_show';
			commit: string;
			path?: string | null;
	  }
	| {
			type: 'git_stage';
			paths: string[];
			confirm?: boolean;
	  }
	| {
			type: 'git_unstage';
			paths: string[];
			confirm?: boolean;
	  }
	| {
			type: 'git_discard';
			paths: string[];
			confirm?: boolean;
			untracked?: boolean;
	  }
	| {
			type: 'git_commit';
			message: string;
			confirm?: boolean;
			amend?: boolean;
	  }
	| {
			type: 'get_usage';
	  }
	| {
			type: 'run_command';
			name: string;
			args?: string;
			only?: CommandOrigin[] | null;
	  }
	| {
			type: 'get_settings';
	  }
	| {
			type: 'set_setting';
			path: string;
			value: unknown;
			/**
			 * Where `set_role` keeps a change.
			 */
			scope?: 'session' | 'home' | 'project';
	  }
	| {
			type: 'get_theme';
			light?: boolean | null;
	  }
	| {
			type: 'get_context';
	  }
	| {
			type: 'get_cost';
	  }
	| {
			type: 'trust_project';
			trusted?: boolean;
	  }
	| {
			type: 'add_dir';
			path: string;
	  }
	| {
			type: 'forget_approvals';
	  }
	| {
			type: 'browser_watch';
			on: boolean;
			width?: number | null;
			height?: number | null;
	  }
	| {
			type: 'browser_take';
			on: boolean;
			force?: boolean;
	  }
	| {
			type: 'browser_input';
			input: BrowserInput;
	  }
	| {
			type: 'browser_sign_in';
			url?: string | null;
	  }
	| {
			type: 'browser_open';
			url?: string | null;
	  }
	| {
			type: 'browser_tab';
			action: BrowserTabAction;
			tab?: string | null;
			url?: string | null;
	  }
	| {
			type: 'attach';
			pid?: number | null;
			/**
			 * What a client that attaches to a background session is sent of what happened before.
			 */
			replay?: 'missed' | 'all' | 'none';
			/**
			 * Resumes after a frame: the `at` of the last frame the client saw. The frames
			 * logged after it follow the response, and nothing before. When the log has no frame
			 * with that `at`, `gap` is set in the answer and `replay` applies instead.
			 */
			since?: number | null;
			/**
			 * The `epoch` of the attach that `since` came from. A session with another epoch
			 * answers with `gap` and replays nothing: its `at`s are not those of that attach.
			 */
			epoch?: string | null;
			/**
			 * Set by a program that drives the session and has nobody behind it (a trigger or a
			 * schedule): the connection is a client of the session, but it does not count as a
			 * person watching, so the loop guard may still stop the run.
			 */
			automated?: boolean;
	  }
	| {
			type: 'stop';
			now?: boolean;
	  };
/**
 * The answer to an `approval_request`.
 */
export type Decision = 'allow' | 'session' | 'always' | 'deny';
/**
 * The file format of `export`.
 */
export type ExportFormat = 'markdown' | 'html' | 'jsonl';
/**
 * Where a command of `list_commands` comes from.
 */
export type CommandOrigin = 'builtin' | 'skill' | 'mcp' | 'custom' | 'script';
/**
 * What a client does in the agents' browser while it has taken it over. `x` and `y` are
 * fractions (0 to 1) of the frame the client sees, from its top left corner.
 */
export type BrowserInput =
	| {
			kind: 'click';
			x: number;
			y: number;
			/**
			 * The button of a click in [`BrowserInput`].
			 */
			button?: 'left' | 'middle' | 'right';
			count?: number;
			continues?: boolean;
	  }
	| {
			kind: 'scroll';
			x: number;
			y: number;
			dy: number;
	  }
	| {
			kind: 'key';
			keys: string;
	  }
	| {
			kind: 'text';
			text: string;
	  }
	| {
			kind: 'navigate';
			url: string;
	  }
	| {
			kind: 'back';
	  }
	| {
			kind: 'forward';
	  }
	| {
			kind: 'reload';
	  };
/**
 * What `browser_tab` does.
 */
export type BrowserTabAction = 'switch' | 'close' | 'new';
/**
 * The value of a `ui_response`. It may hold credentials, so it is never printed.
 */
export type Answer = unknown;
/**
 * What `rewind` takes back.
 */
export type RewindWhat = 'both' | 'code' | 'conversation';
/**
 * Where `set_role` keeps a change.
 */
export type SaveTo = 'session' | 'home' | 'project';
/**
 * The button of a click in [`BrowserInput`].
 */
export type MouseButton = 'left' | 'middle' | 'right';
/**
 * What a client that attaches to a background session is sent of what happened before.
 */
export type Replay = 'missed' | 'all' | 'none';
/**
 * One line from azazel. `type` names the frame; frames of an agent carry its id as `agent`
 * (`lead` for the main agent).
 */
export type Frame =
	| {
			type: 'hello';
			protocol: number;
			version: string;
	  }
	| (Response & {
			type: 'response';
	  })
	| {
			type: 'agent_start';
			agent: string;
	  }
	| {
			type: 'turn_start';
			agent: string;
			turn: number;
	  }
	| {
			type: 'message_start';
			agent: string;
	  }
	| {
			type: 'stream';
			agent: string;
			event: StreamEvent;
	  }
	| {
			type: 'message_end';
			agent: string;
			message: unknown;
			/**
			 * Tokens in the lead's context once this message is in it.
			 */
			context_tokens?: number | null;
			/**
			 * The model's context window.
			 */
			context_window?: number | null;
	  }
	| {
			type: 'tool_start';
			agent: string;
			call_id: string;
			name: string;
			input: unknown;
	  }
	| {
			type: 'tool_update';
			agent: string;
			call_id: string;
			text: string;
			/**
			 * `text` is the last lines the tool printed and replaces what was shown; otherwise it
			 * is one more line.
			 */
			replace?: boolean;
	  }
	| {
			type: 'tool_end';
			agent: string;
			call_id: string;
			output: ToolOutput;
			duration_ms: number;
	  }
	| {
			type: 'turn_end';
			agent: string;
	  }
	| {
			type: 'retry';
			agent: string;
			attempt: number;
			model: string;
			/**
			 * The model had sent nothing for this many seconds; absent after any other failure.
			 */
			stalled_secs?: number | null;
			/**
			 * How many times the model is asked in all before the chain moves on; absent when
			 * that is unlimited or not known.
			 */
			max_attempts?: number | null;
			/**
			 * How long the router waits before it asks again, in milliseconds.
			 */
			delay_ms?: number | null;
			/**
			 * Why the attempt failed, as the provider said it.
			 */
			error?: string | null;
	  }
	| {
			type: 'fallback';
			agent: string;
			from: string;
			to: string;
	  }
	| {
			type: 'account';
			agent: string;
			provider: string;
			from: string;
			to: string;
			until: number;
			limit: string;
	  }
	| {
			type: 'profile_changed';
			/**
			 * The profile the session was on, when it was on one.
			 */
			from?: string | null;
			to: string;
			/**
			 * Why: `user` (a command, from a client or the terminal), `limit` (the provider
			 * reported a usage limit) or `reset` (the limit window has reset).
			 */
			reason: string;
			/**
			 * For `limit`: when the window resets, in Unix seconds.
			 */
			until?: number | null;
			/**
			 * For `limit`: which limit it was, e.g. `5-hour limit`.
			 */
			limit?: string | null;
	  }
	| {
			type: 'tier_dropped';
			agent: string;
			model: string;
			tier: string;
	  }
	| {
			type: 'rule';
			agent: string;
			name: string;
	  }
	| {
			type: 'compaction';
			agent: string;
			tokens_before: number;
			tokens_after: number;
	  }
	| {
			type: 'notice';
			agent: string;
			text: string;
	  }
	| {
			type: 'idle';
			agent: string;
			stop: string;
	  }
	| {
			type: 'failed';
			agent: string;
			error: string;
			/**
			 * What kind of failure it was (`other` when the host could not tell); a page offers recovery by it.
			 */
			kind?: FailureKind | null;
	  }
	| {
			type: 'roster';
			members: Member[];
	  }
	| {
			type: 'todo';
			items: Todo[];
	  }
	| {
			type: 'approval_request';
			request_id: string;
			agent: string;
			tool: string;
			/**
			 * `read`, `write`, `exec` or `net`.
			 */
			access: string;
			/**
			 * What permission rules are matched against: paths, commands, `domain:<host>`.
			 */
			subjects: string[];
			input: unknown;
			/**
			 * The allow rule that `always` would add.
			 */
			rule?: string | null;
			/**
			 * A remark to show, such as a cost warning.
			 */
			note?: string | null;
			/**
			 * The call would destroy work: approval should not be the answer a stray key gives.
			 */
			destructive?: boolean;
			/**
			 * The call reads or writes a secret file (`.env`, a private key): `session` allows that
			 * file until the session ends, and `always` is not on offer.
			 */
			secret?: boolean;
			/**
			 * The background job (`lua-1`) whose script is paused at this call; it runs again from
			 * the start once the request is answered.
			 */
			job?: string | null;
	  }
	| ((
			| (Question & {
					kind: 'ask';
			  })
			| {
					kind: 'form';
					questions: Question[];
			  }
			| {
					kind: 'confirm';
					prompt: string;
			  }
			| {
					kind: 'select';
					prompt: string;
					options: string[];
			  }
			| {
					kind: 'input';
					prompt: string;
					secret?: boolean;
			  }
			| {
					kind: 'secrets';
					purpose: string;
					/**
					 * The file the values are written to, resolved.
					 */
					path: string;
					fields: SecretFieldRow[];
					/**
					 * What the user should know first (the file is not ignored by git).
					 */
					warnings?: string[];
			  }
			| {
					kind: 'plan';
					path: string;
					plan: string;
			  }
			| {
					kind: 'notify';
					level: string;
					text: string;
			  }
	  ) & {
			type: 'ui_request';
			request_id: string;
	  })
	| {
			type: 'btw_delta';
			id: unknown;
			delta: string;
	  }
	| {
			type: 'user_input';
			kind: string;
			text: string;
			agent?: string | null;
			/**
			 * The `request_id` the client named the input with, so that a client that sent it
			 * and then reads it back after a dropped connection can tell it is its own.
			 */
			request_id?: string | null;
	  }
	| {
			type: 'queue';
			queue: Queued[];
	  }
	| (ThemeColors & {
			type: 'theme';
	  })
	| {
			type: 'request_closed';
			request_id: string;
	  }
	| {
			type: 'browser_frame';
			tab: string;
			data: string;
			width: number;
			height: number;
			seq: number;
	  }
	| (BrowserState & {
			type: 'browser_state';
	  })
	| {
			type: 'gap';
	  };
/**
 * A part of the message the model is writing. Deltas are for display; `message_end` carries
 * the complete message.
 */
export type StreamEvent =
	| {
			type: 'start';
	  }
	| {
			type: 'text_delta';
			index: number;
			delta: string;
	  }
	| {
			type: 'thinking_delta';
			index: number;
			delta: string;
	  }
	| {
			type: 'tool_call_start';
			index: number;
			id: string;
			name: string;
	  }
	| {
			type: 'tool_call_delta';
			index: number;
			delta: string;
	  }
	| {
			type: 'block_end';
			index: number;
			block: unknown;
	  };
/**
 * What went wrong in a failed run, for a client that offers a way out.
 */
export type FailureKind =
	'auth' | 'rate_limit' | 'network' | 'context_too_long' | 'provider' | 'compaction' | 'other';
/**
 * How an `ask` request is answered.
 */
export type AskKind = 'select' | 'multiselect' | 'text' | 'confirm';
/**
 * Where a role's chain comes from.
 */
export type RoleSource = ('home' | 'project' | 'project_local') | 'builtin' | 'session' | 'unset';
/**
 * The data of `run_command`.
 */
export type CommandResult =
	| {
			outcome: 'done';
	  }
	| {
			outcome: 'show';
			text: string;
	  }
	| {
			outcome: 'prompt';
			text: string;
	  };
/**
 * What an entry of a folder is.
 */
export type TreeKind = ('file' | 'dir' | 'other') | 'symlink';

/**
 * Protocol 1 of `azazel rpc`. Each line is one JSON object: a Request from the client, or a Frame from azazel.
 */
export interface Rpc {
	Request?: Request;
	Image?: Image;
	Decision?: Decision;
	Answer?: Answer;
	RewindWhat?: RewindWhat;
	ExportFormat?: ExportFormat;
	SaveTo?: SaveTo;
	CommandOrigin?: CommandOrigin;
	BrowserInput?: BrowserInput;
	MouseButton?: MouseButton;
	BrowserTabAction?: BrowserTabAction;
	Replay?: Replay;
	Frame?: Frame;
	Response?: Response;
	StreamEvent?: StreamEvent;
	ToolOutput?: ToolOutput;
	FailureKind?: FailureKind;
	Member?: Member;
	Todo?: Todo;
	AskKind?: AskKind;
	Question?: Question;
	SecretFieldRow?: SecretFieldRow;
	Queued?: Queued;
	ThemeColors?: ThemeColors;
	BrowserTab?: BrowserTab;
	BrowserState?: BrowserState;
	State?: State;
	Usage?: Usage1;
	PrimaryAgent?: PrimaryAgent;
	ProfileInfo?: ProfileInfo;
	Models?: Models;
	SessionRow?: SessionRow;
	MessageRow?: MessageRow;
	TreeRow?: TreeRow;
	ModelRow?: ModelRow;
	ModelCost?: ModelCost;
	ProviderRow?: ProviderRow;
	LoginRow?: LoginRow;
	Refreshed?: Refreshed;
	RefreshRefusal?: RefreshRefusal;
	LoginBegun?: LoginBegun;
	Roles?: Roles;
	RoleRow?: RoleRow;
	RoleSource?: RoleSource;
	AccountUsage?: AccountUsage;
	Window?: Window;
	UsageBlock?: UsageBlock;
	ShellResult?: ShellResult;
	Exported?: Exported;
	BtwAnswer?: BtwAnswer;
	Handoff?: Handoff;
	CommandResult?: CommandResult;
	Attached?: Attached;
	Snapshot?: Snapshot1;
	Streaming?: Streaming;
	RunningTool?: RunningTool;
	RunState?: RunState;
	Mentioned?: Mentioned;
	SessionCopy?: SessionCopy;
	CommandRow?: CommandRow;
	SettingList?: SettingList;
	SettingRow?: SettingRow;
	SettingChanged?: SettingChanged;
	ContextReport?: ContextReport;
	ContextCategory?: ContextCategory;
	CostReport?: CostReport;
	ModelSpend?: ModelSpend;
	SideSpend?: SideSpend;
	TrustState?: TrustState;
	DirList?: DirList;
	Forgotten?: Forgotten;
	TreeList?: TreeList;
	TreeEntry?: TreeEntry;
	TreeKind?: TreeKind;
	FileRange?: FileRange;
	ToolOutputRange?: ToolOutputRange;
	FileWritten?: FileWritten;
	FoundFiles?: FoundFiles;
	TextHits?: TextHits;
	TextHit?: TextHit;
	SessionHit?: SessionHit;
	SessionChanges?: SessionChanges;
	ChangedFile?: ChangedFile;
	GitStatus?: GitStatus;
	GitFileStatus?: GitFileStatus;
	GitDone?: GitDone;
	GitCommitted?: GitCommitted;
	GitLog?: GitLog;
	GitCommit?: GitCommit;
	GitCommitDetail?: GitCommitDetail;
}
/**
 * An image sent with a prompt.
 */
export interface Image {
	/**
	 * For example `image/png`.
	 */
	mime: string;
	/**
	 * The bytes, base64-encoded.
	 */
	data: string;
}
/**
 * The answer to one command. `data` is present when `success` is true, `error` when it is not.
 */
export interface Response {
	/**
	 * The `id` of the command; `null` for a line that was not a command.
	 */
	id?: unknown;
	success: boolean;
	data?: unknown;
	error?: string | null;
	/**
	 * Why a failed command failed, when a client may want to tell: `refused` is the access of
	 * the device (`azazel remote` refuses a command it does not allow it).
	 */
	code?: string | null;
}
/**
 * What a tool returned.
 */
export interface ToolOutput {
	/**
	 * `text` and `image` blocks.
	 */
	content: unknown[];
	is_error: boolean;
	/**
	 * Structured data for display (diffs, exit codes); the model never sees it.
	 */
	details?: unknown;
	/**
	 * Set by a server that cut the text for a slow link: the size in bytes of the text before it
	 * was cut. `get_tool_output` returns the whole of it.
	 */
	truncated_bytes?: number | null;
}
/**
 * One agent of the roster.
 */
export interface Member {
	id: string;
	/**
	 * The agent definition it runs as; `lead` for the main agent.
	 */
	def: string;
	parent?: string | null;
	depth: number;
	/**
	 * `queued`, `running`, `waiting for approval`, `idle`, `done`, `failed` or `stopped`.
	 */
	state: string;
	elapsed_ms: number;
	tokens: number;
	cost_usd?: number | null;
	/**
	 * What a running agent is doing, in a few words.
	 */
	activity?: string | null;
}
/**
 * One item of the lead's task list.
 */
export interface Todo {
	text: string;
	/**
	 * `pending`, `in_progress` or `done`.
	 */
	status: string;
}
/**
 * A question from an agent: an `ask` request, or one of the questions of a `form`.
 */
export interface Question {
	question: string;
	/**
	 * A word or two naming the question among the others of a form.
	 */
	header?: string | null;
	/**
	 * What the user needs to know to answer, to be shown with the question.
	 */
	context?: string | null;
	/**
	 * Code the question is about, to be shown with it as it is written.
	 */
	code?: string | null;
	/**
	 * A unified diff the question is about, to be shown with it.
	 */
	diff?: string | null;
	/**
	 * Always sent; a client reads a request without it with [`AskKind::of`].
	 */
	expects?: AskKind | null;
	/**
	 * The choices of a `select` or `multiselect`; empty otherwise.
	 */
	options?: string[];
	/**
	 * Whether `expects` is `multiselect`.
	 */
	multi?: boolean;
	/**
	 * The answer the agent would give: one of `options`, or `yes` or `no` for a `confirm`.
	 */
	recommended?: string | null;
	allow_freeform?: boolean;
}
/**
 * One value a `secrets` request asks for.
 */
export interface SecretFieldRow {
	/**
	 * The variable the value is stored as.
	 */
	name: string;
	description?: string | null;
	/**
	 * Whether the value is hidden from the model in later results. When it is false, tell the
	 * user that the model may see this one.
	 */
	redact?: boolean;
}
/**
 * Input the lead has not taken up yet. `kind` is `prompt`, `steer` or `follow_up`.
 */
export interface Queued {
	/**
	 * Names the entry for `queue_edit`, `queue_remove` and `queue_move`: the `request_id` it
	 * was sent with, or one the session made up for a follow-up that had none.
	 */
	id?: string;
	kind: string;
	text: string;
}
/**
 * The data of `get_theme` and the `theme` frame.
 */
export interface ThemeColors {
	/**
	 * The theme as the setting names it (`auto`, `nord`, a file's name).
	 */
	name: string;
	/**
	 * Whether the palette is one for a light background.
	 */
	light: boolean;
	/**
	 * Every colour role (`text`, `muted`, `accent`, `code_bg`, `user_bg`, `diff_add_bg`, ...) as
	 * `#rrggbb`. The terminal's own colours are given as a usual dark or light terminal has them.
	 */
	roles: {
		[k: string]: string;
	};
}
/**
 * The data of the browser commands and the `browser_state` frame.
 */
export interface BrowserState {
	/**
	 * Whether a browser is running.
	 */
	running?: boolean;
	/**
	 * Whether its window is shown on the machine that runs azazel.
	 */
	visible?: boolean;
	/**
	 * The tab that is shown.
	 */
	tab?: string | null;
	url?: string | null;
	title?: string | null;
	/**
	 * Every open tab, in the order they were opened.
	 */
	tabs?: BrowserTab[];
	/**
	 * Whether a client has taken the browser over and the agents wait.
	 */
	held?: boolean;
	/**
	 * Whether that client is the one this state is sent to.
	 */
	held_by_you?: boolean;
	/**
	 * How many clients watch the browser.
	 */
	watchers?: number;
}
/**
 * One open tab of the agents' browser, in [`BrowserState`].
 */
export interface BrowserTab {
	/**
	 * The name the agents and `browser_tab` use for it.
	 */
	name?: string;
	title?: string | null;
	url?: string | null;
}
/**
 * The session as `get_state` and the session commands report it.
 */
export interface State {
	session_id: string;
	/**
	 * The session file.
	 */
	session_file?: string;
	/**
	 * The session's name, once it has one.
	 */
	name?: string | null;
	cwd: string;
	/**
	 * The permission mode.
	 */
	mode: string;
	/**
	 * Whether the lead is working.
	 */
	busy: boolean;
	/**
	 * The lead's request number within the current prompt; 0 before the first.
	 */
	turn: number;
	/**
	 * The model that answered most recently.
	 */
	model?: string | null;
	/**
	 * The virtual model (`virtual/<name>`) that picked `model` for that request, when the
	 * chain names one.
	 */
	via?: string | null;
	/**
	 * The virtual models extensions define, as `virtual/<name>`; `set_model` takes them.
	 */
	virtual_models?: string[];
	/**
	 * The lead's model chain as given, e.g. `["@default"]`.
	 */
	chain: string[];
	thinking: string;
	/**
	 * The service tier, when one is on.
	 */
	tier?: string | null;
	context_tokens: number;
	context_window: number;
	usage: Usage;
	/**
	 * How many model requests the lead has made.
	 */
	requests?: number;
	/**
	 * The roster.
	 */
	agents: Member[];
	/**
	 * The checked-out git branch of the project.
	 */
	branch?: string | null;
	/**
	 * Whether coordinator mode is on.
	 */
	coordinator?: boolean;
	/**
	 * The primary agent the lead is (`build`, `plan`, ...).
	 */
	agent?: string;
	/**
	 * The primary agents `set_agent` takes, in the order a client steps through them.
	 */
	primary_agents?: PrimaryAgent[];
	/**
	 * The open goal, in a few words.
	 */
	goal?: string | null;
	/**
	 * The lead's task list.
	 */
	todo?: Todo[];
	/**
	 * The model each role (`default`, `smol`, ...) resolves to first.
	 */
	roles?: {
		[k: string]: string;
	};
	/**
	 * The profile the session last moved to, or the one `--profile` named.
	 */
	profile?: string | null;
	/**
	 * The profiles `set_profile` takes: the built-in ones, then those of the configuration.
	 */
	profiles?: ProfileInfo[];
	/**
	 * Where the session's last run stopped, when the end of a process cut it short and
	 * `continue_run` can go on with it.
	 */
	interrupted?: string | null;
	/**
	 * Whether the terminal shows the model's thinking (`tui.show_thinking`), so that a client
	 * can follow it.
	 */
	show_thinking?: boolean;
	/**
	 * Seconds until the provider drops the lead's prompt cache, when nothing reads it first;
	 * `0` once it has run out. Absent while the lead works, and when the cache is too small
	 * to matter. Counted from the moment the state was made: a client that shows a clock
	 * starts it when the answer arrives.
	 */
	cache_left_secs?: number | null;
	/**
	 * How long the provider keeps the cache, in seconds, with `cache_left_secs`.
	 */
	cache_ttl_secs?: number | null;
	/**
	 * Whether the code was checked since it was last changed: absent while nothing was changed,
	 * `false` after a change to a file other than prose, `true` once a build, test or lint ran after
	 * it. Counts the changes and checks of every agent of the session.
	 */
	checked?: boolean | null;
}
/**
 * Totals of the lead.
 */
export interface Usage {
	input?: number;
	output?: number;
	cache_read?: number;
	cache_write?: number;
	reasoning?: number;
	/**
	 * Absent when no price is known for the model.
	 */
	cost_usd?: number | null;
}
/**
 * A primary agent: a persona the lead can be.
 */
export interface PrimaryAgent {
	name: string;
	description: string;
	/**
	 * `#rrggbb`, when the definition gives the agent a colour.
	 */
	color?: string | null;
}
/**
 * A profile: a named set of role chains.
 */
export interface ProfileInfo {
	name: string;
	/**
	 * `builtin`, `user` (the home config) or `project`.
	 */
	source: string;
	/**
	 * Whether every provider the profile names exists and has a login.
	 */
	usable: boolean;
	/**
	 * The providers the profile names that have no login.
	 */
	missing_logins?: string[];
	/**
	 * The providers the profile names that this session has none of (a typo, or an extension
	 * that is not installed).
	 */
	unknown_providers?: string[];
	/**
	 * The first model of each role the profile sets, as `provider/id[:level]`.
	 */
	roles?: {
		[k: string]: string;
	};
}
/**
 * Token and cost totals.
 */
export interface Usage1 {
	input?: number;
	output?: number;
	cache_read?: number;
	cache_write?: number;
	reasoning?: number;
	/**
	 * Absent when no price is known for the model.
	 */
	cost_usd?: number | null;
}
/**
 * The data of `set_model`: the usable models the chain resolves to.
 */
export interface Models {
	models: string[];
}
/**
 * One saved session.
 */
export interface SessionRow {
	id: string;
	/**
	 * The session file.
	 */
	path: string;
	name?: string | null;
	/**
	 * When it was created and when its last entry was written, RFC 3339.
	 */
	created: string;
	updated: string;
	/**
	 * The first message you sent.
	 */
	first_prompt?: string | null;
	messages: number;
	prompts: number;
	pinned: boolean;
	usage: Usage1;
	/**
	 * With a `query`: the lines that matched.
	 */
	matches?: string[];
}
/**
 * One message of a branch.
 */
export interface MessageRow {
	entry_id: string;
	timestamp: string;
	/**
	 * `role` (`user`, `assistant`, `tool`), `content` blocks and, for replies, `meta`.
	 */
	message: unknown;
}
/**
 * One entry of the session file.
 */
export interface TreeRow {
	id: string;
	parent_id?: string | null;
	timestamp: string;
	/**
	 * `message`, `checkpoint`, `model_change`, `compaction`, `label`, ...
	 */
	kind: string;
	/**
	 * For a message: `user`, `assistant` or `tool`.
	 */
	role?: string | null;
	/**
	 * For a message: the start of its text. For a `label` or a `session_info`: the label or
	 * the name.
	 */
	text?: string | null;
	/**
	 * For a `label`: the entry it labels. For a `checkpoint`: the entry it was taken after.
	 */
	target_id?: string | null;
	/**
	 * Whether the entry is on the branch that ends at the current leaf, or, for an entry of a
	 * run's journal (`run_started`, ...), hangs from that branch.
	 */
	current: boolean;
	/**
	 * For a `checkpoint`: whether its snapshot is done, so a rewind can go back to it. A
	 * checkpoint of the prompt being started is not resolved until its snapshot finishes.
	 */
	resolved?: boolean;
}
/**
 * One model of `list_models`.
 */
export interface ModelRow {
	/**
	 * `provider/id`.
	 */
	model: string;
	provider: string;
	id: string;
	/**
	 * What the model is called in lists, when that is more than its id.
	 */
	name?: string | null;
	context_window: number;
	max_output: number;
	vision: boolean;
	reasoning: boolean;
	/**
	 * The thinking levels the model takes; empty for every level when `reasoning` is set.
	 */
	thinking_levels?: string[];
	/**
	 * USD per million tokens.
	 */
	cost?: ModelCost | null;
	/**
	 * Its provider has a credential, or needs none, and the account's plan includes the model.
	 */
	usable: boolean;
	/**
	 * Its provider is used through a subscription sign-in: it is not paid by the token.
	 */
	login?: boolean;
	/**
	 * Why the model cannot be used although its provider can: the plan does not include it.
	 */
	unavailable?: string | null;
}
export interface ModelCost {
	input: number;
	output: number;
}
/**
 * One provider of `list_providers`.
 */
export interface ProviderRow {
	id: string;
	name: string;
	/**
	 * It has a credential, or needs none.
	 */
	usable: boolean;
	/**
	 * The credential in use is a subscription sign-in.
	 */
	login: boolean;
	/**
	 * Where the credential comes from (`OPENAI_API_KEY`, `auth.json (login)`), when there is one.
	 */
	source?: string | null;
	/**
	 * The environment variables a key is read from.
	 */
	env?: string[];
	/**
	 * It can be signed in to with an account.
	 */
	oauth: boolean;
	/**
	 * How many models it has: as it listed them this session, else as the catalogue knows them.
	 */
	models: number;
}
/**
 * One stored sign-in of `get_logins`.
 */
export interface LoginRow {
	provider: string;
	/**
	 * The account: `default`, or the label the login was kept under (`azazel login --as`).
	 */
	label: string;
	/**
	 * When the sign-in was made, in Unix seconds. Left out for a login made before azazel kept
	 * the time.
	 */
	signed_in_at?: number | null;
	/**
	 * When the access token stops working, in Unix seconds. A refresh moves it on, so it is
	 * not when the sign-in ends: that is the provider's to decide and is not known. Left out
	 * when the provider gave the token no end.
	 */
	expires_at?: number | null;
	/**
	 * The last time the access token was renewed. Left out until one was tried.
	 */
	last_refresh?: Refreshed | null;
}
/**
 * How the last renewal of an access token went.
 */
export interface Refreshed {
	/**
	 * When it was tried, in Unix seconds.
	 */
	at: number;
	/**
	 * Whether the provider gave a new token.
	 */
	ok: boolean;
	/**
	 * What the provider said when it turned the refresh token down. Left out when the renewal
	 * worked, and when it failed for another reason (no network, no answer).
	 */
	error?: RefreshRefusal | null;
}
/**
 * A provider's refusal of a refresh token. Not secret: the status, the OAuth error code and the
 * provider's own words.
 */
export interface RefreshRefusal {
	/**
	 * The HTTP status of the answer.
	 */
	status?: number | null;
	/**
	 * The `error` member of the answer, such as `invalid_grant`.
	 */
	code: string;
	/**
	 * The `error_description` member, cut to 300 characters. Left out when the provider sent none.
	 */
	description?: string;
}
/**
 * The data of `login_begin`.
 */
export interface LoginBegun {
	/**
	 * What `login_finish` is given.
	 */
	id: string;
	/**
	 * The page to sign in on.
	 */
	url: string;
}
/**
 * The data of `list_roles`, `set_role`, `save_preset` and `apply_preset`.
 */
export interface Roles {
	roles: RoleRow[];
	/**
	 * The names of the saved presets.
	 */
	presets: string[];
	/**
	 * Whether `set_role` may write the project's config (the project is trusted).
	 */
	project: boolean;
}
/**
 * One model role.
 */
export interface RoleRow {
	role: string;
	/**
	 * As configured, e.g. `["anthropic/claude-opus-5-5:high", "@slow"]`.
	 */
	chain: string[];
	source: RoleSource;
	/**
	 * The built-in value the role falls back to when nothing sets it.
	 */
	builtin?: string[];
	/**
	 * The usable models the chain resolves to, in order, as `provider/id[:level]`.
	 */
	resolved: string[];
	/**
	 * The thinking level of the first model, when the chain names one with the model.
	 */
	thinking?: string | null;
}
/**
 * The usage windows of one provider account.
 */
export interface AccountUsage {
	provider: string;
	account: string;
	windows: Window[];
	/**
	 * Unix seconds until which the account is out of allowance for every model.
	 */
	blocked_until?: number | null;
	/**
	 * Every block of the account, those for the models of one scope included.
	 */
	blocks?: UsageBlock[];
}
/**
 * One usage window of an account, as the provider last reported it.
 */
export interface Window {
	/**
	 * `5h`, `7d`, `7d-fable`, `overage`.
	 */
	name: string;
	/**
	 * The share that is used, 0.0 to 1.0.
	 */
	used: number;
	/**
	 * Unix seconds.
	 */
	resets_at?: number | null;
	/**
	 * `allowed`, `allowed_warning`, `rejected`, or whatever else the provider said.
	 */
	status: string;
	/**
	 * What the window counts when that is not every request: a model family such as `Fable`.
	 */
	scope?: string | null;
}
/**
 * An account that takes no requests until a time.
 */
export interface UsageBlock {
	/**
	 * Unix seconds until which the account is left alone.
	 */
	until: number;
	/**
	 * Unix seconds at which the provider last refused.
	 */
	since?: number;
	/**
	 * The window that ran out, by name, when the provider named one.
	 */
	window?: string | null;
	/**
	 * The models it holds for, as the scope of that window; absent for every model.
	 */
	scope?: string | null;
}
/**
 * The data of `shell`.
 */
export interface ShellResult {
	output: string;
	/**
	 * `exit code: 0`, `killed`, or why the command could not start.
	 */
	status: string;
}
/**
 * The data of `export`.
 */
export interface Exported {
	path: string;
}
/**
 * The data of `btw`.
 */
export interface BtwAnswer {
	answer: string;
	/**
	 * The model that answered.
	 */
	model: string;
	/**
	 * Tools the model tried to use anyway; those calls were dropped.
	 */
	dropped_tools?: string[];
}
/**
 * The data of `handoff`.
 */
export interface Handoff {
	/**
	 * The session that is open now, which continues the work.
	 */
	session_id: string;
	/**
	 * The session the work was handed off from.
	 */
	from: string;
}
/**
 * The data of `attach`.
 */
export interface Attached {
	/**
	 * The id of the background session, as `azazel ps` lists it.
	 */
	host: string;
	/**
	 * The process that runs it.
	 */
	pid: number;
	session_id: string;
	/**
	 * The session file.
	 */
	session_file: string;
	/**
	 * How many clients are attached, this one counted.
	 */
	clients?: number;
	snapshot?: Snapshot;
	/**
	 * The `at` the next frame will have: where live frames begin.
	 */
	cursor?: number;
	/**
	 * True when `since` named a frame the log does not hold; the client resynchronises with
	 * `get_messages`.
	 */
	gap?: boolean;
	/**
	 * What numbers this session's frames: `at`s of another epoch mean nothing here.
	 */
	epoch?: string | null;
	/**
	 * The `at` of the last frame before `cursor`, which is what to send as `since` when no
	 * frame arrives after this answer. Absent when the session has sent no frame yet.
	 */
	last_at?: number | null;
}
/**
 * Where the session stands at this moment.
 */
export interface Snapshot {
	/**
	 * Whether the lead is working.
	 */
	busy?: boolean;
	/**
	 * Why the lead's latest run failed, cleared when its next run starts.
	 */
	last_error?: string | null;
	/**
	 * The last messages of the conversation, oldest first.
	 */
	tail?: MessageRow[];
	/**
	 * The replies being written, one per agent that is writing one.
	 */
	streaming?: Streaming[];
	/**
	 * The tool calls that are running.
	 */
	tools?: RunningTool[];
	/**
	 * What clients sent the lead that it has not taken up yet, oldest first.
	 */
	queue?: Queued[];
	/**
	 * The ids of the requests that wait for an answer; the requests follow as frames.
	 */
	pending?: string[];
	/**
	 * The `approval_request` and `ui_request` frames of those requests, oldest first, for a
	 * client that lost its copy.
	 */
	requests?: Frame[];
}
/**
 * A reply in the making.
 */
export interface Streaming {
	agent: string;
	/**
	 * The text so far.
	 */
	text: string;
	/**
	 * The thinking so far.
	 */
	thinking?: string;
}
/**
 * A tool call that has started and not ended.
 */
export interface RunningTool {
	agent: string;
	call_id: string;
	name: string;
	input: unknown;
	/**
	 * For how long it has run.
	 */
	elapsed_ms: number;
}
/**
 * A background session at the moment a client attaches: what a client needs to show the work
 * in progress before the frames that follow.
 */
export interface Snapshot1 {
	/**
	 * Whether the lead is working.
	 */
	busy?: boolean;
	/**
	 * Why the lead's latest run failed, cleared when its next run starts.
	 */
	last_error?: string | null;
	/**
	 * The last messages of the conversation, oldest first.
	 */
	tail?: MessageRow[];
	/**
	 * The replies being written, one per agent that is writing one.
	 */
	streaming?: Streaming[];
	/**
	 * The tool calls that are running.
	 */
	tools?: RunningTool[];
	/**
	 * What clients sent the lead that it has not taken up yet, oldest first.
	 */
	queue?: Queued[];
	/**
	 * The ids of the requests that wait for an answer; the requests follow as frames.
	 */
	pending?: string[];
	/**
	 * The `approval_request` and `ui_request` frames of those requests, oldest first, for a
	 * client that lost its copy.
	 */
	requests?: Frame[];
}
/**
 * The data of a `prompt` that carries a `request_id`, and of `continue_run`: where a run
 * stands.
 */
export interface RunState {
	/**
	 * The `request_id` of the prompt that started the run, when it had one.
	 */
	request_id?: string | null;
	/**
	 * The run as the session file names it; absent until the lead has taken the prompt up.
	 * `continue_run` on a stopped or failed run starts a new run under the same `request_id`,
	 * which then answers with that run's `run_id`, `stop` and `text`.
	 */
	run_id?: string | null;
	/**
	 * `queued` (the lead has not taken it up yet), `running` or `ended`.
	 */
	state: string;
	/**
	 * Whether this answers a prompt that had been sent before: nothing was started.
	 */
	duplicate?: boolean;
	/**
	 * How an ended run ended: a stop reason of `idle`, or `failed`.
	 */
	stop?: string | null;
	/**
	 * The last thing the lead said in the run.
	 */
	text?: string | null;
}
/**
 * The data of `agent_mention`.
 */
export interface Mentioned {
	/**
	 * The agent the text went to.
	 */
	agent: string;
	/**
	 * Whether the agent was started for it.
	 */
	started: boolean;
}
/**
 * The data of `get_session`: the session file's first line and its entries, as they are
 * stored, and the entry the conversation continues from.
 */
export interface SessionCopy {
	/**
	 * The session file.
	 */
	path: string;
	header: unknown;
	entries: unknown[];
	leaf?: string | null;
}
/**
 * One command of `list_commands`.
 */
export interface CommandRow {
	name: string;
	description: string;
	/**
	 * Where a command of `list_commands` comes from.
	 */
	source: 'builtin' | 'skill' | 'mcp' | 'custom' | 'script';
}
/**
 * The data of `get_settings`.
 */
export interface SettingList {
	settings: SettingRow[];
	/**
	 * The pages in the order of the settings screen's tabs.
	 */
	pages: string[];
	/**
	 * Whether the project is trusted, which `set_setting` with `scope: project` needs.
	 */
	project: boolean;
	/**
	 * The files `home` and `project` write.
	 */
	home_config: string;
	project_config: string;
}
/**
 * One setting of `get_settings`.
 */
export interface SettingRow {
	/**
	 * Where it lives in the config file, as `table.key`.
	 */
	path: string;
	/**
	 * The page of the settings screen it is on (`Appearance`), and the heading it stands under.
	 */
	page: string;
	group: string;
	label: string;
	/**
	 * How it is edited: `switch` (a boolean), `choice` (one of `choices`), `theme` (one of
	 * `choices`, the themes there are), `number`, `text`, `list` (of texts), `table` (of names
	 * to values) or `role` (a model chain, which `set_role` changes).
	 */
	kind: string;
	choices?: string[];
	/**
	 * The running session takes a new value at once; the others apply to the next session.
	 */
	live: boolean;
	description: string;
	/**
	 * The value in effect; `null` when nothing sets it and it has no default.
	 */
	value: unknown;
	/**
	 * `null` for a setting with no default (the `default` role).
	 */
	default: {
		[k: string]: unknown;
	};
	/**
	 * Who set the value in effect: `session`, `flag` (the command line), `env`, `local`
	 * (`config.local.toml`), `project` or `home`; absent when it is the default.
	 */
	source?: string | null;
	/**
	 * A project's config may set it only once the project is trusted.
	 */
	gated: boolean;
}
/**
 * The data of `set_setting`.
 */
export interface SettingChanged {
	setting: SettingRow1;
	/**
	 * What happened, as the terminal says it (`tui.theme = nord`).
	 */
	message: string;
}
/**
 * One setting of `get_settings`.
 */
export interface SettingRow1 {
	/**
	 * Where it lives in the config file, as `table.key`.
	 */
	path: string;
	/**
	 * The page of the settings screen it is on (`Appearance`), and the heading it stands under.
	 */
	page: string;
	group: string;
	label: string;
	/**
	 * How it is edited: `switch` (a boolean), `choice` (one of `choices`), `theme` (one of
	 * `choices`, the themes there are), `number`, `text`, `list` (of texts), `table` (of names
	 * to values) or `role` (a model chain, which `set_role` changes).
	 */
	kind: string;
	choices?: string[];
	/**
	 * The running session takes a new value at once; the others apply to the next session.
	 */
	live: boolean;
	description: string;
	/**
	 * The value in effect; `null` when nothing sets it and it has no default.
	 */
	value: unknown;
	/**
	 * `null` for a setting with no default (the `default` role).
	 */
	default: {
		[k: string]: unknown;
	};
	/**
	 * Who set the value in effect: `session`, `flag` (the command line), `env`, `local`
	 * (`config.local.toml`), `project` or `home`; absent when it is the default.
	 */
	source?: string | null;
	/**
	 * A project's config may set it only once the project is trusted.
	 */
	gated: boolean;
}
/**
 * The data of `get_context`: the token breakdown of the lead's last request.
 */
export interface ContextReport {
	agent: string;
	/**
	 * Which of the agent's requests this was, counted from 1.
	 */
	request: number;
	/**
	 * The `provider/model` that answered; `null` until one has.
	 */
	model?: string | null;
	/**
	 * The model's context window; 0 when unknown.
	 */
	window: number;
	/**
	 * The sum of the categories' estimates.
	 */
	estimate: number;
	/**
	 * Input tokens the provider counted, cached ones included.
	 */
	reported?: number | null;
	/**
	 * The sum of the categories' tokens: `reported` when there is one, else `estimate`.
	 */
	tokens: number;
	categories: ContextCategory[];
}
/**
 * One category of a [`ContextReport`].
 */
export interface ContextCategory {
	/**
	 * `system`, `tools`, `messages`, `tool_results` or `images`.
	 */
	kind: string;
	/**
	 * The part, the MCP server or the kind of message; empty for the rest of its kind.
	 */
	name: string;
	/**
	 * The row's label as `/context` shows it.
	 */
	label: string;
	/**
	 * Parts, tools, blocks or images counted here.
	 */
	items: number;
	/**
	 * Tokens by the counter compaction uses.
	 */
	estimate: number;
	/**
	 * The estimate scaled so that the categories add up to what the provider counted.
	 */
	tokens: number;
}
/**
 * The data of `get_cost`.
 */
export interface CostReport {
	/**
	 * The lead's requests and what they used; `usage.cost_usd` is absent when no price is known.
	 */
	requests: number;
	usage: Usage1;
	/**
	 * The lead's cost plus every sub-agent's; absent when no sub-agent has cost anything.
	 */
	total_cost_usd?: number | null;
	/**
	 * What the figure leaves out, when something is (a service tier without prices).
	 */
	note?: string | null;
	/**
	 * The share of every agent's input read from the prompt cache, in percent.
	 */
	cache_hit_rate?: number | null;
	/**
	 * Every agent's requests by model.
	 */
	models: ModelSpend[];
	/**
	 * Requests made outside the conversation, by purpose.
	 */
	side: SideSpend[];
	/**
	 * The requests that kept the prompt cache warm; absent when warming is off.
	 */
	warming?: SideSpend | null;
}
/**
 * One model's requests in a [`CostReport`], as the prompt cache counted them.
 */
export interface ModelSpend {
	model: string;
	requests: number;
	/**
	 * Input tokens that were neither read from the cache nor written to it.
	 */
	input: number;
	cache_read: number;
	cache_write: number;
	/**
	 * The share of the input read from the cache, in percent; absent when there was no input.
	 */
	hit_rate?: number | null;
}
/**
 * Requests made for one purpose outside the conversation (`btw`, `name`, `memory`, ...).
 */
export interface SideSpend {
	purpose: string;
	usage: Usage1;
}
/**
 * The data of `trust_project`.
 */
export interface TrustState {
	/**
	 * The project root the decision is about.
	 */
	root: string;
	/**
	 * Whether the project is trusted in this run.
	 */
	trusted: boolean;
	/**
	 * The decision that is kept for the next start; `null` when there is none.
	 */
	saved?: boolean | null;
	message: string;
}
/**
 * The data of `add_dir`.
 */
export interface DirList {
	/**
	 * Every directory agents may work in.
	 */
	dirs: string[];
	message: string;
}
/**
 * The data of `forget_approvals`.
 */
export interface Forgotten {
	/**
	 * How many rules and approvals were forgotten.
	 */
	count: number;
	message: string;
}
/**
 * The data of `list_tree`.
 */
export interface TreeList {
	/**
	 * The folder, relative to the session's folder; empty for the folder itself.
	 */
	path: string;
	/**
	 * Folders first, then by name, at most 1000.
	 */
	entries: TreeEntry[];
	/**
	 * There were more entries than are listed.
	 */
	truncated: boolean;
}
/**
 * One entry of a [`TreeList`].
 */
export interface TreeEntry {
	name: string;
	kind: TreeKind;
	/**
	 * Bytes; absent for a folder.
	 */
	size?: number | null;
}
/**
 * The data of `read_file`.
 */
export interface FileRange {
	path: string;
	/**
	 * The whole file, in bytes.
	 */
	size: number;
	/**
	 * Where `text` starts and how many bytes it covers; the next range starts at `offset + len`.
	 * A range ends on a character boundary, so `len` can be a few bytes under what was asked.
	 */
	offset: number;
	len: number;
	/**
	 * The range as text; invalid UTF-8 is replaced with U+FFFD and `invalid_utf8` is set. Empty
	 * for a binary file.
	 */
	text: string;
	/**
	 * There is a NUL in the first 8 KB: the file is not text.
	 */
	binary: boolean;
	invalid_utf8: boolean;
	/**
	 * Lines of the whole file, and the SHA-256 of it (lowercase hex); only with the range that
	 * starts at 0.
	 */
	lines?: number | null;
	sha256?: string | null;
}
/**
 * The data of `get_tool_output`.
 */
export interface ToolOutputRange {
	call_id: string;
	/**
	 * The whole text, in bytes.
	 */
	size: number;
	/**
	 * Where `text` starts and how many bytes it covers; the next range starts at `offset + len`.
	 * A range ends on a character boundary, so `len` can be a few bytes under what was asked.
	 */
	offset: number;
	len: number;
	text: string;
}
/**
 * The data of `write_file`.
 */
export interface FileWritten {
	path: string;
	size: number;
	/**
	 * The SHA-256 of what is now in the file (lowercase hex): the base of the next write.
	 */
	sha256: string;
}
/**
 * The data of `find_files`.
 */
export interface FoundFiles {
	/**
	 * Paths relative to the session's folder, `/` separated.
	 */
	files: string[];
	/**
	 * More files matched than are listed.
	 */
	truncated: boolean;
}
/**
 * The data of `search_text`.
 */
export interface TextHits {
	hits: TextHit[];
	/**
	 * The search stopped at `limit` or at the cap on the files looked at.
	 */
	truncated: boolean;
}
/**
 * One match of [`TextHits`].
 */
export interface TextHit {
	path: string;
	/**
	 * 1-based.
	 */
	line: number;
	/**
	 * The line, cut at 300 characters.
	 */
	text: string;
	/**
	 * The match in `text`, in characters: `start` up to `end`.
	 */
	start: number;
	end: number;
}
/**
 * One message found by `search_sessions`.
 */
export interface SessionHit {
	session_id: string;
	/**
	 * The session file, as `list_sessions` gives it.
	 */
	path: string;
	name?: string | null;
	cwd: string;
	/**
	 * The entry of the message, for `get_messages` and `set_leaf`.
	 */
	entry_id: string;
	role: string;
	/**
	 * An excerpt of the message and the match in it, in characters.
	 */
	snippet: string;
	start: number;
	end: number;
	/**
	 * When the session was last written, RFC 3339.
	 */
	updated: string;
}
/**
 * The data of `session_diff`.
 */
export interface SessionChanges {
	/**
	 * Whether the folder is in a git repository.
	 */
	git: boolean;
	/**
	 * Empty when `path` was given.
	 */
	files: ChangedFile[];
	/**
	 * The unified diff of the file `path` names, when it changed.
	 */
	patch?: string | null;
}
/**
 * One file of [`SessionChanges`].
 */
export interface ChangedFile {
	/**
	 * Relative to the session's folder.
	 */
	path: string;
	/**
	 * As `git status` says it: `M`, `A`, `D`, `R`, or `?` for a file git does not track.
	 */
	status: string;
	added: number;
	removed: number;
}
/**
 * The data of `git_status`.
 */
export interface GitStatus {
	/**
	 * The branch, absent when `HEAD` is detached.
	 */
	branch?: string | null;
	detached: boolean;
	/**
	 * Short id of `HEAD`, absent before the first commit.
	 */
	head?: string | null;
	upstream?: string | null;
	ahead: number;
	behind: number;
	files: GitFileStatus[];
	/**
	 * There were more changed files than are listed.
	 */
	truncated?: boolean;
}
/**
 * One file of [`GitStatus`].
 */
export interface GitFileStatus {
	/**
	 * Relative to the session's folder.
	 */
	path: string;
	/**
	 * The letter `git status` shows for the index (`M`, `A`, `D`, `R`, `C`, `T`, `U`) and for the
	 * working tree, or a space. `?` and `?` for an untracked file.
	 */
	index: string;
	worktree: string;
	/**
	 * Both sides changed the file and the merge is not finished.
	 */
	conflicted: boolean;
	/**
	 * Lines changed in the index against `HEAD`.
	 */
	staged_added: number;
	staged_removed: number;
	/**
	 * Lines changed in the working tree against the index; for an untracked file, its lines.
	 */
	added: number;
	removed: number;
}
/**
 * The data of `git_stage`, `git_unstage` and `git_discard`.
 */
export interface GitDone {
	/**
	 * How many files were acted on.
	 */
	paths: number;
}
/**
 * The data of `git_commit`.
 */
export interface GitCommitted {
	/**
	 * Full id of the new commit.
	 */
	hash: string;
	short: string;
}
/**
 * The data of `git_log`.
 */
export interface GitLog {
	commits: GitCommit[];
	/**
	 * There are more commits behind the last one.
	 */
	more: boolean;
}
/**
 * One commit of [`GitLog`] and [`GitCommitDetail`].
 */
export interface GitCommit {
	hash: string;
	short: string;
	parents: string[];
	author: string;
	/**
	 * Author date, ISO 8601.
	 */
	date: string;
	subject: string;
	/**
	 * Branches, tags and `HEAD` pointing at the commit, as `git log --decorate` names them.
	 */
	refs: string[];
}
/**
 * The data of `git_show`.
 */
export interface GitCommitDetail {
	commit: GitCommit;
	/**
	 * The message after its subject.
	 */
	body: string;
	/**
	 * Empty when `path` was given.
	 */
	files: ChangedFile[];
	/**
	 * The unified diff of the file `path` names, when the commit changed it.
	 */
	patch?: string | null;
}
