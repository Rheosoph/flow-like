export interface ILogMetadata {
	app_id: string;
	board_id: string;
	end: number;
	event_id: string;
	event_version?: null | string;
	log_level: number;
	logs?: number | null;
	/** Rows a quiet run counted but did not store; `logs` then counts only what was stored. */
	logs_not_kept?: number | null;
	node_id: string;
	nodes?: Array<Array<number | string>> | null;
	payload: number[];
	run_id: string;
	start: number;
	version: string;
	error_message?: string | null;
	is_remote?: boolean;
	/** Set when a bot, not a person, started the run. */
	actor?: { kind: "bot"; id: string; name?: string | null } | null;
	/** Instance size, memory use and tier decisions of a hosted run. */
	instance?: IRunInstance | null;
	[property: string]: any;
}

export type IRunTierChangeKind =
	| "oom_retry"
	| "learned_up"
	| "step_down"
	| "step_up_slow";

/** A tier change decided after a run. */
export interface IRunTierChange {
	kind: IRunTierChangeKind;
	from: string;
	to: string;
	peak_mb?: number | null;
	/** Number of runs the decision looked at (`step_down`). */
	runs?: number | null;
	retry_run_id?: string | null;
}

/** Where a hosted run executed and how much memory it had and used. */
export interface IRunInstance {
	tier?: string | null;
	memory_mb?: number | null;
	peak_mb?: number | null;
	host?: string | null;
	retry_of?: string | null;
	retried_as?: string | null;
	memory_exhausted?: boolean;
	change?: IRunTierChange | null;
}
