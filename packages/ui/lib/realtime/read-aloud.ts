import { callSpeechChunks } from "./bot-call-speech";
import { callSpeechText } from "./call-speech-text";

export type ReadAloudPhase = "preparing" | "playing";

export interface ReadAloudState {
	key: string;
	owner: string;
	phase: ReadAloudPhase;
}

/** Plays pieces of speech back to back. */
export interface ReadAloudOutput {
	/** Readies the output inside the click that started reading; browsers refuse to start audio later. */
	unlock(): void;
	/** Queues a piece after the queued ones; `ended` settles once it has played or was stopped. */
	enqueue(blob: Blob, signal: AbortSignal): Promise<{ ended: Promise<void> }>;
	/** Drops everything queued or playing. */
	stop(): void;
}

export interface ReadAloudRequest {
	/** Names the message being read; one message at a time is read. */
	key: string;
	/** The chat that started reading; closing it stops only its own reading. */
	owner: string;
	text: string;
	maxInputCharacters?: number;
	synthesize: (text: string) => Promise<Blob>;
}

/** The pieces a reply is read in: prose only, the first piece short so audio starts early. */
export function readAloudPieces(text: string, maximum?: number): string[] {
	return callSpeechChunks(callSpeechText(text), maximum);
}

export function createReadAloud(output: () => ReadAloudOutput) {
	let state: ReadAloudState | null = null;
	let current: AbortController | null = null;
	const listeners = new Set<() => void>();

	const publish = (next: ReadAloudState | null) => {
		state = next;
		for (const listener of listeners) listener();
	};

	const stop = (owner?: string) => {
		if (!current || (owner !== undefined && state?.owner !== owner)) return;
		current.abort();
		current = null;
		output().stop();
		publish(null);
	};

	const start = async (request: ReadAloudRequest): Promise<void> => {
		stop();
		const pieces = readAloudPieces(request.text, request.maxInputCharacters);
		if (pieces.length === 0) return;
		const audio = output();
		audio.unlock();
		const controller = new AbortController();
		current = controller;
		const { signal } = controller;
		publish({ key: request.key, owner: request.owner, phase: "preparing" });
		const speech: Promise<Blob>[] = [];
		const piece = (index: number) => {
			if (index >= pieces.length) return;
			if (!speech[index]) {
				speech[index] = request.synthesize(pieces[index]);
				speech[index].catch(() => {});
			}
			return speech[index];
		};
		try {
			let previous: Promise<void> = Promise.resolve();
			for (let index = 0; index < pieces.length; index++) {
				const blob = await piece(index);
				piece(index + 1);
				if (signal.aborted || !blob) return;
				const { ended } = await audio.enqueue(blob, signal);
				if (signal.aborted) return;
				if (state?.phase !== "playing")
					publish({ key: request.key, owner: request.owner, phase: "playing" });
				await previous;
				previous = ended;
			}
			await previous;
		} catch (cause) {
			if (!signal.aborted) throw cause;
		} finally {
			if (current === controller) {
				current = null;
				audio.stop();
				publish(null);
			}
		}
	};

	return {
		start,
		stop,
		getState: () => state,
		subscribe(listener: () => void) {
			listeners.add(listener);
			return () => {
				listeners.delete(listener);
			};
		},
	};
}

/** Web Audio plays the pieces gaplessly and stays allowed once the click resumed it. */
export function webAudioOutput(): ReadAloudOutput {
	let context: AudioContext | null = null;
	let at = 0;
	const playing = new Map<AudioBufferSourceNode, () => void>();

	const finish = (source: AudioBufferSourceNode) => {
		const settle = playing.get(source);
		if (!settle) return;
		playing.delete(source);
		source.onended = null;
		source.disconnect();
		settle();
	};

	return {
		unlock() {
			context ??= new AudioContext();
			context.resume().catch(() => {});
		},
		async enqueue(blob, signal) {
			if (!context) throw new Error("Read-aloud audio was not unlocked");
			const audio = context;
			const buffer = await audio.decodeAudioData(await blob.arrayBuffer());
			if (signal.aborted) return { ended: Promise.resolve() };
			const source = audio.createBufferSource();
			source.buffer = buffer;
			source.connect(audio.destination);
			const ended = new Promise<void>((resolve) =>
				playing.set(source, resolve),
			);
			source.onended = () => finish(source);
			const begin = Math.max(audio.currentTime, at);
			at = begin + buffer.duration;
			source.start(begin);
			return { ended };
		},
		stop() {
			at = 0;
			for (const source of [...playing.keys()]) {
				try {
					source.stop();
				} catch {}
				finish(source);
			}
			if (context?.state === "running") context.suspend().catch(() => {});
		},
	};
}

let shared: ReturnType<typeof createReadAloud> | null = null;
let sharedOutput: ReadAloudOutput | null = null;

/** The one reader of this window: starting another message stops the current one. */
export function readAloud() {
	shared ??= createReadAloud(() => {
		sharedOutput ??= webAudioOutput();
		return sharedOutput;
	});
	return shared;
}
