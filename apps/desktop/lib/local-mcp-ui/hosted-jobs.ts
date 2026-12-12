import { useSyncExternalStore } from "react";

/**
 * Work for the local MCP server that needs React: the device workspace and the deploy and setup
 * hooks exist only inside a mounted provider. A handler queues a job here and awaits it;
 * `LocalMcpHost` renders one component per open job, which settles it.
 */
export interface HostedJob {
	readonly id: string;
	readonly kind: string;
	readonly input: unknown;
	readonly signal: AbortSignal;
	resolve(value: unknown): void;
	reject(error: Error): void;
}

let jobs: readonly HostedJob[] = [];
const listeners = new Set<() => void>();

function publish(next: readonly HostedJob[]) {
	jobs = next;
	for (const listener of [...listeners]) listener();
}

function remove(id: string) {
	if (jobs.some((job) => job.id === id))
		publish(jobs.filter((job) => job.id !== id));
}

export function runHostedJob<T>(
	kind: string,
	input: unknown,
	signal: AbortSignal,
): Promise<T> {
	signal.throwIfAborted();
	return new Promise<T>((resolve, reject) => {
		const id = globalThis.crypto.randomUUID();
		let settled = false;
		const settle = (finish: () => void) => {
			if (settled) return;
			settled = true;
			signal.removeEventListener("abort", onAbort);
			remove(id);
			finish();
		};
		const onAbort = () =>
			settle(() =>
				reject(
					new Error(
						"The Flow-Like window did not finish in time. The step may still complete there; check its state before retrying.",
					),
				),
			);
		signal.addEventListener("abort", onAbort, { once: true });
		publish([
			...jobs,
			{
				id,
				kind,
				input,
				signal,
				resolve: (value) => settle(() => resolve(value as T)),
				reject: (error) => settle(() => reject(error)),
			},
		]);
	});
}

/** Fails every open job; used when the window cannot provide what they need (signed out). */
export function rejectHostedJobs(error: Error) {
	for (const job of jobs) job.reject(error);
}

const subscribe = (listener: () => void) => {
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
	};
};
const snapshot = () => jobs;

export function useHostedJobs(): readonly HostedJob[] {
	return useSyncExternalStore(subscribe, snapshot, snapshot);
}
