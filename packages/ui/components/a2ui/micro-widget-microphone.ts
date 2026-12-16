import {
	type AudioRequestPayload,
	type FlwEnvelope,
	MAX_WIDGET_AUDIO_BYTES,
	type MicrophoneResultPayload,
	clampWidgetAudioDuration,
} from "@flow-like/widget-sdk";

const AUDIO_BITS_PER_SECOND = 64_000;
function stopTracks(stream: MediaStream | undefined) {
	for (const track of stream?.getTracks() ?? []) track.stop();
}
export function createMicroWidgetMicrophone(options: {
	enabled: () => boolean;
	result: (payload: MicrophoneResultPayload, transfer?: Transferable[]) => void;
	recording: (active: boolean) => void;
	beforeCapture?: () => void;
	getUserMedia?: () => Promise<MediaStream>;
	createRecorder?: (stream: MediaStream) => MediaRecorder;
}) {
	let disposed = false;
	let generation = 0;
	type Capture = {
		requestId: string;
		stream?: MediaStream;
		recorder?: MediaRecorder;
		timer?: ReturnType<typeof setTimeout>;
		cancelled: boolean;
	};
	let active: Capture | undefined;
	const fail = (requestId: string) =>
		options.result({
			requestId,
			ok: false,
			error: "Microphone capture unavailable",
		});
	function cancel(report = false) {
		generation++;
		const previous = active;
		active = undefined;
		if (!previous) return;
		previous.cancelled = true;
		clearTimeout(previous.timer);
		if (previous.recorder?.state === "recording") previous.recorder.stop();
		stopTracks(previous.stream);
		options.recording(false);
		if (report && !disposed) fail(previous.requestId);
	}
	async function start(payload: AudioRequestPayload) {
		if (
			disposed ||
			!options.enabled() ||
			active ||
			!Number.isFinite(payload.maxDurationMs)
		) {
			fail(payload.requestId);
			return;
		}
		const owner = ++generation;
		const capture = {
			requestId: payload.requestId,
			cancelled: false,
		} as Capture;
		active = capture;
		try {
			options.beforeCapture?.();
			const stream = await (options.getUserMedia?.() ??
				navigator.mediaDevices.getUserMedia({ audio: true }));
			if (disposed || owner !== generation || capture.cancelled) {
				stopTracks(stream);
				return;
			}
			capture.stream = stream;
			const recorder =
				options.createRecorder?.(stream) ??
				new MediaRecorder(stream, {
					audioBitsPerSecond: AUDIO_BITS_PER_SECOND,
				});
			capture.recorder = recorder;
			const chunks: Blob[] = [];
			let bytes = 0;
			let full = false;
			recorder.ondataavailable = (event) => {
				if (capture.cancelled || full) return;
				if (bytes + event.data.size > MAX_WIDGET_AUDIO_BYTES) {
					full = true;
					if (recorder.state === "recording") recorder.stop();
					return;
				}
				bytes += event.data.size;
				chunks.push(event.data);
			};
			recorder.onerror = () => cancel(true);
			recorder.onstop = () => {
				clearTimeout(capture.timer);
				stopTracks(stream);
				if (active === capture) active = undefined;
				options.recording(false);
				if (disposed || capture.cancelled || owner !== generation) return;
				void new Blob(chunks, { type: recorder.mimeType })
					.arrayBuffer()
					.then((buffer) => {
						if (disposed || owner !== generation) return;
						options.result(
							{
								requestId: payload.requestId,
								ok: true,
								bytes: buffer,
								mimeType: recorder.mimeType || "audio/webm",
								status: 200,
							},
							[buffer],
						);
					})
					.catch(() => {
						if (!disposed && owner === generation) fail(payload.requestId);
					});
			};
			recorder.start(250);
			options.recording(true);
			capture.timer = setTimeout(() => {
				if (recorder.state === "recording") recorder.stop();
			}, clampWidgetAudioDuration(payload.maxDurationMs));
		} catch {
			if (owner === generation) cancel(true);
		}
	}
	return {
		handle(envelope: FlwEnvelope) {
			const payload = envelope.payload as AudioRequestPayload;
			if (
				!payload ||
				typeof payload.requestId !== "string" ||
				!/^[a-zA-Z0-9_-]{1,128}$/.test(payload.requestId)
			)
				return;
			if (envelope.type === "microphone:request") void start(payload);
			else if (
				envelope.type === "microphone:cancel" &&
				active?.requestId === payload.requestId
			)
				cancel();
			else if (
				envelope.type === "microphone:stop" &&
				active?.requestId === payload.requestId
			) {
				if (active.recorder?.state === "recording") active.recorder.stop();
				// A hold can end while the permission prompt is still pending.
				// Discard that request so a late stream never starts recording.
				else if (!active.recorder) cancel(true);
			}
		},
		stop() {
			if (active?.recorder?.state === "recording") active.recorder.stop();
			else cancel(true);
		},
		revoke() {
			cancel(true);
		},
		dispose() {
			disposed = true;
			cancel();
		},
	};
}
