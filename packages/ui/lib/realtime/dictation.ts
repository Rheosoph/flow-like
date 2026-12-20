import type { IAudioState } from "../../state/backend-state/audio-state";
import {
	type SttChoice,
	bytesToBase64,
	encodeWav,
	resample,
} from "./call-listening";

/** Decoding rate every WebView accepts; the samples are resampled to the listening rate after. */
const DECODE_RATE = 48_000;

function downmix(audio: AudioBuffer): Float32Array {
	if (audio.numberOfChannels === 1) return audio.getChannelData(0);
	const mono = new Float32Array(audio.length);
	for (let channel = 0; channel < audio.numberOfChannels; channel++) {
		const samples = audio.getChannelData(channel);
		for (let i = 0; i < mono.length; i++) mono[i] += samples[i];
	}
	for (let i = 0; i < mono.length; i++) mono[i] /= audio.numberOfChannels;
	return mono;
}

/** A recorded clip (WebM, MP4, …) as the 16 kHz mono WAV every speech model takes, local or hosted. */
export async function clipToWav(clip: Blob): Promise<Uint8Array<ArrayBuffer>> {
	const context = new OfflineAudioContext(1, 1, DECODE_RATE);
	const decoded = await context.decodeAudioData(await clip.arrayBuffer());
	return encodeWav(resample(downmix(decoded), decoded.sampleRate));
}

/** WAV as text through `stt`: a local model reads the bytes, a hosted one the base64. */
export async function transcribeWav(
	audio: IAudioState,
	stt: SttChoice,
	wav: Uint8Array<ArrayBuffer>,
): Promise<string> {
	const local = stt.route === "local";
	const result = await audio.transcribe({
		bit_id: stt.bitId,
		audio_base64: local ? "" : bytesToBase64(wav),
		...(local ? { audio_bytes: wav } : {}),
		mime: "audio/wav",
		local,
	});
	return result.text.trim();
}
