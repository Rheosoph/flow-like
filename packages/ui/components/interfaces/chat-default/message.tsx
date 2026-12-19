"use client";

import { i18n as i18next, useTranslation } from "@flow-like/locales";
import CheckIcon from "lucide-react/dist/esm/icons/check.js";
import ChevronDown from "lucide-react/dist/esm/icons/chevron-down.js";
import ChevronUp from "lucide-react/dist/esm/icons/chevron-up.js";
import CopyIcon from "lucide-react/dist/esm/icons/copy.js";
import MessageSquareIcon from "lucide-react/dist/esm/icons/message-square.js";
import ReplyIcon from "lucide-react/dist/esm/icons/reply.js";
import EditIcon from "lucide-react/dist/esm/icons/square-pen.js";
import ThumbsDownIcon from "lucide-react/dist/esm/icons/thumbs-down.js";
import ThumbsUpIcon from "lucide-react/dist/esm/icons/thumbs-up.js";
import XIcon from "lucide-react/dist/esm/icons/x.js";
import {
	type ReactNode,
	createContext,
	memo,
	useCallback,
	useContext,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { FLOWPILOT_DEBUG_ENABLED } from "../../../lib/flowpilot-debug";
import { observeResize } from "../../../lib/observe-resize";
import { openExternalUrl } from "../../../lib/open-external";
import { IRole } from "../../../lib/schema/llm/history";
import { cn } from "../../../lib/utils";
import { ChatApprovalCard } from "../../bots-tab/approval-card";
import { BotFileAssets } from "../../bots-tab/bot-file-assets";
import { UserContextCard } from "../../bots-tab/user-context-card";
import { ThinkingStamp } from "../../thinking/thinking-stamp";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import {
	Dialog,
	DialogClose,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../../ui/dialog";
import { Label } from "../../ui/label";
import { StreamingTextEditor } from "../../ui/streaming-text-editor";
import { Switch } from "../../ui/switch";
import { TextEditor } from "../../ui/text-editor";
import { Textarea } from "../../ui/textarea";
import { AgentDebugReport } from "./agent-debug-report";
import { AppReferences } from "./app-references";
import { type ProcessedAttachment, getDisplayFileName } from "./attachment";
import {
	FileDialog,
	FileDialogPreview,
	canPreviewFile,
	downloadFile,
} from "./attachment-dialog";
import { AttachmentStrip } from "./attachment-strip";
import type { IAttachment, IMessage } from "./chat-db";
import { ChatMessageError } from "./chat-message-error";
import { useProcessedAttachments } from "./hooks/use-processed-attachments";
import { useResolvedAttachments } from "./hooks/use-resolved-attachments";
import {
	type InlineAnchoredContent,
	buildInlineSegments,
	joinContentText,
	unanchoredWidgets,
} from "./inline-segments";
import { MessageReactionPicker, MessageReactions } from "./message-reactions";
import { ReadAloudAction } from "./message-read-aloud";
import { MessageReference } from "./message-reference";
import {
	MessageTouchMenu,
	useLongPress,
	useTouchOnly,
} from "./message-touch-menu";
import { MessageWidgetDocuments, MessageWidgets } from "./message-widgets";
import {
	type PendingAsk,
	askRuleColor,
	isEmptyFallbackStep,
} from "./pending-ask";
import { PendingAskRule, PendingAskStatus } from "./pending-ask-status";
import { InlineStepGroup, PlanSteps } from "./plan-steps";
import { PointedAtChip } from "./pointed-at-chip";
import { extractThinkBlocks } from "./reasoning-format";
import { ReasoningViewer } from "./reasoning-viewer";
import { RoomMessageActions } from "./room-message-actions";
import { UsageStats } from "./usage-stats";

/** Lines of a sent message shown before it collapses behind "Show more". */
const COLLAPSED_ASK_LINES = 6;

export function ThinkingIndicator({ text }: { text?: string }) {
	const { t } = useTranslation("chat");
	return (
		<div className="flex items-center gap-1.5 py-1">
			<div className="flex gap-1">
				<span className="w-1.5 h-1.5 rounded-full bg-muted-foreground/60 animate-bounce [animation-delay:0ms]" />
				<span className="w-1.5 h-1.5 rounded-full bg-muted-foreground/60 animate-bounce [animation-delay:150ms]" />
				<span className="w-1.5 h-1.5 rounded-full bg-muted-foreground/60 animate-bounce [animation-delay:300ms]" />
			</div>
			<span className="text-xs text-muted-foreground ml-1">
				{text ?? t("thinking", "Thinking…")}
			</span>
		</div>
	);
}

interface MessageProps {
	message: IMessage;
	loading?: boolean;
	loadingText?: string;
	onMessageUpdate?: (
		messageId: string,
		updates: Partial<IMessage>,
	) => void | Promise<void>;
	/** Whether this message can be edited; answers by default, never your own asks. */
	editable?: boolean;
	onReply?: (message: IMessage, selectedText?: string) => void;
	onReaction?: (
		message: IMessage,
		emoji: string,
		operation: "add" | "remove",
		replacesEmoji?: string,
	) => Promise<void>;
	interactionDisabled?: boolean;
	/** App id owning the chat — needed to render + trigger embedded widgets. */
	appId?: string;
	/** Board id of the chat event — target for widget action workflows. */
	boardId?: string;
	/** Chat event id — forwarded to embedded widget surfaces. */
	eventId?: string;
	/** Pre-rasterize embedded widgets for the model's context (chat `attach_widget_snapshots`). */
	widgetSnapshots?: boolean;
	/** Host nodes placed at offsets of this message's text. Compared by identity. */
	anchoredContent?: readonly MessageInlineContent[];
	/** A question whose answer has shown nothing yet carries the wait on its own card. */
	pending?: PendingAsk;
	/** `room`: your messages are a compact bubble, others' are flat, actions float on hover. */
	layout?: "room";
	/** Your more-menu in a room, rendered with the hover actions. */
	renderMenu?: (message: IMessage) => ReactNode;
}

/** A node the chat host renders inside one message, at `offset` into its joined text. */
export interface MessageInlineContent extends InlineAnchoredContent {
	node: ReactNode;
}

/** Blocks placed inside the prose column drop its text-sm/relaxed type, matching the after-text block. */
const ANCHORED_BLOCK_CLASS = "my-3 text-base leading-normal";

function AnchoredContentBlock({ entry }: { entry: MessageInlineContent }) {
	return (
		<div
			className={cn(ANCHORED_BLOCK_CLASS, "w-full whitespace-normal")}
			data-fl-chat-anchored-content
		>
			{entry.node}
		</div>
	);
}

const MessageActionButton = ({
	onClick,
	children,
	className,
	title,
}: {
	onClick: () => void;
	children: React.ReactNode;
	className?: string;
	title?: string;
}) => (
	<button
		type="button"
		onClick={onClick}
		className={cn(
			"text-muted-foreground hover:text-foreground transition-colors",
			className,
		)}
		title={title}
	>
		{children}
	</button>
);

const FeedbackButton = ({
	onClick,
	isActive,
	variant = "positive",
	children,
}: {
	onClick: () => void;
	isActive: boolean;
	variant?: "positive" | "negative";
	children: React.ReactNode;
}) => (
	<button
		type="button"
		onClick={onClick}
		className={cn(
			"transition-colors",
			isActive
				? variant === "positive"
					? "text-emerald-500 dark:text-emerald-400"
					: "text-red-500 dark:text-red-400"
				: "text-muted-foreground hover:text-foreground",
		)}
	>
		{children}
	</button>
);

const FullscreenEditDialog = ({
	open,
	onOpenChange,
	content,
	onSave,
	appId,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	content: string;
	onSave: (content: string) => void;
	appId?: string;
}) => {
	const { t } = useTranslation("chat");
	const [editedContent, setEditedContent] = useState(content);

	useEffect(() => {
		if (open) {
			setEditedContent(content);
			document.body.style.overflow = "hidden";
		} else {
			document.body.style.overflow = "";
		}

		return () => {
			document.body.style.overflow = "";
		};
	}, [open, content]);

	const handleSave = useCallback(() => {
		onSave(editedContent);
		onOpenChange(false);
	}, [editedContent, onSave, onOpenChange]);

	const handleCancel = useCallback(() => {
		setEditedContent(content);
		onOpenChange(false);
	}, [content, onOpenChange]);

	useEffect(() => {
		const handleKeyDown = (e: KeyboardEvent) => {
			if (e.key === "Escape") {
				handleCancel();
			}
			if (e.key === "s" && (e.metaKey || e.ctrlKey)) {
				e.preventDefault();
				handleSave();
			}
		};

		if (open) {
			document.addEventListener("keydown", handleKeyDown);
		}

		return () => {
			document.removeEventListener("keydown", handleKeyDown);
		};
	}, [open, handleCancel, handleSave]);

	if (!open) return null;

	return (
		<div className="absolute inset-0 z-50 bg-background flex flex-col">
			<div className="flex items-center justify-between px-6 py-4 border-b bg-background">
				<h2 className="text-xl font-semibold">
					{t("editMessage", "Edit Message")}
				</h2>
				<div className="flex gap-2">
					<Button variant="outline" onClick={handleCancel}>
						{t("cancel", "Cancel")}
					</Button>
					<Button onClick={handleSave}>
						<CheckIcon className="w-4 h-4 mr-2" />
						{t("saveChanges", "Save Changes")}
					</Button>
				</div>
			</div>
			<div className="flex-1 p-6 ">
				<div className="relative h-full border border-border rounded-lg">
					<TextEditor
						appId={appId}
						initialContent={content}
						onChange={setEditedContent}
						isMarkdown={true}
						editable={true}
					/>
				</div>
			</div>
		</div>
	);
};

const FeedbackDialog = ({
	open,
	onOpenChange,
	initialComment,
	initialIncludeChatHistory,
	initialCanContact,
	onSubmit,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	initialComment: string;
	initialIncludeChatHistory: boolean;
	initialCanContact: boolean;
	onSubmit: (data: {
		comment: string;
		includeChatHistory: boolean;
		canContact: boolean;
	}) => void;
}) => {
	const { t } = useTranslation("chat");
	const [feedbackComment, setFeedbackComment] = useState(initialComment);
	const [includeChatHistory, setIncludeChatHistory] = useState(
		initialIncludeChatHistory,
	);
	const [canContact, setCanContact] = useState(initialCanContact);

	useEffect(() => {
		if (open) {
			setFeedbackComment(initialComment);
			setIncludeChatHistory(initialIncludeChatHistory);
			setCanContact(initialCanContact);
		}
	}, [open, initialComment, initialIncludeChatHistory, initialCanContact]);

	const handleSubmit = useCallback(() => {
		onSubmit({ comment: feedbackComment, includeChatHistory, canContact });
		onOpenChange(false);
	}, [feedbackComment, includeChatHistory, canContact, onSubmit, onOpenChange]);

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent className="sm:max-w-125">
				<DialogHeader>
					<DialogTitle className="flex items-center gap-2">
						<MessageSquareIcon className="w-5 h-5 text-primary" />
						{t("shareAdditionalFeedback", "Share Additional Feedback")}
					</DialogTitle>
					<DialogDescription>
						{t(
							"helpUsImproveBySharingMoreDetailsAboutYourExperienceWithThisResponse",
							"Help us improve by sharing more details about your experience with this response.",
						)}
					</DialogDescription>
				</DialogHeader>

				<div className="space-y-4 py-4">
					<div className="space-y-2">
						<Label>{t("yourFeedback", "Your feedback")}</Label>
						<Textarea
							placeholder={t(
								"tellUsWhatYouThinkAboutThisResponse",
								"Tell us what you think about this response...",
							)}
							value={feedbackComment}
							onChange={(e) => setFeedbackComment(e.target.value)}
							className="min-h-25 resize-none"
						/>
					</div>

					<div className="space-y-3">
						<div className="flex items-center space-x-2">
							<Switch
								id="chat-history"
								checked={includeChatHistory}
								onCheckedChange={setIncludeChatHistory}
							/>
							<Label htmlFor="chat-history">
								{t(
									"includeChatHistoryWithFeedback",
									"Include chat history with feedback",
								)}
							</Label>
						</div>

						<div className="flex items-center space-x-2">
							<Switch
								id="can-contact"
								checked={canContact}
								onCheckedChange={setCanContact}
							/>
							<Label htmlFor="can-contact">
								{t(
									"youMayContactMeAboutThisFeedback",
									"You may contact me about this feedback",
								)}
							</Label>
						</div>
					</div>
				</div>

				<DialogFooter>
					<Button variant="outline" onClick={() => onOpenChange(false)}>
						{t("cancel", "Cancel")}
					</Button>
					<Button onClick={handleSubmit}>
						{t("submitFeedback", "Submit Feedback")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
};

/** Hosts without a feedback endpoint hide rating controls. */
export const ChatFeedbackEnabledContext = createContext(true);

/** An ask's edit and copy sit in its header and appear on hover; touch uses the long-press menu. */
const AskActions = ({
	onEdit,
	onCopy,
}: {
	onEdit?: () => void;
	onCopy: () => void;
}) => (
	<span data-fl-chat-hover-action className="flex items-center gap-2">
		{onEdit && (
			<MessageActionButton
				onClick={onEdit}
				title={i18next.t("editMessage2", "Edit message")}
			>
				<EditIcon className="size-3.5" />
			</MessageActionButton>
		)}
		<MessageActionButton
			onClick={onCopy}
			title={i18next.t("copyMessage", "Copy message")}
		>
			<CopyIcon className="size-3.5" />
		</MessageActionButton>
	</span>
);

const MessageActions = ({
	feedbackEnabled,
	hasFooterContent,
	rating,
	gaveMoreFeedback,
	onThumbsUp,
	onThumbsDown,
	onFeedbackClick,
	onEdit,
	onCopy,
	readAloud,
}: {
	feedbackEnabled: boolean;
	hasFooterContent: boolean;
	rating: number;
	gaveMoreFeedback: boolean;
	onThumbsUp: () => void;
	onThumbsDown: () => void;
	onFeedbackClick: () => void;
	/** Absent when the host can't save an edit. */
	onEdit?: () => void;
	onCopy: () => void;
	readAloud?: ReactNode;
}) => (
	<div
		className={cn(
			"flex h-6 w-full flex-row items-center justify-start gap-3",
			hasFooterContent ? "mt-2" : "mt-0.5",
		)}
	>
		{feedbackEnabled && (
			<>
				<FeedbackButton
					onClick={onThumbsUp}
					isActive={rating > 0}
					variant="positive"
				>
					<ThumbsUpIcon
						className={cn("w-4 h-4", rating > 0 && "fill-current")}
					/>
				</FeedbackButton>
				<FeedbackButton
					onClick={onThumbsDown}
					isActive={rating < 0}
					variant="negative"
				>
					<ThumbsDownIcon
						className={cn("w-4 h-4", rating < 0 && "fill-current")}
					/>
				</FeedbackButton>
			</>
		)}
		{feedbackEnabled && rating !== 0 && (
			<button type="button" onClick={onFeedbackClick}>
				<Badge
					variant={gaveMoreFeedback ? "outline" : "default"}
					className="h-6 rounded-full"
				>
					{gaveMoreFeedback
						? i18next.t("feedbackProvided", "✅ Feedback provided")
						: "Provide feedback"}
				</Badge>
			</button>
		)}
		{onEdit && (
			<MessageActionButton
				onClick={onEdit}
				title={i18next.t("editMessage2", "Edit message")}
			>
				<EditIcon className="w-4 h-4" />
			</MessageActionButton>
		)}
		<MessageActionButton
			onClick={onCopy}
			title={i18next.t("copyMessage", "Copy message")}
		>
			<CopyIcon className="w-4 h-4" />
		</MessageActionButton>
		{readAloud}
	</div>
);

export const MessageComponent = memo(
	function MessageComponent({
		message,
		loading,
		loadingText,
		onMessageUpdate,
		editable,
		onReply,
		onReaction,
		interactionDisabled = false,
		appId,
		boardId,
		eventId,
		widgetSnapshots = true,
		anchoredContent,
		pending,
		layout,
		renderMenu,
	}: Readonly<MessageProps>) {
		const { t } = useTranslation("chat");
		const feedbackEnabled = useContext(ChatFeedbackEnabledContext);
		const isUser = message.inner.role === IRole.User;
		const room = layout === "room";
		const [isExpanded, setIsExpanded] = useState(false);
		const [showToggle, setShowToggle] = useState(false);
		const [fullscreenFile, setFullscreenFile] =
			useState<ProcessedAttachment | null>(null);
		const [showFeedbackDialog, setShowFeedbackDialog] = useState(false);
		const [showEditDialog, setShowEditDialog] = useState(false);
		const [showFileDialog, setShowFileDialog] = useState(false);
		const [savingReaction, setSavingReaction] = useState(false);
		const reactionUpdatePending = useRef(false);
		const [dialogSelectedFile, setDialogSelectedFile] =
			useState<ProcessedAttachment | null>(null);
		const contentRef = useRef<HTMLDivElement>(null);
		const [collapsedMaxHeight, setCollapsedMaxHeight] = useState(
			COLLAPSED_ASK_LINES * 22,
		);

		const messageContent = useMemo(() => {
			// Some providers inline reasoning into the answer as <think> blocks;
			// rendered verbatim it splices thinking mid-paragraph into the reply.
			const splitThinking = (raw: string) =>
				isUser ? { text: raw, thinking: "" } : extractThinkBlocks(raw);

			if (typeof message.inner.content === "string") {
				return {
					...splitThinking(message.inner.content),
					attachments: message.files ?? [],
				};
			}

			const text = joinContentText(message.inner.content);
			const attachments: IAttachment[] = [];

			for (const part of message.inner.content) {
				if (part.text) continue;
				if (part.image_url?.url)
					attachments.push({
						url: part.image_url.url,
						type: part.image_url.media_type ?? "image/*",
					});
				else if (part.audio_url)
					attachments.push({
						url: part.audio_url,
						type: part.media_type,
					});
				else if (part.video_url)
					attachments.push({
						url: part.video_url,
						type: part.media_type,
					});
				else if (part.document_url)
					attachments.push({
						url: part.document_url,
						type: part.media_type,
					});
			}

			const uniqueAttachments = new Map<string, IAttachment>();
			for (const attachment of [...attachments, ...(message.files ?? [])]) {
				const url =
					typeof attachment === "string" ? attachment : attachment.url;
				const existing = uniqueAttachments.get(url);
				if (!existing || typeof attachment !== "string") {
					uniqueAttachments.set(url, attachment);
				}
			}

			return {
				...splitThinking(text),
				attachments: [...uniqueAttachments.values()],
			};
		}, [message.inner.content, message.files, isUser]);

		const processedAttachments = useResolvedAttachments(
			useProcessedAttachments(messageContent.attachments),
		);

		// A long paste should not push the answer off screen. The cap is measured
		// from the rendered line height rather than assumed, and the observer stays
		// attached so the toggle disappears again if the content shrinks.
		useEffect(() => {
			if (!isUser) return;
			const el = contentRef.current;
			if (!el) return;

			const evaluate = () => {
				const lineHeight =
					Number.parseFloat(window.getComputedStyle(el).lineHeight) || 22;
				const cap = Math.round(lineHeight * COLLAPSED_ASK_LINES);
				setCollapsedMaxHeight(cap);
				setShowToggle(el.scrollHeight > cap + 4);
			};

			evaluate();
			// Collapsing caps the height of the observed element itself, so the
			// re-measure has to happen a frame after the notification rather than
			// inside it.
			return observeResize([el], evaluate);
		}, [isUser]);

		const handleFileClick = useCallback((file: ProcessedAttachment) => {
			if (file.access) return;
			// A cited page is a destination, not a file — downloading its markup is
			// never what the external-link affordance promised.
			if (file.type === "website") {
				openExternalUrl(file.url).catch((error) =>
					console.error("Opening the cited page failed:", error),
				);
			} else if (canPreviewFile(file)) {
				// Open file dialog with this file selected
				setDialogSelectedFile(file);
				setShowFileDialog(true);
			} else {
				// Download non-previewable files
				downloadFile(file);
			}
		}, []);

		const showAllAttachments = useCallback(() => {
			setDialogSelectedFile(null);
			setShowFileDialog(true);
		}, []);

		const copyToClipboard = useCallback(() => {
			if (messageContent.text) {
				navigator.clipboard
					.writeText(messageContent.text)
					.then(() => toast.success("Message copied to clipboard"))
					.catch((err) => console.error("Failed to copy message: ", err));
			}
		}, [messageContent.text]);

		const upsertFeedback = useCallback(
			async (rating: number) => {
				if (!onMessageUpdate) return;

				const currentRating = message.rating ?? 0;
				const newRating = currentRating === rating ? 0 : rating;

				try {
					await onMessageUpdate(message.id, {
						rating: newRating,
						ratingSettings:
							newRating === 0 ? undefined : message.ratingSettings,
					});

					if (newRating > 0) {
						toast.success("Thanks for the feedback! ❤️");
					} else if (newRating < 0) {
						setShowFeedbackDialog(true);
					}
				} catch (e) {
					console.error("[Chat] Failed to update feedback:", e);
					toast.error("Failed to submit feedback");
				}
			},
			[message.id, message.rating, message.ratingSettings, onMessageUpdate],
		);

		const updateReaction = useCallback(
			async (
				emoji: string,
				operation: "add" | "remove",
				replacesEmoji?: string,
			) => {
				if (!onReaction || interactionDisabled || reactionUpdatePending.current)
					return;
				reactionUpdatePending.current = true;
				setSavingReaction(true);
				try {
					if (replacesEmoji) {
						await onReaction(message, emoji, operation, replacesEmoji);
					} else {
						await onReaction(message, emoji, operation);
					}
				} catch (error) {
					console.error("[Chat] Failed to update reaction:", error);
					toast.error(t("reactionSendFailed", "Failed to send reaction"));
				} finally {
					reactionUpdatePending.current = false;
					setSavingReaction(false);
				}
			},
			[message, onReaction, interactionDisabled, t],
		);
		const toggleReaction = useCallback(
			(emoji: string) =>
				updateReaction(
					emoji,
					message.reactions?.includes(emoji) ? "remove" : "add",
				),
			[message.reactions, updateReaction],
		);
		const replaceReaction = useCallback(
			(previousEmoji: string, emoji: string) => {
				if (previousEmoji !== emoji)
					return updateReaction(emoji, "add", previousEmoji);
			},
			[updateReaction],
		);

		const replyToMessage = useCallback(() => {
			if (!onReply || interactionDisabled) return;
			const selection = window.getSelection();
			const selectedText =
				selection &&
				contentRef.current?.contains(selection.anchorNode) &&
				contentRef.current?.contains(selection.focusNode)
					? selection.toString().trim() || undefined
					: undefined;
			onReply(message, selectedText);
		}, [message, onReply, interactionDisabled]);

		const bubbleRef = useRef<HTMLDivElement | null>(null);
		// An approval or a context request is a request, not an answer: nothing to rate, copy,
		// edit, reply to or react to.
		const requestOnly =
			Boolean(message.approval || message.userContext) && !messageContent.text;
		const touchOnly = useTouchOnly();
		const [touchMenuOpen, setTouchMenuOpen] = useState(false);
		const openTouchMenu = useCallback(() => {
			setTouchMenuOpen(true);
		}, []);
		useLongPress(
			bubbleRef,
			touchOnly && !loading && !requestOnly,
			openTouchMenu,
		);

		const handleFeedbackSubmit = useCallback(
			async (data: {
				comment: string;
				includeChatHistory: boolean;
				canContact: boolean;
			}) => {
				if (!onMessageUpdate) return;

				try {
					await onMessageUpdate(message.id, {
						ratingSettings: {
							comment: data.comment.trim(),
							includeChatHistory: data.includeChatHistory,
							canContact: data.canContact,
						},
					});
					toast.success("Feedback submitted successfully!");
				} catch (e) {
					console.error("[Chat] Failed to submit feedback:", e);
					toast.error("Failed to submit feedback");
				}
			},
			[message.id, onMessageUpdate],
		);

		const handleEditSave = useCallback(
			(content: string) => {
				if (!onMessageUpdate) return;

				const trimmedContent = content.trim();
				if (trimmedContent !== (message.source_text ?? messageContent.text)) {
					onMessageUpdate(message.id, {
						inner: {
							...message.inner,
							content: trimmedContent,
						},
					});
					toast.success("Message updated successfully!");
				}
			},
			[
				messageContent.text,
				message.id,
				message.inner,
				message.source_text,
				onMessageUpdate,
			],
		);

		const gaveMoreFeedback = useMemo(() => {
			return Boolean(
				message.ratingSettings &&
					(message.ratingSettings.comment ||
						message.ratingSettings.includeChatHistory ||
						message.ratingSettings.canContact),
			);
		}, [message.ratingSettings]);

		const planSteps = useMemo(() => {
			if (isUser || !message.plan_steps) {
				return [];
			}

			return message.plan_steps.filter((step) => !isEmptyFallbackStep(step));
		}, [isUser, message.plan_steps]);

		const currentPlanStepId =
			message.current_step_id &&
			planSteps.some((step) => step.id === message.current_step_id)
				? message.current_step_id
				: undefined;

		// Anchors index into the joined text (`joinContentText`), the same derivation the event
		// processor stamps them against. Extracting <think> blocks shifts offsets, so anchors are
		// only trusted when nothing was pulled out of the text.
		const inlineSegments = useMemo(
			() =>
				isUser || messageContent.thinking
					? null
					: buildInlineSegments(
							messageContent.text,
							planSteps,
							message.widgets,
							anchoredContent,
						),
			[
				isUser,
				messageContent.text,
				messageContent.thinking,
				planSteps,
				message.widgets,
				anchoredContent,
			],
		);

		// Which segments are still moving while the turn streams: the growing text tail (not
		// necessarily the last segment — an action anchored at the end sorts after it) and the one
		// action group that can still gain steps.
		const { lastTextSegmentIndex, liveSegmentIndex, stepsInline } =
			useMemo(() => {
				let lastText = -1;
				let lastSteps = -1;
				let withCurrent = -1;
				inlineSegments?.forEach((segment, index) => {
					if (segment.steps) {
						lastSteps = index;
						if (
							currentPlanStepId &&
							segment.steps.some((step) => step.id === currentPlanStepId)
						) {
							withCurrent = index;
						}
						return;
					}
					if (segment.text !== undefined) lastText = index;
				});
				return {
					lastTextSegmentIndex: lastText,
					liveSegmentIndex: withCurrent === -1 ? lastSteps : withCurrent,
					stepsInline: lastSteps !== -1,
				};
			}, [inlineSegments, currentPlanStepId]);

		// A failed turn or a request without text has nothing to render but its card — an empty
		// prose block would still reserve a line above it.
		const hideEmptyBody =
			!isUser &&
			!loading &&
			!messageContent.text &&
			(Boolean(message.error) || requestOnly);

		// Whatever the segments do not place keeps the legacy spot after the text.
		const segmentsShown = !hideEmptyBody && inlineSegments !== null;
		const trailingWidgets = useMemo(
			() =>
				segmentsShown ? unanchoredWidgets(message.widgets) : message.widgets,
			[segmentsShown, message.widgets],
		);
		const trailingContent = segmentsShown ? undefined : anchoredContent;

		const usageStats = !isUser ? (message.usage_stats ?? []) : [];
		const hasUsageStats = usageStats.length > 0;
		const hasFooterContent =
			hasUsageStats ||
			Boolean(message.interaction) ||
			processedAttachments.length > 0 ||
			Boolean(FLOWPILOT_DEBUG_ENABLED && !isUser && message.debug_report);
		const showActions = !loading && !requestOnly;
		const openEditDialog =
			onMessageUpdate && (editable ?? !isUser)
				? () => setShowEditDialog(true)
				: undefined;
		const hasReplyAction = !room && !isUser && !requestOnly && Boolean(onReply);
		const hasSelectedReactions = Boolean(
			message.reactions?.length ||
				message.workflowReactions?.length ||
				Object.keys(message.reactionSummary ?? {}).length,
		);
		const hasCornerReactions = Boolean(
			(onReaction && !requestOnly) || hasSelectedReactions,
		);
		const readAloud = (variant: "inline" | "room" | "menu") =>
			isUser ? undefined : (
				<ReadAloudAction
					botId={message.storageBotId}
					messageId={message.id}
					text={messageContent.text}
					variant={variant}
				/>
			);

		return (
			<BotFileAssets botId={message.storageBotId}>
				<div
					data-fl-chat-message-row
					className={cn(
						"flex w-full items-start gap-1.5 sm:gap-2",
						hasCornerReactions && !hasReplyAction && !room && "pr-4",
						room && isUser && "justify-end",
					)}
					style={{
						maxWidth:
							"min(var(--fl-chat-content-width, 64rem), var(--fl-chat-wide, 46rem))",
					}}
				>
					<div
						ref={bubbleRef}
						className={cn(
							"relative min-w-0 whitespace-break-spaces transition-all duration-300 ease-in-out",
							room
								? isUser
									? "ml-auto mr-4 w-fit max-w-[85%] rounded-2xl rounded-br-md bg-muted px-3.5 py-2 text-foreground outline-none"
									: "w-full max-w-full flex-1 py-0 pr-4 pl-[calc(1rem+30px)]"
								: isUser
									? "w-full flex-1 border-l-2 py-2 pr-4 pl-3.5"
									: "w-full max-w-full flex-1 p-4 pt-2 pb-0",
							room && hasSelectedReactions && "mb-3",
						)}
						data-fl-chat-message={isUser ? "user" : "assistant"}
						tabIndex={room ? -1 : undefined}
						style={
							room
								? isUser
									? undefined
									: {
											backgroundColor:
												"var(--fl-chat-ai-message-background, var(--background))",
											color:
												"var(--fl-chat-ai-message-foreground, var(--foreground))",
										}
								: {
										backgroundColor: isUser
											? "var(--fl-chat-ask-background, transparent)"
											: "var(--fl-chat-ai-message-background, var(--background))",
										borderLeftColor: isUser ? askRuleColor(pending) : undefined,
										borderRadius: isUser
											? "0 var(--fl-chat-message-radius, 0.75rem) var(--fl-chat-message-radius, 0.75rem) 0"
											: "var(--fl-chat-message-radius, 0.75rem)",
										color: isUser
											? "var(--fl-chat-user-message-foreground, var(--foreground))"
											: "var(--fl-chat-ai-message-foreground, var(--foreground))",
										maxWidth: isUser
											? "var(--fl-chat-measure, 38rem)"
											: undefined,
									}
						}
					>
						{isUser && !room && pending?.phase === "waiting" && (
							<PendingAskRule />
						)}
						{message.interaction && (
							<MessageReference
								reference={message.interaction.target}
								label={
									message.interaction.type === "reaction"
										? message.interaction.operation === "add"
											? t(
													"addedReactionToMessage",
													"Added {{emoji}} to this message",
													{ emoji: message.interaction.emoji },
												)
											: t(
													"removedReactionFromMessage",
													"Removed {{emoji}} from this message",
													{ emoji: message.interaction.emoji },
												)
										: undefined
								}
							/>
						)}
						{isUser && !room && (
							<span className="mb-1.5 flex items-center justify-between gap-3 text-[10px] font-semibold uppercase tracking-widest text-muted-foreground/70">
								<span className="flex min-w-0 items-baseline gap-2">
									{t("asked", "Asked")}
									{pending && <PendingAskStatus pending={pending} />}
								</span>
								<span className="flex shrink-0 items-center gap-3">
									{message.thinking && (
										<ThinkingStamp value={message.thinking} />
									)}
									{showActions && (
										<AskActions
											onEdit={openEditDialog}
											onCopy={copyToClipboard}
										/>
									)}
								</span>
							</span>
						)}
						{isUser && message.pointedAt && (
							<PointedAtChip target={message.pointedAt} />
						)}
						{!isUser && !stepsInline && planSteps.length > 0 && (
							<PlanSteps
								steps={planSteps}
								currentStepId={currentPlanStepId}
								loading={loading}
							/>
						)}
						{!isUser && messageContent.thinking && (
							<ReasoningViewer
								reasoning={messageContent.thinking}
								defaultExpanded={loading}
							/>
						)}
						<div
							ref={contentRef}
							className={cn(
								"w-full max-w-full whitespace-break-spaces text-wrap text-sm leading-relaxed",
								isUser && showToggle && !isExpanded && "overflow-hidden",
							)}
							style={
								// Only clamp + fade a message that genuinely overflows. Applying
								// the mask unconditionally faded every short question.
								isUser && showToggle && !isExpanded
									? {
											maxHeight: collapsedMaxHeight,
											WebkitMaskImage:
												"linear-gradient(to bottom, #000 calc(100% - 2rem), transparent)",
											maskImage:
												"linear-gradient(to bottom, #000 calc(100% - 2rem), transparent)",
										}
									: undefined
							}
						>
							{hideEmptyBody ? null : inlineSegments ? (
								<>
									{/* Only anchored widgets or host nodes and no text yet: the same
									    dots the unsegmented empty turn shows. */}
									{loading &&
										!messageContent.text &&
										planSteps.length === 0 && (
											<ThinkingIndicator text={loadingText} />
										)}
									{inlineSegments.map((segment, index) =>
										segment.widgets ? (
											<MessageWidgets
												key={segment.key}
												widgets={segment.widgets}
												appId={appId}
												boardId={boardId}
												eventId={eventId}
												snapshots={widgetSnapshots}
												className={ANCHORED_BLOCK_CLASS}
											/>
										) : segment.content ? (
											<AnchoredContentBlock
												key={segment.key}
												entry={segment.content}
											/>
										) : segment.steps ? (
											<InlineStepGroup
												key={segment.key}
												steps={segment.steps}
												// Only the group owning the active step gets the live
												// flags. Earlier groups are frozen (anchors never move
												// backwards), so handing them the bubble's `loading`
												// would spin them at "Working…" for the whole turn.
												currentStepId={
													segment.steps.some(
														(step) => step.id === currentPlanStepId,
													)
														? currentPlanStepId
														: undefined
												}
												loading={loading && index === liveSegmentIndex}
												// …but every group stays expanded until the whole
												// turn settles, or finished groups fold away one by
												// one mid-stream and the run looks frozen.
												turnActive={loading}
											/>
										) : loading && index === lastTextSegmentIndex ? (
											<div key={segment.key} data-fl-chat-prose>
												<StreamingTextEditor
													presentation="chat"
													content={segment.text ?? ""}
												/>
											</div>
										) : (
											<div key={segment.key} data-fl-chat-prose>
												<TextEditor
													presentation="chat"
													initialContent={segment.text ?? ""}
													isMarkdown={true}
													editable={false}
												/>
											</div>
										),
									)}
									{/* The live group's header already spins; the dots only mark
									    a trailing group that is not the one still working. */}
									{loading &&
										Boolean(inlineSegments[inlineSegments.length - 1]?.steps) &&
										liveSegmentIndex !== inlineSegments.length - 1 && (
											<ThinkingIndicator />
										)}
								</>
							) : loading && !isUser && messageContent.text === "" ? (
								planSteps.length > 0 ? null : (
									<ThinkingIndicator text={loadingText} />
								)
							) : loading && !isUser && messageContent.text !== "" ? (
								<div data-fl-chat-prose>
									<StreamingTextEditor
										presentation="chat"
										content={messageContent.text}
									/>
								</div>
							) : isUser ? (
								<TextEditor
									initialContent={messageContent.text}
									isMarkdown={true}
									editable={false}
								/>
							) : (
								<div data-fl-chat-prose>
									<TextEditor
										presentation="chat"
										initialContent={messageContent.text}
										isMarkdown={true}
										editable={false}
									/>
								</div>
							)}
						</div>
						{isUser && showToggle && (
							<Button
								variant="ghost"
								size="sm"
								onClick={() => setIsExpanded(!isExpanded)}
								className="-ml-1 mt-1 h-auto gap-1 p-1 text-xs text-muted-foreground hover:text-foreground"
							>
								{isExpanded ? (
									<>
										<ChevronUp className="w-3 h-3" />
										{t("showLess", "Show less")}
									</>
								) : (
									<>
										<ChevronDown className="w-3 h-3" />
										{t("showMore", "Show more")}
									</>
								)}
							</Button>
						)}
						{!isUser && message.error && (
							<ChatMessageError error={message.error} messageId={message.id} />
						)}
						<AttachmentStrip
							files={processedAttachments}
							onFileClick={handleFileClick}
							onFullscreen={setFullscreenFile}
							onShowAll={showAllAttachments}
						/>
						{(trailingWidgets?.length ?? 0) > 0 && (
							<MessageWidgets
								widgets={trailingWidgets}
								appId={appId}
								boardId={boardId}
								eventId={eventId}
								snapshots={widgetSnapshots}
							/>
						)}
						{message.widget_documents?.length ? (
							<MessageWidgetDocuments
								documents={message.widget_documents}
								readOnly={message.widget_actions === false}
								appId={appId}
								boardId={boardId}
								eventId={eventId}
								snapshots={widgetSnapshots}
							/>
						) : null}
						{message.approval && (
							<ChatApprovalCard approval={message.approval} />
						)}
						{message.userContext && (
							<UserContextCard context={message.userContext} />
						)}
						{trailingContent?.map((entry) => (
							<AnchoredContentBlock key={entry.key} entry={entry} />
						))}
						{!isUser && (message.app_refs?.length ?? 0) > 0 && (
							<AppReferences appIds={message.app_refs ?? []} />
						)}
						{hasUsageStats && (
							<UsageStats stats={usageStats} className="mt-2" />
						)}
						{FLOWPILOT_DEBUG_ENABLED && !isUser && message.debug_report && (
							<AgentDebugReport report={message.debug_report} />
						)}
						{touchOnly && !loading && touchMenuOpen && (
							<MessageTouchMenu
								anchorRef={bubbleRef}
								open={touchMenuOpen}
								onOpenChange={setTouchMenuOpen}
								align={isUser ? "end" : "start"}
								reactions={message.reactions}
								onToggleReaction={
									onReaction && !interactionDisabled
										? toggleReaction
										: undefined
								}
								disabled={savingReaction || interactionDisabled}
								onReply={
									onReply && !interactionDisabled ? replyToMessage : undefined
								}
								onCopy={copyToClipboard}
								onEdit={openEditDialog}
								extra={
									<>
										{readAloud("menu")}
										{renderMenu?.(message)}
									</>
								}
							/>
						)}
						{room && showActions && (
							<RoomMessageActions
								align={isUser ? "end" : "start"}
								disabled={interactionDisabled}
								onReply={
									onReply && !interactionDisabled ? replyToMessage : undefined
								}
								onEdit={openEditDialog}
								onCopy={copyToClipboard}
								readAloud={readAloud("room")}
								menu={renderMenu?.(message)}
							/>
						)}
						{!room && !isUser && showActions && (
							<MessageActions
								feedbackEnabled={feedbackEnabled}
								hasFooterContent={hasFooterContent}
								rating={message.rating ?? 0}
								gaveMoreFeedback={gaveMoreFeedback}
								onThumbsUp={() => upsertFeedback(1)}
								onThumbsDown={() => upsertFeedback(-1)}
								onFeedbackClick={() => setShowFeedbackDialog(true)}
								onEdit={openEditDialog}
								onCopy={copyToClipboard}
								readAloud={readAloud("inline")}
							/>
						)}
						{hasCornerReactions && (
							<div
								data-fl-chat-reaction-corner
								className={cn(
									"absolute z-10 flex items-center justify-end gap-1.5",
									room ? "-bottom-3 right-2" : "-bottom-4 -right-4",
								)}
							>
								<MessageReactions
									reactions={message.reactions}
									workflowReactions={message.workflowReactions}
									summaries={message.reactionSummary}
									onToggle={onReaction ? toggleReaction : undefined}
									onReplace={onReaction ? replaceReaction : undefined}
									disabled={loading || savingReaction || interactionDisabled}
									alignEnd
									className="m-0 flex-nowrap"
								/>
								{onReaction && !hasSelectedReactions && (
									<div data-fl-chat-hover-action className="flex shrink-0">
										<MessageReactionPicker
											reactions={message.reactions}
											onToggle={toggleReaction}
											disabled={
												loading || savingReaction || interactionDisabled
											}
											triggerClassName="rounded-full border border-border bg-popover shadow-sm"
										/>
									</div>
								)}
							</div>
						)}
					</div>
					{hasReplyAction && (
						<div
							data-fl-chat-message-actions
							data-fl-chat-hover-action
							className="flex shrink-0 flex-col gap-0.5 pt-1 text-muted-foreground"
						>
							{!isUser && onReply && (
								<button
									type="button"
									title={t("replyToMessage", "Reply to message")}
									aria-label={t("replyToMessage", "Reply to message")}
									disabled={loading || interactionDisabled}
									onClick={replyToMessage}
									className="inline-flex size-8 items-center justify-center rounded-md transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50"
								>
									<ReplyIcon className="size-4" />
								</button>
							)}
						</div>
					)}
				</div>
				{fullscreenFile && (
					<Dialog
						open={!!fullscreenFile}
						onOpenChange={() => setFullscreenFile(null)}
					>
						<DialogContent
							showCloseButton={false}
							className="w-dvw h-dvh max-w-none! max-h-none! p-0 gap-0 overflow-hidden bg-black text-white border-0 rounded-none top-[50%]! left-[50%]! translate-x-[-50%]! translate-y-[-50%]!"
						>
							<div className="relative w-full h-full flex flex-col">
								<div
									className="absolute top-0 left-0 right-0 z-10 flex items-center justify-between gap-2 px-3 pb-6 bg-linear-to-b from-black/80 to-transparent pointer-events-none"
									style={{
										paddingTop:
											"calc(var(--fl-safe-top, env(safe-area-inset-top, 0px)) + 0.75rem)",
									}}
								>
									<p className="min-w-0 flex-1 text-white text-sm font-medium truncate">
										{getDisplayFileName(fullscreenFile.name)}
									</p>
									<DialogClose asChild>
										<Button
											variant="ghost"
											size="icon"
											className="pointer-events-auto size-10 shrink-0 rounded-full bg-black/40 text-white hover:bg-black/60 hover:text-white"
										>
											<XIcon className="size-5" />
											<span className="sr-only">{t("close", "Close")}</span>
										</Button>
									</DialogClose>
								</div>
								<div
									className="flex-1 min-h-0 flex items-center justify-center w-full"
									style={{
										paddingBottom:
											"var(--fl-safe-bottom, env(safe-area-inset-bottom, 0px))",
									}}
								>
									<FileDialogPreview file={fullscreenFile} />
								</div>
							</div>
						</DialogContent>
					</Dialog>
				)}
				<FullscreenEditDialog
					appId={appId}
					open={showEditDialog}
					onOpenChange={setShowEditDialog}
					content={message.source_text ?? messageContent.text}
					onSave={handleEditSave}
				/>
				<FeedbackDialog
					open={showFeedbackDialog}
					onOpenChange={setShowFeedbackDialog}
					initialComment={message.ratingSettings?.comment ?? ""}
					initialIncludeChatHistory={
						message.ratingSettings?.includeChatHistory ?? false
					}
					initialCanContact={message.ratingSettings?.canContact ?? false}
					onSubmit={handleFeedbackSubmit}
				/>
				{processedAttachments.length > 0 && (
					<FileDialog
						files={processedAttachments}
						handleFileClick={handleFileClick}
						open={showFileDialog}
						onOpenChange={setShowFileDialog}
						initialSelectedFile={dialogSelectedFile}
						trigger={null}
					/>
				)}
			</BotFileAssets>
		);
	},
	(prev, next) => {
		return (
			prev.message.inner.content === next.message.inner.content &&
			prev.message.storageBotId === next.message.storageBotId &&
			prev.message.files === next.message.files &&
			prev.message.rating === next.message.rating &&
			prev.message.reactions === next.message.reactions &&
			prev.message.workflowReactions === next.message.workflowReactions &&
			prev.message.interaction === next.message.interaction &&
			prev.message.ratingSettings === next.message.ratingSettings &&
			prev.message.plan_steps === next.message.plan_steps &&
			prev.message.current_step_id === next.message.current_step_id &&
			prev.message.usage_stats === next.message.usage_stats &&
			prev.message.debug_report === next.message.debug_report &&
			prev.message.app_refs === next.message.app_refs &&
			prev.message.widgets === next.message.widgets &&
			prev.message.widget_documents === next.message.widget_documents &&
			prev.message.widget_actions === next.message.widget_actions &&
			prev.message.error === next.message.error &&
			prev.message.approval === next.message.approval &&
			prev.message.userContext === next.message.userContext &&
			prev.message.userContextDerived === next.message.userContextDerived &&
			prev.appId === next.appId &&
			prev.boardId === next.boardId &&
			prev.eventId === next.eventId &&
			prev.loading === next.loading &&
			prev.loadingText === next.loadingText &&
			prev.widgetSnapshots === next.widgetSnapshots &&
			prev.anchoredContent === next.anchoredContent &&
			prev.pending?.phase === next.pending?.phase &&
			prev.pending?.since === next.pending?.since &&
			prev.layout === next.layout &&
			prev.renderMenu === next.renderMenu &&
			prev.onMessageUpdate === next.onMessageUpdate &&
			prev.editable === next.editable &&
			prev.onReply === next.onReply &&
			prev.onReaction === next.onReaction &&
			prev.interactionDisabled === next.interactionDisabled
		);
	},
);
MessageComponent.displayName = "MessageComponent";
