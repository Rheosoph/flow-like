"use client";

import { i18n as i18next, useTranslation } from "@flow-like/locales";
import AudioLines from "lucide-react/dist/esm/icons/audio-lines.js";
import AudioWaveform from "lucide-react/dist/esm/icons/audio-waveform.js";
import CornerDownRight from "lucide-react/dist/esm/icons/corner-down-right.js";
import FileIcon from "lucide-react/dist/esm/icons/file.js";
import Loader2 from "lucide-react/dist/esm/icons/loader-circle.js";
import MicIcon from "lucide-react/dist/esm/icons/mic.js";
import PlusIcon from "lucide-react/dist/esm/icons/plus.js";
import Send from "lucide-react/dist/esm/icons/send.js";
import SquareIcon from "lucide-react/dist/esm/icons/square.js";
import WrenchIcon from "lucide-react/dist/esm/icons/wrench.js";
import X from "lucide-react/dist/esm/icons/x.js";
import {
	type ReactNode,
	forwardRef,
	memo,
	useCallback,
	useEffect,
	useId,
	useImperativeHandle,
	useMemo,
	useRef,
	useState,
} from "react";
import type { Dictate } from "../../../hooks/use-dictation";
import { cn, humanFileSize } from "../../../lib/utils";
import type { ComposerAttachSource } from "../../../state/composer-capture";
import { useMentionPicker } from "../../bots-tab/mention-picker";
import type { Mentionable } from "../../bots-tab/mentions";
import type { TeamTagOption } from "../../bots-tab/team-tag-model";
import { useTeamTagPicker } from "../../bots-tab/team-tag-picker";
import type { ThinkingOption } from "../../thinking/thinking-options";
import { ThinkingPicker } from "../../thinking/thinking-picker";
import { Button } from "../../ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "../../ui/popover";
import { Textarea } from "../../ui/textarea";
import type { VoiceInvokeMode, VoiceMode } from "../../voice/types";
import { useSpeechRecognition } from "../../voice/use-speech-recognition";
import { useVoiceRecorder } from "../../voice/use-voice-recorder";
import type { IChatMessageInteraction } from "./chat-message-interaction";
import { AttachMenu } from "./chatbox/attach-menu";
import { useComposerHandoff } from "./chatbox/composer-handoff";
import { FileManagerDialog } from "./chatbox/file-dialog";
import { isImageFile, useImagePreviewUrls } from "./chatbox/image-previews";
import { useCompactComposer } from "./compact-composer";
import { type ChatBoxModel, ChatModelPicker } from "./model-picker";

export type { ChatBoxModel } from "./model-picker";

export type ISendMessageFunction = (
	content: string,
	filesAttached?: File[],
	activeTools?: string[],
	audioFile?: File,
	interaction?: IChatMessageInteraction,
) => Promise<void>;

interface ChatBoxProps {
	onSendMessage: ISendMessageFunction;
	onContentChange?: (
		content: string,
		filesAttached?: File[],
		activeTools?: string[],
	) => void;
	availableTools?: string[];
	defaultActiveTools?: string[];
	fileUpload: boolean;
	audioInput: boolean;
	voiceMode?: VoiceMode;
	voiceInvoke?: VoiceInvokeMode;
	voiceMaxDuration?: number;
	sendDisabled?: boolean;
	/** Tooltip/aria override for the send button when a plain "Send" would be misleading —
	 * e.g. "Queue this message" once every response slot is busy. */
	sendHint?: string;
	/**
	 * Push the composer's text into the turn that is already running instead of starting a new
	 * one. Present only while something is generating; renders the extra "add to running response"
	 * button next to Send. Resolves false when the backend refused it, in which case the text is
	 * restored so nothing is silently lost.
	 */
	onSteer?: (content: string) => Promise<boolean>;
	/** Responses are generating: with nothing to send, the send button becomes Stop. */
	stop?: ChatBoxStop;
	/** Rendered left of the send controls, told whether the send button currently shows Stop. */
	renderRunStatus?: (stopShown: boolean) => ReactNode;
	onVoiceModeToggle?: () => void;
	/** Called when the user starts speaking/recording, to interrupt answer playback. */
	onInterrupt?: () => void;
	/** Thinking level picker; omitted when the chat does not offer one. */
	thinking?: ChatBoxThinking;
	model?: ChatBoxModel;
	/** Additional controls alongside the thinking picker. */
	actions?: ReactNode;
	/** Who typing `@` suggests; the text keeps `@Name`, so the host reads mentions from it. */
	mentionables?: readonly Mentionable[];
	/** Teams a leading `#` suggests; the text keeps `#Tag`, which the server reads. */
	teamTags?: readonly TeamTagOption[];
	placeholder?: string;
	/** This chat's own "+" sources, e.g. its app storage. Keep the array stable between renders. */
	attachSources?: readonly ComposerAttachSource[];
	/** On a phone, "+" opens the host's own sheet instead of the composer's menu. */
	onAttach?: () => void;
	/** A speech-to-text model: the mic then types what was said into the draft, whatever `voiceMode`. */
	dictate?: Dictate;
}

export interface ChatBoxStop {
	readonly onStop: () => void;
	readonly label: string;
	/** Every live response is already cancelling. */
	readonly stopping: boolean;
}

export interface ChatBoxThinking {
	readonly value: string;
	readonly options: readonly ThinkingOption[];
	readonly onChange: (id: string) => void;
}

