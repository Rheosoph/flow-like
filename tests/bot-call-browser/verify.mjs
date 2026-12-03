import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { mkdir, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import puppeteer from "puppeteer";

const root = fileURLToPath(new URL("../..", import.meta.url));
const port = Number(process.env.BOT_CALL_TEST_PORT ?? 4391);
const origin = `http://127.0.0.1:${port}`;
const output = resolve(
	process.env.BOT_CALL_TEST_OUTPUT ?? `${tmpdir()}/flow-like-bot-call-browser`,
);
await mkdir(output, { recursive: true });
const server = spawn(
	process.execPath,
	[
		"node_modules/vite/bin/vite.js",
		"--config",
		"tests/bot-call-browser/vite.config.ts",
		"--port",
		String(port),
	],
	{
		cwd: root,
		stdio: ["ignore", "pipe", "pipe"],
	},
);
let log = "";
server.stdout.on("data", (data) => {
	log += data;
});
server.stderr.on("data", (data) => {
	log += data;
});
let browser;
const results = [];
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
try {
	const deadline = Date.now() + 20_000;
	while (true) {
		if (server.exitCode !== null) throw new Error(log);
		try {
			if ((await fetch(origin)).ok) break;
		} catch {}
		if (Date.now() > deadline) throw new Error(`Preview did not start: ${log}`);
		await pause(100);
	}
	browser = await puppeteer.launch({
		headless: true,
		executablePath:
			process.env.CHROME_PATH ??
			"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
	});
	const page = await browser.newPage();
	await page.setViewport({ width: 1280, height: 800 });
	page.setDefaultTimeout(20_000);
	const errors = [];
	page.on("pageerror", (error) => errors.push(String(error)));
	const snapshot = () => page.evaluate(() => window.botCallTest.snapshot());
	const transcripts = (state) =>
		state.sent.filter((entry) => entry.kind === "transcript");
	async function start(kind, voice, models = "off") {
		errors.length = 0;
		await page.goto(`${origin}/?kind=${kind}&voice=${voice}&models=${models}`);
		await page.waitForFunction(() => Boolean(window.botCallTest));
		await page.waitForSelector(
			'button[aria-label="Start a call"]:not([disabled])',
		);
		await page.click('button[aria-label="Start a call"]');
		await page.waitForSelector('button[aria-label="Leave call"]');
		if (kind !== "group") {
			// A call with one bot has no switch: the bot listens as soon as the call is up.
			await page.waitForSelector(
				'[data-slot="call-turn"]:not([data-turn="deaf"])',
			);
			await pause(250);
			return;
		}
		await page.waitForSelector(
			'[role="switch"][aria-label="Let bots listen"]:not([disabled])',
		);
		assert.equal(
			await page.$eval('[role="switch"]', (node) =>
				node.getAttribute("aria-checked"),
			),
			"false",
			"group microphone sharing requires consent",
		);
		await page.evaluate(() =>
			window.botCallTest.utterance("Scout, before listening consent"),
		);
		assert.equal((await snapshot()).transcriptions.length, 0);
		await page.click('[role="switch"][aria-label="Let bots listen"]');
		await page.waitForSelector('[role="switch"][aria-checked="true"]');
		// Allow the production AudioWorklet module to attach before the fixture device speaks.
		await pause(250);
	}
	async function say(text) {
		await page.evaluate((value) => window.botCallTest.utterance(value), text);
		await page.waitForFunction(
			(value) =>
				[...document.querySelectorAll('[data-slot="spoken-lines"]')].some(
					(node) => node.textContent.includes(value),
				),
			{},
			text,
		);
	}
	async function reply(text) {
		await page.waitForFunction(
			(value) =>
				[...document.querySelectorAll('[data-testid="bot-reply"]')].some(
					(node) => node.textContent === value,
				),
			{},
			text,
		);
	}
	async function leave() {
		await page.click('button[aria-label="Leave call"]');
		await page.waitForFunction(
			() => !document.querySelector('[data-slot="conversation-call-bar"]'),
		);
		const state = await snapshot();
		assert.ok(
			state.microphones.flat().every((track) => track === "ended"),
			"leaving stops microphone capture",
		);
		assert.ok(
			state.contexts.every((state) => state === "closed"),
			"leaving closes capture/playback contexts",
		);
		assert.deepEqual(errors, []);
		await page.evaluate(() => window.botCallTest.dispose());
		return state;
	}
	async function interruptSecondChunk(interrupt) {
		await page.waitForFunction(() => {
			const state = window.botCallTest.snapshot();
			return (
				state.activePlaybacks === 1 &&
				state.playbackEvents.at(-1)?.kind === "start" &&
				state.playbackEvents.at(-1)?.id === 2
			);
		});
		const before = await snapshot();
		assert.deepEqual(before.playbackEvents.slice(0, 3), [
			{ kind: "start", id: 1 },
			{ kind: "end", id: 1 },
			{ kind: "start", id: 2 },
		]);
		await page.evaluate(() =>
			window.botCallTest.setReplyText("I will follow your correction."),
		);
		await interrupt();
		await page.waitForFunction(
			() =>
				window.botCallTest
					.snapshot()
					.sent.filter((entry) => entry.kind === "transcript").length === 2,
		);
		const after = await snapshot();
		const interrupted = transcripts(after)[1].envelope.body.interrupted;
		assert.equal(
			interrupted?.message_id,
			after.entries.find((entry) => entry.kind === "message").message_id,
			"speech over the second audio chunk interrupts the original reply",
		);
		assert.ok(
			interrupted.heard_chars >= Array.from(before.speech[0].text).length &&
				interrupted.heard_chars < interrupted.spoken_chars,
			"the first chunk was heard and the remainder was interrupted",
		);
		assert.ok(
			!after.playbackEvents.some(
				(event) => event.kind === "start" && event.id === 3,
			),
			"the third prefetched chunk never plays after the interruption",
		);
	}

	await start("group", "default");
	await say("Scout, summarize this conversation");
	await reply("Scout heard: Scout, summarize this conversation");
	await page.waitForFunction(
		() => window.botCallTest.snapshot().playbacks === 1,
	);
	// The bot's own words coming back through the microphone are checked once and dropped.
	await page.evaluate(() =>
		window.botCallTest.utterance(
			"Scout heard: Scout, summarize this conversation",
		),
	);
	let state = await snapshot();
	assert.equal(
		transcripts(state).length,
		1,
		"bot audio must not feed back into the conversation",
	);
	assert.equal(
		state.transcriptions.length,
		2,
		"audio over the bot's voice is transcribed once, to tell an echo from a person",
	);
	assert.ok(
		state.transcriptions[0].wav && state.transcriptions[0].bytes > 20_000,
		"real microphone frames are encoded as WAV",
	);
	assert.equal(state.transcriptions[0].bit_id, "fixture-stt");
	assert.deepEqual(
		state.sent.find((entry) => entry.kind === "transcript").envelope.body
			.mentions,
		["bot_scout"],
	);
	assert.equal(
		state.speech[0].bit_id,
		"fixture-voice",
		"an unpinned bot uses the profile voice",
	);
	assert.equal(state.speech[0].voice, "alloy");
	assert.equal(state.speech[0].format, "mp3");
	assert.ok(
		state.localAudioConnections >= 1,
		"bot speech reaches the local speakers",
	);
	assert.ok(
		state.peakOutput > 0.23,
		"bot speech also reaches the outgoing call audio",
	);
	assert.equal(
		await page.$$eval('[data-testid="bot-reply"]', (nodes) => nodes.length),
		1,
		"only the named group bot responds",
	);
	await say("We can continue discussing the plan");
	await pause(1500);
	state = await snapshot();
	assert.deepEqual(
		state.sent.filter((entry) => entry.kind === "transcript").at(-1).envelope
			.body.mentions,
		[],
	);
	assert.equal(
		state.speech.length,
		1,
		"unaddressed group speech does not wake bots",
	);
	const beforeMute = state.transcriptions.length;
	await page.click('button[aria-label="Mute microphone"]');
	await page.evaluate(() =>
		window.botCallTest.utterance("Scout, muted speech"),
	);
	assert.equal(
		(await snapshot()).transcriptions.length,
		beforeMute,
		"muting pauses transcription",
	);
	await page.click('button[aria-label="Unmute microphone"]');
	await say("Scribe, record the decision");
	await reply("Scribe heard: Scribe, record the decision");
	// The first reply was paused and resumed, so count replies by their own audio, not by starts.
	await page.waitForFunction(() =>
		window.botCallTest
			.snapshot()
			.playbackEvents.some((event) => event.kind === "start" && event.id === 2),
	);
	await pause(1250);
	await page.screenshot({
		path: resolve(output, "group-voice.png"),
		fullPage: true,
	});
	results.push({
		scenario: "group voice, selective wake, mute and resume",
		...(await leave()),
		screenshot: resolve(output, "group-voice.png"),
	});

	await start("direct", "default");
	await say("What should I do next?");
	await reply("Scout heard: What should I do next?");
	await page.waitForFunction(
		() => window.botCallTest.snapshot().playbacks === 1,
	);
	state = await snapshot();
	assert.deepEqual(
		state.sent.find((entry) => entry.kind === "transcript").envelope.body
			.mentions,
		["bot_scout"],
		"direct calls address their sole bot without its name",
	);
	await page.screenshot({
		path: resolve(output, "direct-bot-call.png"),
		fullPage: true,
	});
	results.push({
		scenario: "direct bot call with automatic listening and default voice",
		...(await leave()),
	});

	await start("direct", "default");
	await say("Tell me about tomorrow");
	await reply("Scout heard: Tell me about tomorrow");
	await page.waitForFunction(
		() => window.botCallTest.snapshot().playbacks === 1,
	);
	// A person talking over the bot stops it, and their utterance says how much was heard.
	await page.evaluate(() =>
		window.botCallTest.utterance("Stop, I meant something else"),
	);
	await page.waitForFunction(
		() =>
			window.botCallTest
				.snapshot()
				.sent.filter((entry) => entry.kind === "transcript").length === 2,
	);
	state = await snapshot();
	const cutReply = state.entries.find((entry) => entry.kind === "message");
	const interrupted = transcripts(state)[1].envelope.body.interrupted;
	assert.equal(
		interrupted?.message_id,
		cutReply.message_id,
		"the interrupting utterance names the reply it cut off",
	);
	assert.ok(
		interrupted.heard_chars < interrupted.spoken_chars,
		"the reply stopped before its end",
	);
	results.push({
		scenario: "talking over the bot interrupts it",
		...(await leave()),
	});

	await start("direct", "default");
	const longReply = [
		"The first part of this answer starts playing while the next part is being prepared.",
		"The rest follows in order, so you can keep listening as each short phrase becomes ready. "
			.repeat(5)
			.trim(),
	].join(" ");
	const liveOpening = "Show these words while I am still talking";
	const liveFinal = `${liveOpening}, then include the rest of my sentence`;
	await page.evaluate(
		({ opening, answer }) => {
			window.botCallTest.setReplyText(answer);
			window.botCallTest.beginSpeaking(opening);
		},
		{ opening: liveOpening, answer: longReply },
	);
	await page.waitForFunction(
		(text) =>
			document.querySelector('[data-slot="call-transcript-draft"]')
				?.textContent === text,
		{},
		liveOpening,
	);
	state = await snapshot();
	assert.equal(
		state.speaking,
		true,
		"live transcription appears before speech stops",
	);
	assert.equal(
		state.sent.filter((entry) => entry.kind === "transcript").length,
		0,
	);
	assert.equal(
		state.entries.filter((entry) => entry.kind === "message").length,
		0,
	);
	assert.equal(state.speech.length, 0, "draft speech does not wake a bot");
	const firstPreviewBytes = state.transcriptions.at(-1).bytes;
	await page.evaluate(
		(text) => window.botCallTest.beginSpeaking(text),
		liveFinal,
	);
	await page.waitForFunction(
		(text) =>
			document.querySelector('[data-slot="call-transcript-draft"]')
				?.textContent === text,
		{},
		liveFinal,
	);
	state = await snapshot();
	assert.equal(state.speaking, true);
	assert.ok(
		state.transcriptions.at(-1).bytes > firstPreviewBytes,
		"later drafts transcribe the growing utterance",
	);
	assert.equal(
		state.sent.filter((entry) => entry.kind === "transcript").length,
		0,
	);
	await page.evaluate(() => window.botCallTest.endSpeaking());
	await reply(longReply);
	await page.waitForFunction(
		() => window.botCallTest.snapshot().playbacks === 1,
	);
	state = await snapshot();
	assert.equal(
		state.sent.filter((entry) => entry.kind === "transcript").length,
		1,
		"the finished utterance is persisted once",
	);
	assert.equal(await page.$('[data-slot="call-transcript-draft"]'), null);
	assert.equal(
		state.speech.length,
		2,
		"only the first chunk and one prefetched chunk are prepared during initial playback",
	);
	assert.ok(Array.from(state.speech[0].text).length <= 80);
	assert.ok(Array.from(state.speech[1].text).length <= 240);
	assert.equal(
		state.synthesis[1].completedPlaybacks,
		0,
		"the next chunk is requested before initial playback finishes",
	);
	await page.waitForFunction(
		(text) => {
			const state = window.botCallTest.snapshot();
			return (
				state.speech.map((request) => request.text).join(" ") === text &&
				state.playbackEvents.filter((event) => event.kind === "end").length ===
					state.speech.length
			);
		},
		{},
		longReply,
	);
	state = await snapshot();
	assert.ok(
		state.speech.length >= 3,
		"a long reply is split into several chunks",
	);
	assert.ok(
		state.speech
			.slice(1)
			.every((request) => Array.from(request.text).length <= 240),
	);
	assert.deepEqual(
		state.playbackEvents,
		state.speech.flatMap((_request, index) => [
			{ kind: "start", id: index + 1 },
			{ kind: "end", id: index + 1 },
		]),
		"native playback keeps every chunk in order without overlapping",
	);
	assert.ok(state.transcriptions.every((request) => request.wav));
	await page.screenshot({
		path: resolve(output, "streamed-call.png"),
		fullPage: true,
	});
	results.push({
		scenario: "live transcript before silence and incremental bot speech",
		...(await leave()),
		screenshot: resolve(output, "streamed-call.png"),
	});

	await start("direct", "default");
	await page.evaluate(
		(text) => window.botCallTest.setReplyText(text),
		longReply,
	);
	await say("Explain the full plan");
	await interruptSecondChunk(() =>
		page.evaluate(() =>
			window.botCallTest.utterance("Stop, I meant something else"),
		),
	);
	results.push({
		scenario: "talking over a consecutive audio chunk interrupts the bot",
		...(await leave()),
	});

	await start("direct", "none");
	await say("Answer in text please");
	await reply("Scout heard: Answer in text please");
	await pause(500);
	state = await snapshot();
	assert.equal(state.speech.length, 0);
	assert.equal(state.playbacks, 0);
	results.push({
		scenario: "text reply without a voice model",
		...(await leave()),
	});

	await start("direct", "pinned");
	await say("Use your pinned voice");
	await reply("Scout heard: Use your pinned voice");
	await page.waitForFunction(
		() => window.botCallTest.snapshot().playbacks === 1,
	);
	assert.equal((await snapshot()).speech[0].bit_id, "fixture-voice");
	results.push({ scenario: "pinned bot voice", ...(await leave()) });

	await start("direct", "failure");
	await say("Keep the answer if the voice fails");
	await reply("Scout heard: Keep the answer if the voice fails");
	await page.waitForFunction(() =>
		document.body.textContent.includes("The bot's voice could not play"),
	);
	state = await snapshot();
	assert.equal(state.speech.length, 1);
	assert.equal(state.playbacks, 0);
	results.push({
		scenario: "voice failure preserves text",
		...(await leave()),
	});

	// Recorded speech through the real voice-activity and turn models (macOS `say` makes the clips).
	if (process.platform === "darwin") {
		const recording = async (name, text) => {
			const file = resolve(output, `${name}.wav`);
			await promisify(execFile)("say", [
				"-v",
				process.env.BOT_CALL_TEST_VOICE ?? "Anna",
				"-o",
				file,
				"--data-format=LEI16@16000",
				text,
			]);
			return (await readFile(file)).toString("base64");
		};
		const question = "Wie wird das Wetter morgen in Berlin?";
		const clips = {
			question: await recording("question", question),
			yes: await recording("yes", "Ja."),
			interruption: await recording(
				"interruption",
				"Stopp, ich meine etwas anderes.",
			),
		};
		const latency = [];
		page.on("console", (message) => {
			if (!message.text().startsWith("[call-latency]")) return;
			void message
				.args()[1]
				?.jsonValue()
				.then(
					(line) => latency.push(line),
					() => {},
				);
		});
		await start("direct", "none", "on");
		await page.waitForFunction(() => window.botCallTest.models().speech, {
			timeout: 120_000,
		});
		await page.evaluate(() => window.botCallTest.utterance("a tone"));
		assert.equal(
			(await snapshot()).transcriptions.length,
			0,
			"the voice-activity model ignores sound that is not speech",
		);
		const sentAfter = async (text, clip, count) => {
			await page.evaluate(
				({ text, clip }) => window.botCallTest.speakRecording(text, clip, 2500),
				{ text, clip },
			);
			await page.waitForFunction(
				(expected) =>
					window.botCallTest
						.snapshot()
						.sent.filter((entry) => entry.kind === "transcript").length ===
					expected,
				{},
				count,
			);
		};
		await sentAfter(question, clips.question, 1);
		await sentAfter("Ja.", clips.yes, 2);
		const models = await page.evaluate(() => window.botCallTest.models());
		await pause(500);

		// Every tab uses the same workers, one per model, so a second call adds no model runtime.
		// Counted from Chrome's own target list: Puppeteer keeps listing a worker that ended after a
		// session detached from it.
		const chrome = await browser.target().createCDPSession();
		const liveCallWorkers = async () =>
			(await chrome.send("Target.getTargets")).targetInfos.filter(
				(target) =>
					target.type === "shared_worker" &&
					target.url.includes("call-turn.worker"),
			).length;
		const sharedBefore = await liveCallWorkers();
		assert.ok(
			sharedBefore >= 1 && sharedBefore <= 2,
			`the call models run in shared workers, one per model; found ${sharedBefore}`,
		);
		const second = await browser.newPage();
		await second.goto(`${origin}/?kind=direct&voice=none&models=on`);
		await second.waitForSelector(
			'button[aria-label="Start a call"]:not([disabled])',
		);
		await second.click('button[aria-label="Start a call"]');
		await second.waitForFunction(() => window.botCallTest.models().speech, {
			timeout: 120_000,
		});
		const sharedByTwo = await liveCallWorkers();
		assert.ok(
			sharedByTwo <= 2,
			`a second tab shares the workers; found ${sharedByTwo}`,
		);
		let workerMemoryMb = 0;
		const workerTargets = browser
			.targets()
			.filter(
				(target) =>
					target.type() === "shared_worker" &&
					target.url().includes("call-turn.worker"),
			);
		for (const target of workerTargets) {
			const inspector = await target.createCDPSession();
			const heap = await inspector.send("Runtime.getHeapUsage");
			await inspector.detach();
			workerMemoryMb += Math.round(
				(heap.usedSize + (heap.backingStorageSize ?? 0)) / 1_048_576,
			);
		}
		assert.ok(
			workerMemoryMb < 250,
			`the call models stay small; their workers hold ${workerMemoryMb} MB`,
		);
		// The second tab ends its call and stays open: a tab closed in mid-call cannot say goodbye,
		// and its share of the workers is only released by their inactivity timeout.
		await second.click('button[aria-label="Leave call"]');
		await page.bringToFront();
		await sentAfter(question, clips.question, 3);

		console.log(
			JSON.stringify(
				{ scenario: "recorded speech", models, workerMemoryMb, latency },
				null,
				2,
			),
		);
		const speechState = await leave();
		await start("direct", "default", "on");
		await page.waitForFunction(() => window.botCallTest.models().speech, {
			timeout: 120_000,
		});
		await page.evaluate(
			(text) => window.botCallTest.setReplyText(text),
			longReply,
		);
		await page.evaluate(
			({ text, clip }) => window.botCallTest.speakRecording(text, clip, 0),
			{ text: question, clip: clips.question },
		);
		await interruptSecondChunk(() =>
			page.evaluate(
				(clip) =>
					window.botCallTest.speakRecording(
						"Stopp, ich meine etwas anderes.",
						clip,
						1700,
					),
				clips.interruption,
			),
		);
		results.push({
			scenario: "recorded speech interrupts a consecutive audio chunk with VAD",
			...(await leave()),
		});
		// The page gives the models up 30 s after its last call and the workers end a second later;
		// a worker nobody disconnected from would only go after a minute or two.
		const left = Date.now();
		while ((await liveCallWorkers()) > 0 && Date.now() - left < 55_000) {
			await pause(500);
		}
		assert.equal(
			await liveCallWorkers(),
			0,
			"the models are freed once no call needs them",
		);
		console.log(
			JSON.stringify({ modelsFreedAfterMs: Date.now() - left }, null, 2),
		);
		await second.close();
		results.push({
			scenario: "recorded speech through the voice-activity and turn models",
			...speechState,
		});
	}
	console.log(
		JSON.stringify(
			results.map(
				({
					scenario,
					transcriptions,
					speech,
					playbacks,
					peakOutput,
					screenshot,
				}) => ({
					scenario,
					transcriptions: transcriptions.length,
					voiceReplies: speech.length,
					playbacks,
					peakOutput,
					screenshot,
				}),
			),
			null,
			2,
		),
	);
} catch (error) {
	console.error(log);
	if (browser) {
		for (const page of await browser.pages()) {
			console.error(
				await page
					.evaluate(() => document.body.innerText)
					.catch(() => "page unavailable"),
			);
			console.error(
				await page
					.evaluate(() => window.botCallTest?.snapshot())
					.catch(() => null),
			);
		}
	}
	throw error;
} finally {
	await browser?.close();
	server.kill();
}
// A Chrome helper that outlives the browser keeps its output pipes open and would hold this process.
process.exit(0);
