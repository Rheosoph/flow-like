import type { IGenericCommand } from "../schema/flow/board/commands/generic-command";
import { type LayoutJob, runLayoutJob, slimBoardForLayout } from "./layout-job";

interface Pending {
	resolve: (commands: IGenericCommand[]) => void;
	reject: (error: Error) => void;
}

let worker: Worker | null | undefined;
let sequence = 0;
const pending = new Map<number, Pending>();

function failAll(reason: string) {
	for (const request of pending.values()) request.reject(new Error(reason));
	pending.clear();
}

function layoutWorker(): Worker | null {
	if (worker !== undefined) return worker;
	if (typeof Worker === "undefined") {
		worker = null;
		return worker;
	}
	try {
		worker = new Worker(new URL("./layout.worker.ts", import.meta.url), {
			type: "module",
		});
		worker.onmessage = (
			event: MessageEvent<{
				id: number;
				ok: boolean;
				commands?: IGenericCommand[];
				error?: string;
			}>,
		) => {
			const { id, ok, commands, error } = event.data;
			const request = pending.get(id);
			if (!request) return;
			pending.delete(id);
			if (ok && commands) request.resolve(commands);
			else request.reject(new Error(error ?? "Auto Layout worker failed"));
		};
		worker.onerror = (event) => {
			console.warn(
				"[auto-layout] Layout worker crashed; later layouts run on the main thread.",
				event,
			);
			failAll("Auto Layout worker crashed");
			worker?.terminate();
			worker = null;
		};
	} catch (error) {
		console.warn(
			"[auto-layout] Could not start the layout worker; running on the main thread.",
			error,
		);
		worker = null;
	}
	return worker;
}

/**
 * Plans a layout in a worker so a large board never freezes the window. Only the slice of the board
 * the layout reads is copied across. Without workers (SSR, tests, a crashed worker) the same planner
 * runs in this thread.
 */
export function planLayoutOffThread(
	job: LayoutJob,
): Promise<IGenericCommand[]> {
	const slimJob: LayoutJob = { ...job, board: slimBoardForLayout(job.board) };
	const active = layoutWorker();
	if (!active) {
		try {
			return Promise.resolve(runLayoutJob(slimJob));
		} catch (error) {
			return Promise.reject(error);
		}
	}
	return new Promise<IGenericCommand[]>((resolve, reject) => {
		const id = ++sequence;
		pending.set(id, { resolve, reject });
		try {
			active.postMessage({ id, job: slimJob });
		} catch (error) {
			pending.delete(id);
			reject(error instanceof Error ? error : new Error(String(error)));
		}
	});
}