const DEFAULT_TOOLS = ["Reason"];

const ACTION_SIZE = "h-11 w-11 sm:h-8 sm:w-8";
const COMPACT_ACTION_SIZE = "size-9 extend-touch-target";

function formatTime(seconds: number) {
	const mins = Math.floor(seconds / 60);
	const secs = seconds % 60;
	return `${mins}:${secs.toString().padStart(2, "0")}`;
}

const ComposerFileManager = memo(FileManagerDialog);

/** A tap on Send must not take focus from the textarea: the keyboard would close and shift the composer under the finger. */
const keepComposerFocus = (event: React.MouseEvent) => event.preventDefault();

const appendDraftText = (draft: string, text: string) =>
	draft.trim() ? `${draft.trimEnd()}\n\n${text}` : text;

const appendDictation = (draft: string, text: string) =>
	draft.trim() ? `${draft.trimEnd()} ${text}` : text;

/** A forgotten dictation stops here; the hosted relay takes at most 25 MB of audio. */
const DICTATION_MAX_SECONDS = 600;

export interface ChatBoxRef {
	setInput: (text: string) => void;
	/** Adds text below the draft, as a "+" source's text result. */
	insertText?: (text: string) => void;
	clearInput?: () => void;
	addFile?: (file: File) => void;
	addFiles?: (files: File[]) => void;
	removeFile?: (index: number) => void;
	removeFiles?: (indices: number[]) => void;
	toggleTool?: (tool: string) => void;
	getInput: () => string;
	getAttachedFiles: () => File[];
	getActiveTools: () => string[];
	setActiveTools?: (tools: string[]) => void;
	focusInput?: () => void;
	blurInput?: () => void;
}

