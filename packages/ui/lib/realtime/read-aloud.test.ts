import { expect, test } from "bun:test";
import {
	type ReadAloudOutput,
	type ReadAloudState,
	createReadAloud,
	readAloudPieces,
} from "./read-aloud";

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (cause: unknown) => void;
	const promise = new Promise<T>((yes, no) => {
		resolve = yes;
		reject = no;
	});
	return { promise, resolve, reject };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function fakeOutput() {
	const queued: { text: string; done: () => void }[] = [];
	let unlocked = 0;
	let stopped = 0;
	const output: ReadAloudOutput = {
		unlock: () => {
			unlocked++;
		},
		async enqueue(blob, signal) {
			const text = await blob.text();
			if (signal.aborted) return { ended: Promise.resolve() };
			const end = deferred<void>();
			queued.push({ text, done: () => end.resolve() });
			return { ended: end.promise };
		},
		stop: () => {
			stopped++;
			for (const item of queued.splice(0)) item.done();
		},
	};
	return {
		output,
		queued,
		counts: () => ({ unlocked, stopped }),
		/** Finishes the oldest piece still playing. */
		finishNext: () => queued.shift()?.done(),
	};
}

function setup() {
	const fake = fakeOutput();
	const reader = createReadAloud(() => fake.output);
	const states: (ReadAloudState | null)[] = [];
	reader.subscribe(() => states.push(reader.getState()));
	const synthesized: string[] = [];
	const synthesize = async (text: string) => {
		synthesized.push(text);
		return new Blob([text]);
	};
	return { fake, reader, states, synthesized, synthesize };
}

const LONG = [
	"Here is the first sentence.",
	"The second one follows with a few more words so the piece grows longer than the opening.",
	"A third sentence keeps going for a while until it needs its own piece of speech.",
	"The fourth sentence adds enough words that the reply cannot fit into two pieces.",
	"A fifth sentence carries the reading past the second piece of speech for sure.",
	"The last sentence closes the reply.",
].join(" ");

test("pieces skip code and links and start with a short sentence", () => {
	const pieces = readAloudPieces(
		"Read [the docs](https://example.com) first.\n\n```ts\nconst x = 1;\n```\nThen continue.",
	);
	expect(pieces.join(" ")).toBe("Read the docs first. Then continue.");
	expect(readAloudPieces(LONG)[0]).toBe("Here is the first sentence.");
	expect(readAloudPieces("```\nonly code\n```")).toEqual([]);
});

test("reads every piece in order and returns to idle", async () => {
	const { fake, reader, states, synthesized, synthesize } = setup();
	const done = reader.start({ key: "m1", owner: "a", text: LONG, synthesize });
	expect(reader.getState()?.phase).toBe("preparing");
	expect(fake.counts().unlocked).toBe(1);
	const pieces = readAloudPieces(LONG);
	for (let index = 0; index < pieces.length; index++) {
		await flush();
		expect(reader.getState()?.phase).toBe("playing");
		fake.finishNext();
	}
	await done;
	expect(synthesized).toEqual(pieces);
	expect(reader.getState()).toBeNull();
	expect(states.map((state) => state?.phase ?? null)).toEqual([
		"preparing",
		"playing",
		null,
	]);
});

test("keeps at most two pieces queued", async () => {
	const { fake, reader, synthesize } = setup();
	expect(readAloudPieces(LONG).length).toBeGreaterThan(2);
	const done = reader.start({ key: "m1", owner: "a", text: LONG, synthesize });
	await flush();
	expect(fake.queued.length).toBe(2);
	fake.finishNext();
	await flush();
	expect(fake.queued.length).toBe(2);
	reader.stop();
	await done;
});

test("starting another message stops the first", async () => {
	const { fake, reader, synthesize } = setup();
	const first = reader.start({ key: "m1", owner: "a", text: LONG, synthesize });
	await flush();
	const second = reader.start({
		key: "m2",
		owner: "a",
		text: "Second reply.",
		synthesize,
	});
	await first;
	expect(reader.getState()?.key).toBe("m2");
	await flush();
	expect(fake.queued.map((item) => item.text)).toEqual(["Second reply."]);
	fake.finishNext();
	await second;
	expect(reader.getState()).toBeNull();
});

test("a chat closing stops only its own reading", async () => {
	const { reader, synthesize } = setup();
	const done = reader.start({ key: "m1", owner: "a", text: LONG, synthesize });
	reader.stop("b");
	expect(reader.getState()?.key).toBe("m1");
	reader.stop("a");
	expect(reader.getState()).toBeNull();
	await done;
});

test("a failed voice rejects and leaves the reader idle", async () => {
	const { fake, reader } = setup();
	const failure = new Error("voice down");
	const done = reader.start({
		key: "m1",
		owner: "a",
		text: LONG,
		synthesize: () => Promise.reject(failure),
	});
	await expect(done).rejects.toBe(failure);
	expect(reader.getState()).toBeNull();
	expect(fake.counts().stopped).toBe(1);
});

test("stopping while the voice still synthesizes swallows its failure", async () => {
	const { reader } = setup();
	const pending = deferred<Blob>();
	const done = reader.start({
		key: "m1",
		owner: "a",
		text: "Short.",
		synthesize: () => pending.promise,
	});
	reader.stop();
	pending.reject(new Error("aborted"));
	await done;
	expect(reader.getState()).toBeNull();
});
