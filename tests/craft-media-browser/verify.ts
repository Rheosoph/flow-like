import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import puppeteer from "puppeteer";
import { editorBaseUrl } from "../../packages/ui/components/storage/editor-runtime";

interface CraftEvent {
	type: string;
	requestId?: string;
	bytes?: ArrayBuffer;
	revision?: number;
	readOnly?: boolean;
	error?: string;
	dirty?: boolean;
}

function assertExplicitAacPriming(bytes: Uint8Array) {
	const data = Buffer.from(bytes);
	type Box = { type: string; payload: number; end: number };
	const children = (start: number, end: number): Box[] => {
		const boxes: Box[] = [];
		let offset = start;
		while (offset < end) {
			assert.ok(offset + 8 <= end, "MP4 box header must fit inside its parent");
			let size = data.readUInt32BE(offset);
			let header = 8;
			if (size === 1) {
				assert.ok(offset + 16 <= end);
				size = Number(data.readBigUInt64BE(offset + 8));
				header = 16;
			} else if (size === 0) size = end - offset;
			assert.ok(
				Number.isSafeInteger(size) && size >= header && offset + size <= end,
				"MP4 box must fit inside its parent",
			);
			boxes.push({
				type: data.toString("ascii", offset + 4, offset + 8),
				payload: offset + header,
				end: offset + size,
			});
			offset += size;
		}
		return boxes;
	};
	const one = (boxes: Box[], type: string) => {
		const found = boxes.filter((box) => box.type === type);
		assert.equal(found.length, 1, `Expected one ${type} box`);
		return found[0];
	};
	const within = (parent: Box) => children(parent.payload, parent.end);
	const moov = one(children(0, data.length), "moov");
	const audio = within(moov)
		.filter((box) => box.type === "trak")
		.map((track) => one(within(track), "mdia"))
		.filter((media) => {
			const handler = one(within(media), "hdlr");
			assert.ok(handler.payload + 12 <= handler.end);
			return (
				data.toString("ascii", handler.payload + 8, handler.payload + 12) ===
				"soun"
			);
		});
	assert.equal(audio.length, 1, "Saved MP4 must contain one audio track");
	const stbl = one(within(one(within(audio[0]), "minf")), "stbl");
	const table = within(stbl);
	const stsd = one(table, "stsd");
	assert.ok(stsd.payload + 8 <= stsd.end);
	one(children(stsd.payload + 8, stsd.end), "mp4a");
	const stsz = one(table, "stsz");
	assert.ok(stsz.payload + 12 <= stsz.end);
	const samples = data.readUInt32BE(stsz.payload + 8);
	assert.ok(samples > 0);
	const sgpd = one(table, "sgpd");
	assert.equal(sgpd.end - sgpd.payload, 18);
	assert.equal(data.readUInt32BE(sgpd.payload), 0x01000000);
	assert.equal(
		data.toString("ascii", sgpd.payload + 4, sgpd.payload + 8),
		"roll",
	);
	assert.equal(data.readUInt32BE(sgpd.payload + 8), 2);
	assert.equal(data.readUInt32BE(sgpd.payload + 12), 1);
	assert.equal(data.readInt16BE(sgpd.payload + 16), -1);
	const sbgp = one(table, "sbgp");
	assert.equal(sbgp.end - sbgp.payload, 20);
	assert.equal(data.readUInt32BE(sbgp.payload), 0);
	assert.equal(
		data.toString("ascii", sbgp.payload + 4, sbgp.payload + 8),
		"roll",
	);
	assert.equal(data.readUInt32BE(sbgp.payload + 8), 1);
	assert.equal(data.readUInt32BE(sbgp.payload + 12), samples);
	assert.equal(data.readUInt32BE(sbgp.payload + 16), 1);
}

declare global {
	interface Window {
		events: CraftEvent[];
		codecProbe?: {
			audioDecodes: number;
			videoLoads: number;
			videoEncodes: number;
			audioEncodes: number;
			audioEncoderFrames: number[][];
			audioPacketDecodes: number;
			calibrationDecodeFailures: number;
			failCalibrationDecode: boolean;
		};
		audioProbe?: {
			contexts: AudioContext[];
			nonSilentBuffers: number;
		};
	}
}