export const ChatBox = forwardRef<ChatBoxRef, ChatBoxProps>(
	(
		{
			onContentChange,
			onSendMessage,
			fileUpload = true,
			audioInput = false,
			voiceMode = "record",
			voiceInvoke = "manual",
			voiceMaxDuration = 0,
			availableTools = DEFAULT_TOOLS,
			defaultActiveTools = ["Reason"],
			sendDisabled = false,
			sendHint,
			onSteer,
			stop,
			renderRunStatus,
			onVoiceModeToggle,
			onInterrupt,
			thinking,
			model,
			actions,
			mentionables,
			teamTags,
			placeholder,
			attachSources,
			onAttach,
			dictate,
		}: Readonly<ChatBoxProps>,
		ref,
	) => {
		const [input, setInput] = useState("");
		const [composing, setComposing] = useState(false);
		const [activeTools, setActiveTools] =
			useState<string[]>(defaultActiveTools);
		const [attachedFiles, setAttachedFiles] = useState<File[]>([]);
		const [showFileManager, setShowFileManager] = useState(false);

		const [recordedAudio, setRecordedAudio] = useState<File | null>(null);
		const [recordedDuration, setRecordedDuration] = useState(0);
		const [isSteering, setIsSteering] = useState(false);
		const [voiceError, setVoiceError] = useState<string | null>(null);
		const [speechFailed, setSpeechFailed] = useState(false);
		const [dictating, setDictating] = useState(false);
		const dictateRef = useRef(dictate);
		dictateRef.current = dictate;

		const chatboxRef = useRef<HTMLTextAreaElement | null>(null);
		const transcriptionBaseRef = useRef("");
		const mentionPicker = useMentionPicker({
			mentionables,
			value: input,
			onChange: setInput,
			inputRef: chatboxRef,
		});

		const teamTagPicker = useTeamTagPicker({
			teams: teamTags,
			value: input,
			onChange: setInput,
			inputRef: chatboxRef,
		});

		const dictateClip = async (clip: File, transcribe: Dictate) => {
			setDictating(true);
			try {
				const text = await transcribe(clip);
				if (text) setInput((draft) => appendDictation(draft, text));
				else
					setVoiceError(
						i18next.t(
							"dictationHeardNothing",
							"Nothing came through. Try again closer to the mic.",
						),
					);
			} catch (error) {
				console.error("Error dictating:", error);
				setVoiceError(
					i18next.t(
						"dictationFailed",
						"Couldn't turn that into text. Try again.",
					),
				);
			} finally {
				setDictating(false);
			}
		};

		const recorder = useVoiceRecorder({
			maxDuration: voiceMaxDuration || (dictate ? DICTATION_MAX_SECONDS : 0),
			stopDelay: 700,
			onComplete: (file, duration) => {
				const transcribe = dictateRef.current;
				if (transcribe) {
					void dictateClip(file, transcribe);
					return;
				}
				setRecordedAudio(file);
				setRecordedDuration(duration);
			},
			onError: (error) => {
				console.error("Error accessing microphone:", error);
				setVoiceError("Microphone access failed. Check the app's permissions.");
			},
		});

		const speech = useSpeechRecognition({
			onResult: (finalText, interimText) => {
				setInput(
					[transcriptionBaseRef.current, finalText, interimText]
						.map((part) => part.trim())
						.filter(Boolean)
						.join(" "),
				);
			},
			onEnd: (finalText) => {
				if (!finalText) return;
				setInput(
					[transcriptionBaseRef.current, finalText]
						.map((part) => part.trim())
						.filter(Boolean)
						.join(" "),
				);
			},
			onError: (error) => {
				console.error("Error transcribing speech:", error);
				setSpeechFailed(true);
				setVoiceError(
					i18next.t(
						"speechRecognitionIsUnavailableYouCanRecordAudioInstead",
						"Speech recognition is unavailable. You can record audio instead.",
					),
				);
			},
		});

		const effectiveVoiceMode: VoiceMode =
			!dictate && voiceMode === "stt" && speech.isSupported && !speechFailed
				? "stt"
				: "record";
		const isRecording = recorder.isRecording || recorder.isArming;
		const isTranscribing = speech.isListening || dictating;
		const hasContent =
			!!input.trim() || !!recordedAudio || attachedFiles.length > 0;
		const hasDraft = hasContent || isRecording || isTranscribing;
		const showStop = !!stop && !hasDraft;
		const compact = useCompactComposer();
		const actionSize = compact ? COMPACT_ACTION_SIZE : ACTION_SIZE;
		const [trayOpen, setTrayOpen] = useState(false);
		const trayId = useId();
		const hasSettings =
			Boolean(model) ||
			(thinking?.options.length ?? 0) > 0 ||
			Boolean(actions) ||
			availableTools.length > 0;

		// biome-ignore lint/correctness/useExhaustiveDependencies: `voiceMode` is the trigger; a newly configured mode clears the previous mode's speech failure and error.
		useEffect(() => {
			setSpeechFailed(false);
			setVoiceError(null);
		}, [voiceMode]);

		// The handle is built once and keeps its identity; these refs give it the current render's values.
		const inputRef = useRef(input);
		inputRef.current = input;
		const attachedFilesRef = useRef(attachedFiles);
		attachedFilesRef.current = attachedFiles;
		const activeToolsRef = useRef(activeTools);
		activeToolsRef.current = activeTools;
		const fileUploadRef = useRef(fileUpload);
		fileUploadRef.current = fileUpload;

		// Refs move with the state so a composer unmounted in the same batch hands off what was just written.
		const writeDraft = useCallback((text: string, files?: File[]) => {
			inputRef.current = text;
			setInput(text);
			if (!files) return;
			attachedFilesRef.current = files;
			setAttachedFiles(files);
		}, []);

		useComposerHandoff(
			chatboxRef,
			() => ({ text: inputRef.current, files: attachedFilesRef.current }),
			(draft) => {
				if (!draft.text && draft.files.length === 0) return;
				writeDraft(draft.text, fileUploadRef.current ? draft.files : undefined);
			},
		);

		useImperativeHandle(
			ref,
			() => ({
				setInput: (text: string) => {
					setInput(text);
				},
				insertText: (text: string) => {
					setInput((draft) => appendDraftText(draft, text));
				},
				addFile: (file: File) => {
					if (!fileUploadRef.current) return;
					setAttachedFiles((prev) => [...prev, file]);
				},
				addFiles: (files: File[]) => {
					if (!fileUploadRef.current) return;
					setAttachedFiles((prev) => [...prev, ...files]);
				},
				removeFile: (index: number) => {
					setAttachedFiles((prev) => prev.filter((_, i) => i !== index));
				},
				removeFiles: (indices: number[]) => {
					setAttachedFiles((prev) =>
						prev.filter((_, i) => !indices.includes(i)),
					);
				},
				toggleTool: (tool: string) => {
					setActiveTools((prev) =>
						prev.includes(tool)
							? prev.filter((t) => t !== tool)
							: [...prev, tool],
					);
				},
				clearInput: () => {
					writeDraft("", []);
					setRecordedAudio(null);
					setRecordedDuration(0);
				},
				getInput: () => inputRef.current,
				getAttachedFiles: () => attachedFilesRef.current,
				getActiveTools: () => activeToolsRef.current,
				setActiveTools: (tools: string[]) => {
					setActiveTools(tools);
				},
				focusInput: () => {
					if (chatboxRef.current) {
						chatboxRef.current.focus();
					}
				},
				blurInput: () => {
					try {
						chatboxRef.current?.blur();
					} catch {}
				},
			}),
			[writeDraft],
		);

		/**
		 * Send the composer's text into the turn already running. Clears optimistically like a normal
		 * send; restores the text if the run refused it, so a rejected instruction is never lost.
		 */
		const handleSteer = async () => {
			const message = input.trim();
			if (!onSteer || !message || isSteering || isRecording || isTranscribing) {
				return;
			}
			setIsSteering(true);
			writeDraft("");
			try {
				const delivered = await onSteer(message);
				if (!delivered) writeDraft(message);
			} catch {
				writeDraft(message);
			} finally {
				setIsSteering(false);
			}
		};

		const handleSubmit = async (e: React.FormEvent) => {
			e.preventDefault();
			if (sendDisabled || isRecording || isTranscribing || !hasContent) {
				return;
			}

			const message = input.trim();
			const files = attachedFiles;
			const audio = recordedAudio || undefined;
			const audioDuration = recordedDuration;

			// Clear the composer immediately on send — onSendMessage may not resolve until the
			// whole response has streamed back, and leaving the sent text sitting there reads as
			// "nothing happened". Restore it if the send fails so the user can retry.
			writeDraft("", []);
			setRecordedAudio(null);
			setRecordedDuration(0);
			setTrayOpen(false);

			try {
				await onSendMessage(message, files, activeTools, audio);
			} catch (error) {
				writeDraft(message, files);
				setRecordedAudio(audio ?? null);
				setRecordedDuration(audioDuration);
				throw error;
			}
		};

		useEffect(() => {
			if (onContentChange) {
				onContentChange(input, attachedFiles, activeTools);
			}
		}, [input, attachedFiles, activeTools, onContentChange]);

		const startRecording = () => {
			if (!audioInput) return;
			onInterrupt?.();
			setVoiceError(null);
			void recorder.start();
		};

		const stopRecording = () => {
			recorder.stop();
		};

		const cancelRecording = () => {
			recorder.cancel();
			setRecordedAudio(null);
			setRecordedDuration(0);
		};

		const removeRecordedAudio = useCallback(() => {
			setRecordedAudio(null);
			setRecordedDuration(0);
		}, []);

		const startTranscription = () => {
			if (!audioInput || effectiveVoiceMode !== "stt") return;
			onInterrupt?.();
			setVoiceError(null);
			transcriptionBaseRef.current = input.trim();
			speech.reset();
			speech.start();
		};

		const stopTranscription = () => {
			speech.stop();
		};

		const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
			if (e.nativeEvent.isComposing || composing) return;
			if (mentionPicker.handleKeyDown(e) || teamTagPicker.handleKeyDown(e))
				return;
			if (e.key === "Enter" && !e.shiftKey) {
				e.preventDefault();
				void handleSubmit(e);
			}
		};

		const handleFileUpload = useCallback(
			(e: React.ChangeEvent<HTMLInputElement>) => {
				if (!fileUpload) return;
				const files = e.target.files;
				if (files) {
					const fileArray = Array.from(files);
					setAttachedFiles((prev) => [...prev, ...fileArray]);
				}
			},
			[fileUpload],
		);

		const addFiles = useCallback(
			(files: File[]) => {
				if (!fileUpload) return;
				setAttachedFiles((prev) => [...prev, ...files]);
			},
			[fileUpload],
		);

		const insertText = useCallback((text: string) => {
			setInput((draft) => appendDraftText(draft, text));
		}, []);

		const handlePaste = useCallback(
			(e: React.ClipboardEvent) => {
				const items = Array.from(e.clipboardData.items);
				const files: File[] = [];

				for (const item of items) {
					if (item.kind === "file") {
						const file = item.getAsFile();
						if (file) {
							files.push(file);
						}
					}
				}

				if (files.length > 0) {
					e.preventDefault();
					addFiles(files);
				}
			},
			[addFiles],
		);

		const handleDrop = useCallback(
			(e: React.DragEvent) => {
				e.preventDefault();
				const items = Array.from(e.dataTransfer.items);
				const files: File[] = [];

				const processEntry = async (entry: FileSystemEntry) => {
					if (entry.isFile) {
						const fileEntry = entry as FileSystemFileEntry;
						return new Promise<void>((resolve) => {
							fileEntry.file((file) => {
								files.push(file);
								resolve();
							});
						});
					}
					if (entry.isDirectory) {
						const dirEntry = entry as FileSystemDirectoryEntry;
						const reader = dirEntry.createReader();
						return new Promise<void>((resolve) => {
							reader.readEntries(async (entries) => {
								await Promise.all(entries.map(processEntry));
								resolve();
							});
						});
					}
				};

				Promise.all(
					items.map((item) => {
						const entry = item.webkitGetAsEntry();
						return entry ? processEntry(entry) : Promise.resolve();
					}),
				).then(() => {
					if (files.length > 0) {
						addFiles(files);
					}
				});
			},
			[addFiles],
		);

		const handleDragOver = useCallback((e: React.DragEvent) => {
			e.preventDefault();
		}, []);

		const handleRemoveFile = useCallback((index: number) => {
			setAttachedFiles((prev) => prev.filter((_, i) => i !== index));
		}, []);

		const handleRemoveFiles = useCallback((indices: number[]) => {
			setAttachedFiles((prev) => prev.filter((_, i) => !indices.includes(i)));
		}, []);

		const clearFiles = useCallback(() => setAttachedFiles([]), []);
		const openFileManager = useCallback(() => setShowFileManager(true), []);

		const handleToolToggle = useCallback((tool: string) => {
			setActiveTools((prev) =>
				prev.includes(tool) ? prev.filter((t) => t !== tool) : [...prev, tool],
			);
		}, []);

		const runStatus = useMemo(
			() => renderRunStatus?.(showStop),
			[renderRunStatus, showStop],
		);

		const textField = (className: string) => (
			<Textarea
				aria-label={placeholder ?? "Message"}
				ref={chatboxRef}
				value={input}
				onChange={(e) => {
					setInput(e.target.value);
					mentionPicker.track(e.target);
					teamTagPicker.track(e.target);
				}}
				onCompositionStart={() => setComposing(true)}
				onCompositionEnd={() => setComposing(false)}
				onKeyDown={handleKeyDown}
				onKeyUp={(e) => {
					mentionPicker.handleKeyUp(e);
					teamTagPicker.handleKeyUp(e);
				}}
				onPaste={handlePaste}
				placeholder={
					placeholder ?? i18next.t("typeAMessage", "Type a message...")
				}
				className={className}
				rows={Math.min(5, Math.max(1, input.split("\n").length))}
				style={{
					boxShadow: "none",
					outline: "none",
				}}
				// iOS keyboard and input behavior tweaks
				inputMode="text"
				enterKeyHint="send"
				autoCapitalize="sentences"
				autoCorrect="on"
				spellCheck
			/>
		);

		const sendControls = (
			<>
				{runStatus}

				{/* Voice-to-text transcription button (STT mode) */}
				{audioInput && effectiveVoiceMode === "stt" && (
					<Button
						aria-label={
							isTranscribing
								? i18next.t(
										"stopVoiceTranscription",
										"Stop voice transcription",
									)
								: i18next.t(
										"startVoiceTranscription",
										"Start voice transcription",
									)
						}
						type="button"
						size="sm"
						variant={isTranscribing ? "destructive" : "ghost"}
						className={cn(
							`${actionSize} p-0 rounded-full transition-colors`,
							isTranscribing && "animate-pulse",
						)}
						onClick={isTranscribing ? stopTranscription : startTranscription}
						disabled={isRecording || sendDisabled}
					>
						<AudioLines className="w-4 h-4" />
					</Button>
				)}

				{/* Audio Recording Button (record mode) */}
				{audioInput && effectiveVoiceMode === "record" && (
					<div className="flex items-center gap-1">
						{voiceInvoke === "hold" ? (
							<>
								<Button
									aria-label={i18next.t("holdToRecord", "Hold to record")}
									type="button"
									size="sm"
									variant={isRecording ? "destructive" : "ghost"}
									className={cn(
										`${actionSize} p-0 rounded-full select-none transition-colors`,
										isRecording ? "animate-pulse" : "hover:bg-accent",
									)}
									disabled={
										!!recordedAudio || sendDisabled || !recorder.isSupported
									}
									onPointerDown={() => startRecording()}
									onPointerUp={() => stopRecording()}
									onPointerLeave={() => {
										if (isRecording) stopRecording();
									}}
									onContextMenu={(e) => e.preventDefault()}
								>
									<MicIcon className="w-4 h-4" />
								</Button>
								{isRecording && (
									<span className="text-xs text-muted-foreground font-mono">
										{formatTime(recorder.recordingTime)}
									</span>
								)}
							</>
						) : isRecording ? (
							<>
								<Button
									aria-label={i18next.t(
										"stopAudioRecording",
										"Stop audio recording",
									)}
									type="button"
									size="sm"
									variant="destructive"
									className={`${actionSize} p-0 rounded-full animate-pulse`}
									onClick={stopRecording}
								>
									<SquareIcon className="w-3 h-3" />
								</Button>
								<Button
									aria-label={i18next.t(
										"cancelAudioRecording",
										"Cancel audio recording",
									)}
									type="button"
									size="sm"
									variant="ghost"
									className={`${actionSize} p-0 rounded-full`}
									onClick={cancelRecording}
								>
									<X className="w-3 h-3" />
								</Button>
								<span className="text-xs text-muted-foreground font-mono">
									{formatTime(recorder.recordingTime)}
								</span>
							</>
						) : dictating ? (
							<Button
								aria-label={i18next.t(
									"dictationTranscribing",
									"Turning your speech into text…",
								)}
								type="button"
								size="sm"
								variant="ghost"
								className={`${actionSize} p-0 rounded-full`}
								disabled
							>
								<Loader2 className="w-4 h-4 animate-spin text-muted-foreground" />
							</Button>
						) : (
							<Button
								aria-label={
									dictate
										? i18next.t("dictateMessage", "Dictate a message")
										: i18next.t("startAudioRecording", "Start audio recording")
								}
								disabled={
									!!recordedAudio || sendDisabled || !recorder.isSupported
								}
								type="button"
								size="sm"
								variant="ghost"
								className={`${actionSize} p-0 rounded-full hover:bg-accent transition-colors`}
								onClick={startRecording}
							>
								<MicIcon className="w-4 h-4 text-muted-foreground" />
							</Button>
						)}
					</div>
				)}

				{/* Voice Mode Button */}
				{audioInput && onVoiceModeToggle && (
					<Button
						type="button"
						size="sm"
						variant="ghost"
						className={`${actionSize} p-0 rounded-full hover:bg-violet-500/10 hover:text-violet-500 transition-colors`}
						onClick={onVoiceModeToggle}
						disabled={isRecording || isTranscribing || sendDisabled}
						title={i18next.t("voiceMode", "Voice mode")}
					>
						<AudioWaveform className="w-4 h-4" />
					</Button>
				)}

				{onSteer && !showStop && (
					<Button
						aria-label={i18next.t(
							"addToTheRunningResponse",
							"Add to the running response",
						)}
						title={i18next.t(
							"addToTheRunningResponseFlowpilotPicksItUpWithoutRestarting",
							"Add to the running response — FlowPilot picks it up without restarting",
						)}
						type="button"
						size="sm"
						disabled={
							sendDisabled ||
							!input.trim() ||
							isSteering ||
							isRecording ||
							isTranscribing
						}
						variant="secondary"
						onMouseDown={keepComposerFocus}
						onClick={handleSteer}
						className={`${actionSize} p-0 rounded-full transition-all duration-200`}
					>
						<CornerDownRight className="w-4 h-4" />
					</Button>
				)}

				{stop && showStop ? (
					<StopButton stop={stop} sizeClass={actionSize} />
				) : compact && audioInput && !hasContent ? null : (
					<Button
						aria-label={sendHint ?? i18next.t("sendMessage", "Send message")}
						title={sendHint}
						type="submit"
						size="sm"
						disabled={
							sendDisabled || isRecording || isTranscribing || !hasContent
						}
						variant={hasContent ? "default" : "secondary"}
						onMouseDown={keepComposerFocus}
						className={`${actionSize} p-0 rounded-full transition-all duration-200`}
					>
						<Send className="w-4 h-4" />
					</Button>
				)}
			</>
		);

		return (
			<div className="w-full max-w-screen-xl px-2">
				<AttachmentStrip
					hasActiveTools={activeTools.length > 0}
					files={attachedFiles}
					recordedAudio={recordedAudio}
					recordedDuration={recordedDuration}
					onRemoveAudio={removeRecordedAudio}
					onRemoveFile={handleRemoveFile}
					onShowAll={openFileManager}
					onClearAll={clearFiles}
				/>

				<ComposerFileManager
					open={showFileManager}
					onOpenChange={setShowFileManager}
					files={attachedFiles}
					onRemoveFile={handleRemoveFile}
					onRemoveFiles={handleRemoveFiles}
					onClearAll={clearFiles}
				/>

				<form
					onSubmit={handleSubmit}
					className="relative"
					data-fl-chat-composer
					data-guide="chat-composer"
				>
					{mentionPicker.menu}
					{teamTagPicker.menu}
					{compact ? (
						<div
							className="flex flex-col overflow-hidden rounded-[22px] border border-border shadow-sm transition-[border-color] duration-200 focus-within:border-muted-foreground/40"
							onDrop={handleDrop}
							onDragOver={handleDragOver}
							style={{
								backgroundColor:
									"var(--fl-chat-composer-background, var(--background))",
							}}
						>
							{hasSettings && (
								<div
									id={trayId}
									inert={!trayOpen || undefined}
									className={cn(
										"grid transition-[grid-template-rows] duration-200 ease-out motion-reduce:transition-none",
										trayOpen ? "grid-rows-[1fr]" : "grid-rows-[0fr]",
									)}
								>
									<div className="min-h-0 overflow-hidden">
										<ComposerTools
											tray
											fileUpload={fileUpload}
											model={model}
											thinking={thinking}
											actions={actions}
											availableTools={availableTools}
											activeTools={activeTools}
											attachedCount={attachedFiles.length}
											attachSources={attachSources}
											onFileUpload={handleFileUpload}
											onAddFiles={addFiles}
											onInsertText={insertText}
											onToolToggle={handleToolToggle}
											onClearFiles={clearFiles}
										/>
									</div>
								</div>
							)}
							<div className="flex w-full items-end gap-0.5 p-1">
								{onAttach ? (
									<Button
										type="button"
										size="sm"
										variant="ghost"
										aria-haspopup="dialog"
										aria-label={i18next.t("addAttachment", "Add attachment")}
										onClick={onAttach}
										className={cn(
											COMPACT_ACTION_SIZE,
											"shrink-0 rounded-full p-0 text-muted-foreground",
										)}
									>
										<PlusIcon className="size-5" />
									</Button>
								) : hasSettings ? (
									<Button
										type="button"
										size="sm"
										variant="ghost"
										aria-expanded={trayOpen}
										aria-controls={trayId}
										aria-label={
											trayOpen
												? i18next.t(
														"composerHideOptions",
														"Hide attachments and options",
													)
												: i18next.t(
														"composerShowOptions",
														"Attachments and options",
													)
										}
										onMouseDown={keepComposerFocus}
										onClick={() => setTrayOpen((open) => !open)}
										className={cn(
											COMPACT_ACTION_SIZE,
											"shrink-0 rounded-full p-0 text-muted-foreground",
										)}
									>
										<PlusIcon
											className={cn(
												"size-5 transition-transform duration-200 motion-reduce:transition-none",
												trayOpen && "rotate-45",
											)}
										/>
									</Button>
								) : (
									<AttachMenu
										fileUpload={fileUpload}
										sources={attachSources}
										onFileUpload={handleFileUpload}
										onAddFiles={addFiles}
										onInsertText={insertText}
										triggerClassName={cn(
											COMPACT_ACTION_SIZE,
											"shrink-0 rounded-full",
										)}
									/>
								)}
								{textField(
									"min-w-0 flex-1 border-0 focus:ring-0 focus-visible:ring-0 resize-none bg-transparent! shadow-none placeholder:text-muted-foreground text-[16px] leading-6 min-h-9 max-h-[180px] overflow-y-auto rounded-none px-1.5 py-1.5",
								)}
								<div className="flex shrink-0 items-center gap-0.5">
									{sendControls}
								</div>
							</div>
						</div>
					) : (
						<div
							className="flex flex-col items-start overflow-hidden rounded-xl border border-border shadow-sm transition-all duration-200 focus-within:border-input focus-within:ring-2 focus-within:ring-ring"
							onDrop={handleDrop}
							onDragOver={handleDragOver}
							style={{
								backgroundColor:
									"var(--fl-chat-composer-background, var(--background))",
							}}
						>
							{/* Text Input */}
							<div className="flex-1 py-2 w-full pr-2">
								{textField(
									"min-w-0 border-0 focus:ring-0 resize-none bg-transparent! placeholder:text-muted-foreground text-[16px] sm:text-sm leading-relaxed min-h-[44px] max-h-[180px] overflow-y-auto w-full",
								)}
							</div>

							{/* Tool bar and settings */}
							<div className="flex w-full items-center justify-between rounded-b-xl">
								<ComposerTools
									fileUpload={fileUpload}
									model={model}
									thinking={thinking}
									actions={actions}
									availableTools={availableTools}
									activeTools={activeTools}
									attachedCount={attachedFiles.length}
									attachSources={attachSources}
									onFileUpload={handleFileUpload}
									onAddFiles={addFiles}
									onInsertText={insertText}
									onToolToggle={handleToolToggle}
									onClearFiles={clearFiles}
								/>

								{/* Send Button & Audio Controls */}
								<div className="p-2 pt-0 flex items-center gap-2">
									{sendControls}
								</div>
							</div>
						</div>
					)}
				</form>
				{voiceError && (
					<p className="mt-2 px-2 text-xs text-destructive" role="alert">
						{voiceError}
					</p>
				)}
			</div>
		);
	},
);

