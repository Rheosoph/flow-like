import { type LayoutJob, runLayoutJob } from "./layout-job";

self.onmessage = (event: MessageEvent<{ id: number; job: LayoutJob }>) => {
	const { id, job } = event.data;
	try {
		self.postMessage({ id, ok: true, commands: runLayoutJob(job) });
	} catch (error) {
		self.postMessage({
			id,
			ok: false,
			error: error instanceof Error ? error.message : String(error),
		});
	}
};