const directory = await mkdtemp(join(tmpdir(), "flow-like-craft-media-"));
const assets = resolve(import.meta.dir, "../../apps/web/public");
const cdnOrigin = new URL(editorBaseUrl("soundcraft")).origin;
function requireEditorPages(ids: readonly string[]) {
	for (const id of ids)
		if (!existsSync(join(assets, "editors", id, "index.html")))
			throw new Error(
				`Missing editor page for ${id}. Run: node packages/ui/editors/build-shells.mjs`,
			);
}
const videoWidth = 320;
const videoHeight = 180;
const runtimes = process.argv.slice(2);
const selected = runtimes.length
	? runtimes
	: ["soundcraft", "filmcraft", "cadcraft"];
const dxf = new TextEncoder().encode(
	"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n10\n21\n10\n31\n0\n0\nENDSEC\n0\nEOF\n",
);
if (selected.includes("soundcraft")) {
	execFileSync("ffmpeg", [
		"-v",
		"error",
		"-f",
		"lavfi",
		"-i",
		"sine=frequency=440:sample_rate=48000",
		"-t",
		"3",
		"-c:a",
		"libmp3lame",
		"-y",
		join(directory, "sample.mp3"),
	]);
}
if (selected.includes("filmcraft")) {
	execFileSync("ffmpeg", [
		"-v",
		"error",
		"-f",
		"lavfi",
		"-i",
		`color=c=blue:s=${videoWidth}x${videoHeight}:r=10`,
		"-f",
		"lavfi",
		"-i",
		"sine=frequency=440:sample_rate=48000",
		"-t",
		"0.3",
		"-c:v",
		"libx264",
		"-pix_fmt",
		"yuv420p",
		"-c:a",
		"aac",
		"-y",
		join(directory, "sample.mp4"),
	]);
}
requireEditorPages(selected);
const server = Bun.serve({
	hostname: "127.0.0.1",
	port: 0,
	async fetch(request) {
		const path = new URL(request.url).pathname;
		if (path === "/")
			return new Response(
				`<!doctype html><html><link rel="icon" href="data:,"><style>html,body,iframe{width:100%;height:100%;margin:0;border:0}</style><script>window.events=[];addEventListener('message',e=>{if(e.origin===location.origin&&e.data.channel==='flow-like-craft')events.push(e.data)});</script><body></body></html>`,
				{ headers: { "Content-Type": "text/html" } },
			);
		const file = Bun.file(join(assets, path));
		return (await file.exists())
			? new Response(file)
			: new Response("Not found", { status: 404 });
	},
});
const browser = await puppeteer.launch({
	headless: true,
	args: [
		"--enable-unsafe-swiftshader",
		"--autoplay-policy=document-user-activation-required",
	],
	...(process.env.CHROME_PATH
		? { executablePath: process.env.CHROME_PATH }
		: {}),
});
let failed = false;
try {
	for (const runtime of selected) {
		const page = await browser.newPage();
		if (runtime === "soundcraft" || runtime === "filmcraft") {
			await page.evaluateOnNewDocument(() => {
				const probe = {
					audioDecodes: 0,
					videoLoads: 0,
					videoEncodes: 0,
					audioEncodes: 0,
					audioEncoderFrames: [] as number[][],
					audioPacketDecodes: 0,
					calibrationDecodeFailures: 0,
					failCalibrationDecode: false,
				};
				window.codecProbe = probe;
				const decode = BaseAudioContext.prototype.decodeAudioData;
				BaseAudioContext.prototype.decodeAudioData = function (...args) {
					probe.audioDecodes++;
					if (probe.failCalibrationDecode) {
						probe.calibrationDecodeFailures++;
						return Promise.reject(
							new DOMException("Decoding failed", "EncodingError"),
						);
					}
					return decode.apply(this, args);
				};
				const load = HTMLMediaElement.prototype.load;
				HTMLMediaElement.prototype.load = function () {
					if (this instanceof HTMLVideoElement) probe.videoLoads++;
					return load.call(this);
				};
				if (typeof VideoEncoder !== "undefined") {
					const encode = VideoEncoder.prototype.encode;
					VideoEncoder.prototype.encode = function (...args) {
						probe.videoEncodes++;
						return encode.apply(this, args);
					};
				}
				if (typeof AudioEncoder !== "undefined") {
					const encode = AudioEncoder.prototype.encode;
					const inputs = new WeakMap<AudioEncoder, number[]>();
					AudioEncoder.prototype.encode = function (...args) {
						probe.audioEncodes++;
						let frames = inputs.get(this);
						if (!frames) {
							frames = [];
							inputs.set(this, frames);
							probe.audioEncoderFrames.push(frames);
						}
						frames.push(args[0].numberOfFrames);
						return encode.apply(this, args);
					};
				}
				if (typeof AudioDecoder !== "undefined") {
					const decode = AudioDecoder.prototype.decode;
					AudioDecoder.prototype.decode = function (...args) {
						probe.audioPacketDecodes++;
						return decode.apply(this, args);
					};
				}
			});
		}
		if (runtime === "soundcraft") {
			await page.evaluateOnNewDocument(() => {
				const probe = { contexts: [] as AudioContext[], nonSilentBuffers: 0 };
				window.audioProbe = probe;
				const OriginalContext = window.AudioContext;
				window.AudioContext = class extends OriginalContext {
					constructor(options?: AudioContextOptions) {
						super(options);
						probe.contexts.push(this);
					}
				};
				const originalStart = AudioBufferSourceNode.prototype.start;
				AudioBufferSourceNode.prototype.start = function (...args) {
					if (
						this.buffer
							?.getChannelData(0)
							.some((sample) => Math.abs(sample) > 0.001)
					)
						probe.nonSilentBuffers++;
					return originalStart.apply(this, args);
				};
			});
		}
		await page.setViewport({ width: 1280, height: 900 });
		const errors: string[] = [];
		page.on("pageerror", (error) => errors.push(String(error)));
		page.on("console", (message) => {
			if (message.type() === "error") console.error(runtime, message.text());
		});
		await page.setRequestInterception(true);
		page.on("request", (request) => {
			if (
				request.url().startsWith(server.url.origin) ||
				request.url().startsWith(cdnOrigin) ||
				/^(blob|data):/.test(request.url())
			)
				void request.continue();
			else {
				errors.push(`External request: ${request.url()}`);
				void request.abort();
			}
		});
		await page.goto(server.url.origin);
		await page.evaluate((runtime) => {
			const iframe = document.createElement("iframe");
			iframe.src = `/editors/${runtime}/index.html?session=smoke`;
			document.body.append(iframe);
		}, runtime);
		const waitEvent = async (type: string, requestId?: string) => {
			console.log(
				`${runtime}: waiting for ${type}${requestId ? ` (${requestId})` : ""}`,
			);
			await page.waitForFunction(
				(type, requestId) =>
					window.events.some(
						(e) =>
							(e.type === type && (!requestId || e.requestId === requestId)) ||
							(e.type === "error" &&
								type !== "error" &&
								(!e.requestId || e.requestId === requestId)),
					),
				{ timeout: 180_000 },
				type,
				requestId,
			);
			return page.evaluate(
				(type, requestId) => {
					const event = window.events.find(
						(e) =>
							(e.type === type && (!requestId || e.requestId === requestId)) ||
							(e.type === "error" &&
								type !== "error" &&
								(!e.requestId || e.requestId === requestId)),
					);
					if (event?.type === "error" && type !== "error")
						throw new Error(event.error);
					if (!event) throw new Error(`Missing ${type} event`);
					return {
						...event,
						bytes: event.bytes
							? Array.from(new Uint8Array(event.bytes))
							: undefined,
					};
				},
				type,
				requestId,
			);
		};
		const send = (data: Record<string, unknown>) =>
			page.evaluate(
				(data) =>
					document
						.querySelector("iframe")
						?.contentWindow?.postMessage(
							{ ...data, channel: "flow-like-craft", session: "smoke" },
							location.origin,
						),
				data,
			);
		const settle = () =>
			page.evaluate(
				() =>
					new Promise<void>((resolve) =>
						requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
					),
			);
		const closeAudio = async () => {
			if (runtime !== "soundcraft") return;
			const frame = await (await page.$("iframe"))?.contentFrame();
			await frame?.evaluate(async () => {
				await Promise.all(
					(window.audioProbe?.contexts ?? [])
						.filter((context) => context.state !== "closed")
						.map((context) => context.close()),
				);
			});
		};
		try {
			await waitEvent("ready");
			const bytes =
				runtime === "soundcraft"
					? new Uint8Array(await readFile(join(directory, "sample.mp3")))
					: runtime === "cadcraft"
						? dxf
						: new Uint8Array(await readFile(join(directory, "sample.mp4")));
			const format =
				runtime === "soundcraft"
					? "wav"
					: runtime === "cadcraft"
						? "dxf"
						: "mp4";
			await page.evaluate(
				({ bytes, format }) =>
					document.querySelector("iframe")?.contentWindow?.postMessage(
						{
							channel: "flow-like-craft",
							session: "smoke",
							type: "open",
							name: `sample.${format}`,
							bytes: Uint8Array.from(bytes).buffer,
							readOnly: true,
						},
						location.origin,
					),
				{
					bytes: [...bytes],
					format: runtime === "soundcraft" ? "mp3" : format,
				},
			);
			const opened = await waitEvent("opened");
			assert.equal(opened.readOnly, true);
			await send({ type: "export", requestId: "readonly", format });
			assert.match(
				(await waitEvent("error", "readonly")).error ?? "",
				/editing/i,
			);
			await send({ type: "set-read-only", readOnly: false });
			await settle();
			{
				const iframe = await page.$("iframe");
				assert.ok(iframe);
				const frame = await iframe.contentFrame();
				assert.ok(frame);
				await frame.evaluate(() => document.querySelector("canvas")?.focus());
				const modifier = await page.evaluate(() =>
					navigator.platform.includes("Mac") ? "Meta" : "Control",
				);
				if (runtime === "soundcraft") {
					assert.equal(
						await frame.evaluate(async () => {
							const context = window.audioProbe?.contexts[0];
							// DevTools evaluation can grant activation. Restore the state a
							// fresh browser gives audio created before a user's first click.
							await context?.suspend();
							return context?.state;
						}),
						"suspended",
						"the audio context starts suspended before clicking Play",
					);
					// The pinned canvas toolbar uses fixed-width transport buttons.
					await page.mouse.click(1189, 47);
					await frame.waitForFunction(
						() =>
							window.audioProbe?.contexts.some(
								(context) =>
									context.state === "running" && context.currentTime > 0.2,
							) && (window.audioProbe?.nonSilentBuffers ?? 0) > 2,
						{ timeout: 10_000 },
					);
					await page.keyboard.press("Space");
					await settle();
					console.log(
						"soundcraft: clicking Play resumes the audio clock and outputs decoded MP3 samples",
					);
				}
				if (runtime === "cadcraft") {
					for (const input of ["circle", "2,2", "1"]) {
						await page.keyboard.type(input);
						await page.keyboard.press("Enter");
						await settle();
					}
				} else {
					if (runtime === "soundcraft") {
						await page.keyboard.down(modifier);
						await page.keyboard.press("KeyA");
						await page.keyboard.up(modifier);
					} else await page.keyboard.press("ArrowRight");
					await settle();
					await page.keyboard.down(modifier);
					await page.keyboard.press(runtime === "soundcraft" ? "KeyD" : "KeyK");
					await page.keyboard.up(modifier);
				}
				if (runtime === "filmcraft") {
					// Mark the current frame and extract it from the edited timeline.
					for (const key of ["KeyI", "KeyO", "Quote"]) {
						await page.keyboard.press(key);
						await settle();
					}
				}
				await settle();
				assert.equal((await waitEvent("dirty")).dirty, true);
			}
			if (runtime === "filmcraft") {
				const frame = await (await page.$("iframe"))?.contentFrame();
				assert.ok(frame);
				const originalSupport = await frame.evaluateHandle(
					() => VideoEncoder.isConfigSupported,
				);
				try {
					await frame.evaluate(() => {
						VideoEncoder.isConfigSupported = async (config) => ({
							config,
							supported: false,
						});
					});
					await send({ type: "export", requestId: "unsupported", format });
					assert.match(
						(await waitEvent("error", "unsupported")).error ?? "",
						/codec|browser|H\.?264|support/i,
					);
					assert.equal(
						await page.evaluate(() =>
							window.events.some(
								(event) => event.type === "dirty" && event.dirty === false,
							),
						),
						false,
						"Unsupported encoding must preserve unsaved changes",
					);
				} finally {
					await frame.evaluate((original) => {
						VideoEncoder.isConfigSupported = original;
					}, originalSupport);
					await originalSupport.dispose();
				}
				await frame.evaluate(() => {
					if (window.codecProbe) window.codecProbe.failCalibrationDecode = true;
				});
			}
			await send({ type: "export", requestId: "save", format });
			const exported = await waitEvent("exported", "save");
			assert.ok(exported.bytes);
			let output = Uint8Array.from(exported.bytes);
			assert.ok(output.length > 44);
			await send({ type: "saved", revision: (exported.revision ?? 0) + 1 });
			await settle();
			assert.equal(
				await page.evaluate(() =>
					window.events.some(
						(event) => event.type === "dirty" && event.dirty === false,
					),
				),
				false,
				"exporting and stale upload acknowledgements keep changes dirty",
			);
			await send({ type: "saved", revision: exported.revision });
			await page.waitForFunction(() =>
				window.events.some(
					(event) => event.type === "dirty" && event.dirty === false,
				),
			);
			if (runtime === "cadcraft") {
				assert.match(new TextDecoder().decode(output), /CIRCLE/);
				await send({ type: "export", requestId: "dwg", format: "dwg" });
				assert.match(
					(await waitEvent("error", "dwg")).error ?? "",
					/DWG|desktop|native/i,
				);
			} else
				assert.equal(
					new TextDecoder().decode(
						output.subarray(
							runtime === "soundcraft" ? 0 : 4,
							runtime === "soundcraft" ? 4 : 8,
						),
					),
					runtime === "soundcraft" ? "RIFF" : "ftyp",
				);
			if (runtime === "soundcraft") {
				const outputPath = join(directory, "exported.wav");
				await writeFile(outputPath, output);
				const probe = JSON.parse(
					execFileSync(
						"ffprobe",
						["-v", "error", "-show_streams", "-of", "json", outputPath],
						{ encoding: "utf8" },
					),
				);
				const audio = probe.streams.find(
					(stream: { codec_type: string }) => stream.codec_type === "audio",
				);
				assert.match(audio?.codec_name ?? "", /^pcm_/);
				assert.ok(
					Number(audio?.duration) > 5.9 && Number(audio.duration) < 6.1,
					"Saved audio must contain the original and duplicated three-second clip",
				);
				const pcm = execFileSync(
					"ffmpeg",
					[
						"-v",
						"error",
						"-i",
						outputPath,
						"-f",
						"f32le",
						"-ac",
						"1",
						"pipe:1",
					],
					{ maxBuffer: 4 * 1024 * 1024 },
				);
				for (const half of [
					pcm.subarray(0, pcm.length / 2),
					pcm.subarray(pcm.length / 2),
				]) {
					let energy = 0;
					for (let offset = 0; offset < half.length; offset += 4)
						energy += half.readFloatLE(offset) ** 2;
					assert.ok(
						Math.sqrt(energy / (half.length / 4)) > 0.01,
						"Both saved clips must contain audible samples",
					);
				}
			}
			if (runtime === "filmcraft") {
				assertExplicitAacPriming(output);
				const outputPath = join(directory, "exported.mp4");
				await writeFile(outputPath, output);
				const probe = JSON.parse(
					execFileSync(
						"ffprobe",
						["-v", "error", "-show_streams", "-of", "json", outputPath],
						{ encoding: "utf8" },
					),
				);
				assert.ok(
					probe.streams.some(
						(stream: { codec_name: string; width: number }) =>
							stream.codec_name === "h264" && stream.width === videoWidth,
					),
				);
				assert.ok(
					probe.streams.some(
						(stream: { codec_name: string }) => stream.codec_name === "aac",
					),
				);
				const video = probe.streams.find(
					(stream: { codec_type: string }) => stream.codec_type === "video",
				);
				assert.ok(
					Number(video?.duration) > 0 && Number(video.duration) < 0.3,
					"The encoded video must reflect the extracted timeline frame",
				);
				const pixels = execFileSync("ffmpeg", [
					"-v",
					"error",
					"-i",
					outputPath,
					"-f",
					"rawvideo",
					"-pix_fmt",
					"rgb24",
					"pipe:1",
				]);
				const expectedPixels =
					videoWidth * videoHeight * Math.round(Number(video.duration) * 10);
				assert.equal(pixels.length, expectedPixels * 3);
				let blue = 0;
				for (let offset = 0; offset < pixels.length; offset += 3)
					if (
						pixels[offset] < 30 &&
						pixels[offset + 1] < 30 &&
						pixels[offset + 2] > 220
					)
						blue++;
				assert.ok(
					blue > expectedPixels * 0.95,
					"Saved video must contain the decoded source image",
				);
				const pcm = execFileSync("ffmpeg", [
					"-v",
					"error",
					"-i",
					outputPath,
					"-vn",
					"-f",
					"f32le",
					"-ac",
					"1",
					"pipe:1",
				]);
				let energy = 0;
				for (let offset = 0; offset < pcm.length; offset += 4)
					energy += pcm.readFloatLE(offset) ** 2;
				assert.ok(
					Math.sqrt(energy / (pcm.length / 4)) > 0.01,
					"Saved video must retain audible source audio",
				);
				let initialEnergy = 0;
				for (let sample = 0; sample < 480; sample++)
					initialEnergy += pcm.readFloatLE(sample * 4) ** 2;
				assert.ok(
					Math.sqrt(initialEnergy / 480) > 0.01,
					"Saved audio must begin with the video, without encoder priming silence",
				);
				const intendedSamples = Math.round(Number(video.duration) * 48000);
				let finalEnergy = 0;
				for (
					let sample = intendedSamples - 480;
					sample < intendedSamples;
					sample++
				)
					finalEnergy += pcm.readFloatLE(sample * 4) ** 2;
				assert.ok(
					Math.sqrt(finalEnergy / 480) > 0.01,
					"Correcting encoder delay must preserve the final edited audio samples",
				);

				const frame = await (await page.$("iframe"))?.contentFrame();
				assert.ok(frame);
				await frame.evaluate(() => document.querySelector("canvas")?.focus());
				await page.keyboard.press("Home");
				await settle();
				await page.keyboard.press("ArrowRight");
				await settle();
				const modifier = await page.evaluate(() =>
					navigator.platform.includes("Mac") ? "Meta" : "Control",
				);
				await page.keyboard.down(modifier);
				await page.keyboard.down("Alt");
				await page.keyboard.press("KeyC");
				await page.keyboard.up("Alt");
				await page.keyboard.up(modifier);
				await settle();
				await send({ type: "export", requestId: "subtitles", format });
				const subtitled = await waitEvent("exported", "subtitles");
				assert.ok(subtitled.bytes);
				assert.ok(
					(subtitled.revision ?? 0) > (exported.revision ?? 0),
					"Adding a subtitle must change the exported revision",
				);
				const subtitledPath = join(directory, "subtitled.mp4");
				await writeFile(subtitledPath, Uint8Array.from(subtitled.bytes));
				const subtitlePixels = execFileSync(
					"ffmpeg",
					[
						"-v",
						"error",
						"-i",
						subtitledPath,
						"-an",
						"-f",
						"rawvideo",
						"-pix_fmt",
						"rgb24",
						"pipe:1",
					],
					{ maxBuffer: videoWidth * videoHeight * 3 * 40 },
				);
				const frameBytes = videoWidth * videoHeight * 3;
				assert.equal(
					subtitlePixels.length,
					frameBytes * 31,
					"The default three-second subtitle starts at 0.1 seconds",
				);
				const brightPixels = (
					index: number,
					firstRow: number,
					lastRow: number,
				) => {
					let count = 0;
					for (let y = firstRow; y < lastRow; y++) {
						for (let x = 0; x < videoWidth; x++) {
							const offset = index * frameBytes + (y * videoWidth + x) * 3;
							if (
								subtitlePixels[offset] > 180 &&
								subtitlePixels[offset + 1] > 180 &&
								subtitlePixels[offset + 2] > 180
							)
								count++;
						}
					}
					return count;
				};
				assert.equal(
					brightPixels(0, 0, videoHeight),
					0,
					"Subtitle text must not appear before its start time",
				);
				for (const index of [1, 30]) {
					assert.ok(
						brightPixels(index, (videoHeight * 2) / 3, videoHeight) > 50,
						"Saved MP4 must contain subtitle text throughout its duration",
					);
					assert.equal(
						brightPixels(index, 0, videoHeight / 2),
						0,
						"Subtitle text must retain its bottom-of-frame placement",
					);
				}
				console.log(
					"filmcraft: saved MP4 burns subtitle pixels at their timeline times",
				);
				output = Uint8Array.from(subtitled.bytes);
				assertExplicitAacPriming(output);
			}
			if (runtime === "soundcraft" || runtime === "filmcraft") {
				const frame = await (await page.$("iframe"))?.contentFrame();
				assert.ok(frame);
				const codecs = await frame.evaluate(() => window.codecProbe);
				assert.ok(codecs && codecs.audioDecodes > 0);
				if (runtime === "filmcraft") {
					assert.ok(codecs.videoLoads > 0);
					assert.ok(codecs.videoEncodes > 0 && codecs.audioEncodes > 0);
					assert.ok(codecs.calibrationDecodeFailures > 0);
					assert.ok(
						codecs.audioPacketDecodes > 0,
						"AAC packet decoding must recover when MP4 calibration decoding fails",
					);
					for (const frames of codecs.audioEncoderFrames) {
						assert.ok(
							frames.slice(0, -1).every((count) => count % 1024 === 0),
							"AAC inputs must stay on 1024-sample boundaries until the final tail",
						);
					}
					assert.ok(
						codecs.audioEncoderFrames.some(
							(frames) => (frames.at(-1) ?? 0) % 1024 !== 0,
						),
						"The final audio tail must retain the exact edited sample count",
					);
				}
			}
			await closeAudio();
			await page.goto(server.url.origin);
			await page.evaluate((runtime) => {
				const iframe = document.createElement("iframe");
				iframe.src = `/editors/${runtime}/index.html?session=smoke`;
				document.body.append(iframe);
			}, runtime);
			await waitEvent("ready");
			await page.evaluate(
				({ bytes, format }) =>
					document.querySelector("iframe")?.contentWindow?.postMessage(
						{
							channel: "flow-like-craft",
							session: "smoke",
							type: "open",
							name: `exported.${format}`,
							readOnly: true,
							bytes: Uint8Array.from(bytes).buffer,
						},
						location.origin,
					),
				{ bytes: [...output], format },
			);
			assert.equal((await waitEvent("opened")).readOnly, true);
			if (runtime === "soundcraft") {
				const frame = await (await page.$("iframe"))?.contentFrame();
				assert.equal(
					await frame?.evaluate(() => window.codecProbe?.audioDecodes),
					0,
					"Saved PCM WAV reopens without a compressed-audio decoder",
				);
			}
			assert.deepEqual(errors, []);
			console.log(
				`${runtime}: ready, readonly open, readonly save rejected, edit enabled, ${output.length} byte ${format} export, saved acknowledgement, reopen`,
			);
		} catch (error) {
			failed = true;
			if (runtime === "soundcraft") {
				const frame = await (await page.$("iframe"))?.contentFrame();
				console.error(
					"Playback probe:",
					await frame?.evaluate(() => ({
						contexts: window.audioProbe?.contexts.map((context) => ({
							state: context.state,
							currentTime: context.currentTime,
						})),
						nonSilentBuffers: window.audioProbe?.nonSilentBuffers,
					})),
				);
			}
			console.error(
				runtime,
				await page.evaluate(() =>
					window.events.map(({ bytes, ...event }) => event),
				),
			);
			await page.screenshot({
				path: join(directory, `${runtime}-failure.png`),
			});
			console.error(`Browser failure artifacts: ${directory}`);
			throw error;
		} finally {
			await closeAudio();
			await page.close();
		}
	}
} finally {
	await browser.close();
	server.stop(true);
	if (!failed) await rm(directory, { recursive: true, force: true });
}