interface AttachmentStripProps {
	readonly hasActiveTools: boolean;
	readonly files: File[];
	readonly recordedAudio: File | null;
	readonly recordedDuration: number;
	readonly onRemoveAudio: () => void;
	readonly onRemoveFile: (index: number) => void;
	readonly onShowAll: () => void;
	readonly onClearAll: () => void;
}

/** Recorded audio and file chips above the composer. Memoized so typing never re-renders previews. */
const AttachmentStrip = memo(function AttachmentStrip({
	hasActiveTools,
	files,
	recordedAudio,
	recordedDuration,
	onRemoveAudio,
	onRemoveFile,
	onShowAll,
	onClearAll,
}: AttachmentStripProps) {
	const { t } = useTranslation();
	const visibleFiles = files.slice(0, 6);
	const previewUrls = useImagePreviewUrls(visibleFiles);

	if (!hasActiveTools && files.length === 0 && !recordedAudio) return null;

	return (
		<div className="mb-3 space-y-2">
			{recordedAudio && (
				<div className="flex items-center gap-2 p-2 bg-background border border-border rounded-lg">
					<div className="w-8 h-8 bg-primary/10 rounded flex items-center justify-center flex-shrink-0">
						<MicIcon className="w-4 h-4 text-primary" />
					</div>
					<div className="flex flex-col min-w-0 flex-1">
						<span className="text-xs font-medium">
							{t("audioRecording", "Audio Recording")}
						</span>
						<span className="text-xs text-muted-foreground">
							{formatTime(recordedDuration)} •{" "}
							{(recordedAudio.size / 1024).toFixed(1)} KB
						</span>
					</div>
					<Button
						type="button"
						size="sm"
						variant="ghost"
						className="h-5 w-5 p-0 rounded-full hover:bg-destructive hover:text-destructive-foreground flex-shrink-0"
						onClick={onRemoveAudio}
					>
						<X className="w-3 h-3" />
					</Button>
				</div>
			)}

			{/* Attached files — one quiet chip per file, wrapping inline. */}
			{files.length > 0 && (
				<div className="flex flex-wrap items-center gap-1.5">
					{visibleFiles.map((file, index) => (
						<div
							key={`${file.name}-${index}`}
							className="group flex h-8 min-w-0 max-w-56 items-center gap-2 rounded-full border py-0 pr-1 pl-1.5 transition-colors hover:border-ring"
							style={{
								borderColor: "var(--fl-chat-rule, var(--border))",
							}}
						>
							{isImageFile(file) ? (
								<img
									src={previewUrls.get(file)}
									alt={file.name}
									className="size-6 shrink-0 rounded-full object-cover"
								/>
							) : (
								<span className="flex size-6 shrink-0 items-center justify-center rounded-full bg-muted">
									<FileIcon className="size-3 text-muted-foreground" />
								</span>
							)}
							<span className="min-w-0 flex-1 truncate text-xs font-medium">
								{file.name}
							</span>
							<span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">
								{humanFileSize(file.size, true)}
							</span>
							<Button
								type="button"
								size="sm"
								variant="ghost"
								aria-label={t("removeName", "Remove {{name}}", {
									name: file.name,
								})}
								className="size-6 shrink-0 rounded-full p-0 text-muted-foreground opacity-60 transition-opacity hover:bg-destructive hover:text-destructive-foreground group-hover:opacity-100"
								onClick={() => onRemoveFile(index)}
							>
								<X className="size-3" />
							</Button>
						</div>
					))}

					{files.length > 6 && (
						<Button
							type="button"
							size="sm"
							variant="ghost"
							className="h-8 rounded-full px-3 text-xs text-muted-foreground"
							onClick={onShowAll}
						>
							{t("chipoverflowMore", "+{{chipOverflow}} more", {
								chipOverflow: files.length - 6,
							})}
						</Button>
					)}

					{files.length > 1 && (
						<Button
							type="button"
							size="sm"
							variant="ghost"
							className="h-8 rounded-full px-3 text-xs text-muted-foreground hover:text-destructive"
							onClick={onClearAll}
						>
							{t("clearAll", "Clear all")}
						</Button>
					)}
				</div>
			)}
		</div>
	);
});

interface ComposerToolsProps {
	/** Inside the phone composer's tray: one scrolling row, a paperclip for files. */
	readonly tray?: boolean;
	readonly fileUpload: boolean;
	readonly model?: ChatBoxModel;
	readonly thinking?: ChatBoxThinking;
	readonly actions?: ReactNode;
	readonly availableTools: string[];
	readonly activeTools: string[];
	readonly attachedCount: number;
	readonly attachSources?: readonly ComposerAttachSource[];
	readonly onFileUpload: (e: React.ChangeEvent<HTMLInputElement>) => void;
	readonly onAddFiles: (files: File[]) => void;
	readonly onInsertText: (text: string) => void;
	readonly onToolToggle: (tool: string) => void;
	readonly onClearFiles: () => void;
}

/** The composer's left controls. None depend on the draft, so typing skips them. */
const ComposerTools = memo(function ComposerTools({
	tray = false,
	fileUpload,
	model,
	thinking,
	actions,
	availableTools,
	activeTools,
	attachedCount,
	attachSources,
	onFileUpload,
	onAddFiles,
	onInsertText,
	onToolToggle,
	onClearFiles,
}: ComposerToolsProps) {
	const { t } = useTranslation();
	return (
		<div
			className={cn(
				"flex min-w-0 items-center gap-1",
				tray
					? "flex-nowrap overflow-x-auto overscroll-x-contain border-b px-1.5 py-1.5 [scrollbar-width:none]"
					: "flex-wrap p-2 pt-0",
			)}
		>
			<AttachMenu
				fileUpload={fileUpload}
				sources={attachSources}
				onFileUpload={onFileUpload}
				onAddFiles={onAddFiles}
				onInsertText={onInsertText}
				icon={tray ? "paperclip" : "plus"}
			/>

			{model && <ChatModelPicker {...model} />}

			{thinking && thinking.options.length > 0 && (
				<ThinkingPicker
					value={thinking.value}
					options={thinking.options}
					onChange={thinking.onChange}
					className="h-11 w-11 sm:h-8 sm:w-8"
				/>
			)}

			{actions}

			{availableTools.length > 0 && (
				<div className="relative">
					<Popover>
						<PopoverTrigger asChild>
							<Button
								aria-label={t("chooseTools", "Choose tools")}
								type="button"
								size="sm"
								variant="ghost"
								className="h-11 w-11 sm:h-8 sm:w-8 p-0 hover:bg-accent rounded-lg transition-colors relative"
							>
								<WrenchIcon className="w-4 h-4 text-muted-foreground" />
							</Button>
						</PopoverTrigger>
						<PopoverContent side="top" className="w-48 p-2 mb-2">
							<div className="space-y-1">
								<div className="text-xs font-medium text-muted-foreground px-2 pb-1">
									{t("tools", "Tools")}
								</div>
								{availableTools.map((tool) => (
									// biome-ignore lint/a11y/useKeyWithClickEvents: pointer-only tool rows, kept as-is; keyboard support needs focusable buttons, which would change the popover's initial focus and tab order.
									<div
										key={tool}
										className="flex items-center gap-2 p-2 hover:bg-accent rounded cursor-pointer transition-colors"
										onClick={() => onToolToggle(tool)}
									>
										<div
											className={`w-2 h-2 rounded-full transition-colors ${
												activeTools.includes(tool) ? "bg-primary" : "bg-muted"
											}`}
										/>
										<span className="text-sm">{tool}</span>
										{activeTools.includes(tool) && (
											<span className="text-xs text-primary ml-auto">✓</span>
										)}
									</div>
								))}
							</div>
						</PopoverContent>
					</Popover>
				</div>
			)}

			{activeTools.length > 0 && (
				<div className="flex items-center gap-2 flex-wrap ml-2">
					{activeTools.map((tool) => (
						<span
							key={tool}
							className="inline-flex items-center gap-1.5 px-2 py-1 bg-primary/10 text-primary text-xs rounded-full border border-primary/20"
						>
							<div className="w-1.5 h-1.5 bg-primary rounded-full" />
							{tool}
						</span>
					))}
				</div>
			)}

			{attachedCount > 0 && (
				<div className="relative group">
					<button
						type="button"
						onClick={onClearFiles}
						className="flex items-center gap-1 px-2 py-1 bg-accent/50 hover:bg-destructive hover:text-destructive-foreground rounded-full transition-colors cursor-pointer"
						title={t("clearAllAttachments", "Clear all attachments")}
					>
						<FileIcon className="w-3 h-3 text-muted-foreground group-hover:text-destructive-foreground" />
						<span className="text-xs text-muted-foreground group-hover:text-destructive-foreground font-medium">
							{attachedCount}
						</span>
					</button>
					<div className="absolute -top-1 -right-1 w-4 h-4 bg-background border border-border rounded-full flex items-center justify-center opacity-0 group-hover:opacity-100 transition-opacity hover:bg-destructive hover:text-destructive-foreground">
						<X className="w-2.5 h-2.5" />
					</div>
				</div>
			)}
		</div>
	);
});

/** Send's stand-in while a response streams; the ring spins until every response is cancelling. */
function StopButton({
	stop,
	sizeClass,
}: Readonly<{ stop: ChatBoxStop; sizeClass: string }>) {
	return (
		<Button
			aria-label={stop.label}
			title={stop.label}
			type="button"
			size="sm"
			variant="secondary"
			disabled={stop.stopping}
			onClick={stop.onStop}
			className={cn("relative p-0 rounded-full", sizeClass)}
		>
			{!stop.stopping && (
				<span
					aria-hidden
					className="pointer-events-none absolute inset-0 animate-spin rounded-full border-2 border-transparent border-t-primary"
				/>
			)}
			<SquareIcon className="size-3 fill-current" />
		</Button>
	);
}
