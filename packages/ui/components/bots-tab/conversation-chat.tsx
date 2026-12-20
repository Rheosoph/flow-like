"use client";

import { useTranslation } from "@flow-like/locales";
import { type ReactNode, useCallback, useMemo, useRef } from "react";
import type { ConversationActivity } from "../../hooks/use-conversation-activity";
import { useConversationReplyDrafts } from "../../hooks/use-conversation-reply-drafts";
import { useDictation } from "../../hooks/use-dictation";
import { useSmoothTexts } from "../../hooks/use-smooth-text";
import { IRole } from "../../lib/schema/llm/history";
import { GLOBAL_CHAT_APP_ID } from "../../state/global-chat/global-chat-db";
import {
	MentionReaderContext,
	PlainUnresolvedMentionsContext,
} from "../editor/ui/mention-node-static";
import type { IChatRef } from "../interfaces/chat-default/chat";
import type { IChatGroup } from "../interfaces/chat-default/chat";
import type { IMessage } from "../interfaces/chat-default/chat-db";
import { ChatSurface } from "../interfaces/chat-default/chat-surface";
import type { ISendMessageFunction } from "../interfaces/chat-default/chatbox";
import { ChatFeedbackEnabledContext } from "../interfaces/chat-default/message";
import { MessageVoicesProvider } from "../interfaces/chat-default/message-read-aloud";
import { Button } from "../ui/button";
import { BotNoteChip } from "./bot-note-chip";
import { ConversationActivityLine } from "./conversation-activity-line";
import {
	HistoryState,
	MailSentLine,
	type PendingSend,
	type PendingSendActions,
	PendingStatus,
	SpeakerLine,
	type ThreadContext,
	type ThreadHistory,
	ThreadNote,
} from "./conversation-messages";
import { isSelfPrincipal } from "./crew-model";
import { DiscussionProposalCard } from "./discussion-proposal";
import { discussionEstimate, grantFor } from "./discussion-proposal-model";
import {
	DiscussionEnd,
	DiscussionHeader,
	DiscussionRoundTrack,
} from "./discussion-thread";
import { discussionPlaces, roomDiscussions } from "./discussion-thread-model";
import type { ConversationBlock, ConversationMessage } from "./fold-entries";
import { type Mentionable, inlineMentions, mentionedIn } from "./mentions";
import { MessageMarkLine, MessageMenu } from "./message-marks";
import { roomChatMessage } from "./room-message-body";
import { TeamRequestChips } from "./team-request-chips";
import type { TeamTagOption } from "./team-tag-model";
import { useRoomAttachments } from "./use-room-attachments";
import { useRoomRunWidgetAction } from "./use-room-widget-action";

const NO_BOTS: ConversationActivity["bots"] = [];
const NO_TYPING: ConversationActivity["typing"] = [];

interface DraftShell {
	messageId: string;
	senderId: string;
	replyTo: string;
}

const shellKey = (drafts: readonly DraftShell[]) =>
	drafts
		.map(({ messageId, senderId, replyTo }) =>
			[messageId, senderId, replyTo].join("\u0000"),
		)
		.join("\n");

/**
 * The blocks with every reply a host is still writing appended as a message of its sender. The
 * group key is the one the stored message will get, so the speaker line stays mounted when the
 * stored message takes the draft's place.
 */
function withDrafts(
	blocks: readonly ConversationBlock[],
	drafts: readonly DraftShell[],
	lastTime: number,
): readonly ConversationBlock[] {
	if (drafts.length === 0) return blocks;
	const out = [...blocks];
	drafts.forEach(({ messageId, senderId, replyTo }, index) => {
		const time = lastTime + 1 + index;
		const message: ConversationMessage = {
			type: "message",
			id: messageId,
			senderId,
			mine: false,
			createdAt: new Date(time).toISOString(),
			time,
			content: { kind: "text", text: "" },
			...(replyTo ? { replyTo } : {}),
			mentions: [],
			edited: false,
			reactions: [],
		};
		const last = out.at(-1);
		if (last?.type === "group" && last.senderId === senderId && !last.mine) {
			out[out.length - 1] = { ...last, messages: [...last.messages, message] };
		} else {
			out.push({
				type: "group",
				key: `group:${messageId}`,
				senderId,
				mine: false,
				messages: [message],
			});
		}
	});
	return out;
}

/**
 * A room or exchange on the standard chat surface: the same list, message components, composer and
 * hover actions as a bot's own chat. What a group adds rides in `IChatGroup`: a speaker line where
 * the speaker changes, notes between messages, pin and star marks, a star/pin/delete menu and the
 * `@` picker.
 */
export function ConversationChat({
	blocks: storedBlocks,
	pending,
	thread,
	history,
	sends,
	placeholder,
	disabledReason,
	mentionables,
	teamTags,
	activity,
	onSend,
	onAllowDiscussion,
}: Readonly<{
	blocks: readonly ConversationBlock[];
	pending: readonly PendingSend[];
	thread: ThreadContext;
	history: ThreadHistory;
	sends: PendingSendActions;
	placeholder: string;
	disabledReason?: string | null;
	mentionables?: readonly Mentionable[];
	teamTags?: readonly TeamTagOption[];
	activity?: ConversationActivity;
	onSend: (
		text: string,
		mentions: string[],
		replyTo?: string,
		files?: readonly File[],
	) => void;
	/** Allows the longer discussion a bot's message proposes, as the reader's next message. */
	onAllowDiscussion?: (proposal: ConversationMessage, rounds: number) => void;
}>) {
	const { t } = useTranslation("bots");
	const chatRef = useRef<IChatRef>(null);
	const { directory, actions, marks, readOnly } = thread;
	const conversationId = thread.conversation.id;
	const voicePin = useCallback(
		(botId: string | undefined) => (botId ? directory(botId).ttsModel : null),
		[directory],
	);

	const drafts = useConversationReplyDrafts(conversationId);
	const { live, lastTime } = useMemo(() => {
		const stored = new Set<string>();
		let latest = 0;
		for (const block of storedBlocks) {
			if (block.type !== "group") continue;
			for (const message of block.messages) {
				stored.add(message.id);
				latest = Math.max(latest, message.time);
			}
		}
		return {
			live: drafts.filter((draft) => !stored.has(draft.messageId)),
			lastTime: latest,
		};
	}, [storedBlocks, drafts]);
	const liveKey = shellKey(live);
	// biome-ignore lint/correctness/useExhaustiveDependencies: the key says when a shell changes; the text of a draft does not
	const liveShells = useMemo(
		() =>
			live.map(({ messageId, senderId, replyTo }) => ({
				messageId,
				senderId,
				replyTo,
			})),
		[liveKey],
	);
	const blocks = useMemo(
		() => withDrafts(storedBlocks, liveShells, lastTime),
		[storedBlocks, liveShells, lastTime],
	);
	const draftIds = useMemo(
		() => new Set(liveShells.map((shell) => shell.messageId)),
		[liveShells],
	);
	const draftSenders = useMemo(
		() => new Set(liveShells.map((shell) => shell.senderId)),
		[liveShells],
	);
	const writing = useMemo(
		() =>
			new Map(
				live
					.filter((draft) => draft.state !== "done")
					.map((draft) => [draft.messageId, draft.text]),
			),
		[live],
	);
	const smooth = useSmoothTexts(writing);

	const errorTitle = t("crew.messages.errorTitle", "Couldn't answer");
	const sealed = t("crew.messages.encrypted", "Encrypted message");
	const unsupported = t(
		"crew.messages.unsupported",
		"Message this app can't show",
	);
	const editedLabel = t("crew.messages.edited", "(edited)");

	const allMessages = useMemo(
		() =>
			blocks.flatMap((block) => (block.type === "group" ? block.messages : [])),
		[blocks],
	);
	const attachments = useRoomAttachments(conversationId, allMessages);
	const runWidgetAction = useRoomRunWidgetAction();
	const encrypted = thread.conversation.encryption === "e2e";
	const chatConfig = useMemo(
		() => ({ allow_file_upload: !readOnly && !encrypted }),
		[readOnly, encrypted],
	);
	const dictate = useDictation({ enabled: !readOnly, encrypted });
	const mentionCandidates = useMemo(
		() =>
			thread.conversation.members.flatMap(({ principal_id }) => {
				const member = directory(principal_id);
				return member.isResolved
					? [{ id: principal_id, name: member.name }]
					: [];
			}),
		[thread.conversation.members, directory],
	);
	const othersBots = useMemo(
		() =>
			thread.conversation.members.some(({ principal_id }) => {
				const member = directory(principal_id);
				return member.isBot && !isSelfPrincipal(member.ownerId, thread.me);
			}),
		[thread.conversation.members, directory, thread.me],
	);

	const botIds = useMemo(
		() =>
			new Set(
				thread.conversation.members
					.filter((member) => member.kind === "bot")
					.map((member) => member.principal_id),
			),
		[thread.conversation.members],
	);
	const discussions = useMemo(
		() =>
			discussionPlaces(
				roomDiscussions(
					allMessages.filter(
						(message) => !message.approval && !message.userContext,
					),
					(id) => botIds.has(id) || directory(id).isBot,
				),
			),
		[allMessages, botIds, directory],
	);
	const activityBots = activity?.bots;
	const workingBots = useMemo(
		() =>
			new Set([
				...draftSenders,
				...(activityBots ?? []).map((bot) => bot.botId),
			]),
		[activityBots, draftSenders],
	);

	const { messages, byId, headers, trailing, runStarts, lastMine } =
		useMemo(() => {
			const list: ConversationMessage[] = [];
			const heads = new Map<
				string,
				{ notes: ReactNode[]; speaker?: ReactNode }
			>();
			const starts = new Set<string>();
			let notes: ReactNode[] = [];
			for (const block of blocks) {
				if (block.type !== "group") {
					notes.push(
						<ThreadNote key={block.key} block={block} thread={thread} />,
					);
					continue;
				}
				block.messages.forEach((message, index) => {
					const lead = notes;
					notes = [];
					const speaker =
						index === 0 && !block.mine ? (
							<SpeakerLine
								key={`s:${block.key}`}
								block={block}
								thread={thread}
							/>
						) : undefined;
					if (lead.length > 0 || speaker)
						heads.set(message.id, { notes: lead, speaker });
					if (index === 0 || lead.length > 0) starts.add(message.id);
					list.push(message);
				});
			}
			const known = new Map(list.map((message) => [message.id, message]));
			const you = t("crew.you", "You");
			const chat = list.map((message) =>
				roomChatMessage(message, conversationId, {
					errorTitle,
					ownBot: isSelfPrincipal(
						directory(message.senderId).ownerId,
						thread.me,
					),
					editedLabel,
					reactorName: (id) => (directory(id).isMe ? you : directory(id).name),
					replyTarget: message.replyTo ? known.get(message.replyTo) : undefined,
					files: attachments.get(message.id),
					storageBotId: directory(message.senderId).isBot
						? message.senderId
						: undefined,
					notice: message.content.kind === "sealed" ? sealed : unsupported,
					mentions: message.mentions.map((id) => ({
						id,
						name: directory(id).name,
					})),
					mentionCandidates,
				}),
			);
			return {
				messages: chat,
				byId: new Map(list.map((message) => [message.id, message])),
				headers: heads,
				trailing: notes,
				runStarts: starts,
				lastMine: list.at(-1)?.mine,
			};
		}, [
			blocks,
			thread,
			conversationId,
			directory,
			mentionCandidates,
			errorTitle,
			editedLabel,
			sealed,
			unsupported,
			attachments,
			t,
		]);

	const shownMessages = useMemo(() => {
		if (live.length === 0) return messages;
		const drafted = new Map(live.map((draft) => [draft.messageId, draft]));
		return messages.map((message) => {
			const draft = drafted.get(message.id);
			if (!draft) return message;
			const text =
				draft.state === "done" ? draft.text : (smooth.get(message.id) ?? "");
			return {
				...message,
				live: draft.state !== "done",
				inner: { ...message.inner, content: text },
				source_text: text,
			};
		});
	}, [messages, live, smooth]);

	const pendingMessages = useMemo<IMessage[]>(
		() =>
			pending.map((send, index) => {
				const target = send.replyTo ? byId.get(send.replyTo) : undefined;
				return {
					id: send.messageId,
					appId: GLOBAL_CHAT_APP_ID,
					sessionId: conversationId,
					inner: {
						role: IRole.User,
						content: inlineMentions(
							send.text,
							(send.mentions ?? []).map((id) => ({
								id,
								name: directory(id).name,
							})),
							mentionCandidates,
						),
					},
					source_text: send.text,
					...(target?.content.kind === "text"
						? {
								interaction: {
									type: "reply" as const,
									target: {
										messageId: target.id,
										role: target.mine ? IRole.User : IRole.Assistant,
										text: target.content.text,
									},
								},
							}
						: {}),
					files: [],
					timestamp: Number.MAX_SAFE_INTEGER - pending.length + index,
				};
			}),
		[pending, conversationId, byId, directory, mentionCandidates],
	);

	const firstPendingId = pending[0]?.messageId;
	const lastWasOthers = lastMine === false;

	const olderButton = history.hasOlder && (
		<div key="older" className="flex justify-center">
			<Button
				type="button"
				variant="ghost"
				size="sm"
				disabled={history.loadingOlder}
				onClick={history.onLoadOlder}
			>
				{history.loadingOlder
					? t("crew.messages.loadingOlder", "Loading…")
					: t("crew.messages.loadOlder", "Load older messages")}
			</Button>
		</div>
	);

	const group = useMemo<IChatGroup>(
		() => ({
			layout: "room",
			runStart: (message) =>
				runStarts.has(message.id) ||
				(message.id === firstPendingId && lastWasOthers),
			renderMessageHeader: (message, index) => {
				const lead = headers.get(message.id);
				const older = index === 0 ? olderButton : null;
				const place = discussions.get(message.id);
				const opens = place?.opens ? place.discussion : undefined;
				const pinner = marks.pinnedBy.get(message.id);
				const starred = marks.starred.has(message.id);
				const marked = Boolean(pinner) || starred;
				const source = byId.get(message.id);
				const mailedTo = source?.mailedTo;
				const note = source?.note;
				const teams = source?.teams;
				if (
					!lead &&
					!older &&
					!marked &&
					!mailedTo &&
					!note &&
					!teams &&
					!opens
				)
					return null;
				return (
					<div className="mb-1.5 flex flex-col gap-3">
						{older}
						{lead?.notes}
						{opens && (
							<DiscussionHeader discussion={opens} directory={directory} />
						)}
						{lead?.speaker}
						{marked && (
							<MessageMarkLine
								pinnedBy={pinner && thread.text.senderLabel(pinner)}
								starred={starred}
								mine={Boolean(byId.get(message.id)?.mine)}
							/>
						)}
						{mailedTo && <MailSentLine to={mailedTo} />}
						{teams && source && (
							<TeamRequestChips teamIds={teams} mine={source.mine} />
						)}
						{note && source && (
							<BotNoteChip
								note={note}
								botId={source.senderId}
								conversationId={conversationId}
								directory={directory}
								me={thread.me}
							/>
						)}
					</div>
				);
			},
			renderMessageMenu: readOnly
				? undefined
				: (message) => {
						const source = byId.get(message.id);
						if (!source || draftIds.has(message.id)) return null;
						const starred = marks.starred.has(source.id);
						const pinned = marks.pinnedBy.has(source.id);
						return (
							<MessageMenu
								starred={starred}
								pinned={pinned}
								onStar={() => actions.star(source.id, !starred)}
								onPin={() => actions.pin(source.id, !pinned)}
								onDelete={
									source.mine
										? () => actions.requestDelete(source.id)
										: undefined
								}
							/>
						);
					},
			renderMessageFooter: (message) => {
				const source = byId.get(message.id);
				if (!source) return null;
				const drafting = draftIds.has(source.id);
				const place = discussions.get(source.id);
				const proposal = drafting ? undefined : source.discussionProposal;
				if (!place && !proposal) return null;
				const granted = proposal && grantFor(allMessages, source.id);
				return (
					<div className="pr-4 pl-11.5">
						{place && <DiscussionRoundTrack place={place} />}
						{proposal && (
							<DiscussionProposalCard
								botName={directory(source.senderId).name}
								rounds={proposal.rounds}
								reason={proposal.reason}
								estimate={discussionEstimate(
									allMessages,
									source.id,
									proposal.rounds,
								)}
								allowedBy={
									granted && {
										name: directory(granted.senderId).isMe
											? null
											: directory(granted.senderId).name,
										rounds: granted.rounds,
									}
								}
								limited={othersBots}
								onAllow={
									readOnly || disabledReason || !onAllowDiscussion
										? undefined
										: () => onAllowDiscussion(source, proposal.rounds)
								}
							/>
						)}
						{place?.ends && !drafting && (
							<DiscussionEnd
								place={place}
								directory={directory}
								active={workingBots}
							/>
						)}
					</div>
				);
			},
			mentionables,
			teamTags,
			placeholder: disabledReason ?? placeholder,
			composerDisabled: Boolean(disabledReason),
			editable: (message) =>
				!readOnly &&
				Boolean(byId.get(message.id)?.mine) &&
				byId.get(message.id)?.content.kind === "text",
		}),
		[
			runStarts,
			firstPendingId,
			lastWasOthers,
			headers,
			olderButton,
			readOnly,
			byId,
			draftIds,
			actions,
			marks,
			thread.text,
			thread.me,
			directory,
			conversationId,
			mentionables,
			teamTags,
			placeholder,
			disabledReason,
			allMessages,
			othersBots,
			onAllowDiscussion,
			discussions,
			workingBots,
		],
	);

	const react = useCallback(
		async (message: IMessage, emoji: string, op: "add" | "remove") => {
			actions.react(message.id, emoji, op);
		},
		[actions],
	);

	const update = useCallback(
		async (messageId: string, updates: Partial<IMessage>) => {
			const content = updates.inner?.content;
			if (typeof content === "string") {
				await actions.edit(messageId, content).catch(() => undefined);
			}
		},
		[actions],
	);

	const stopTyping = activity?.stopTyping;
	const send = useCallback<ISendMessageFunction>(
		async (content, files, _tools, _audio, interaction) => {
			stopTyping?.();
			onSend(
				content,
				mentionedIn(content, mentionables ?? []),
				interaction?.type === "reply"
					? interaction.target.messageId
					: undefined,
				files,
			);
		},
		[mentionables, onSend, stopTyping],
	);

	const empty =
		blocks.length === 0 && pending.length === 0 && !history.hasOlder;
	const inline = (
		<div className="flex flex-col gap-3">
			{messages.length === 0 && olderButton}
			{trailing}
			{pending.map((item) => (
				<PendingStatus
					key={item.messageId}
					send={item}
					actions={sends}
					retryDisabled={readOnly}
				/>
			))}
			<HistoryState history={{ ...history, isLoading: false }} empty={empty} />
		</div>
	);

	return (
		<MentionReaderContext.Provider value={thread.me ?? null}>
			<PlainUnresolvedMentionsContext.Provider value={true}>
				<ChatFeedbackEnabledContext.Provider value={false}>
					<MessageVoicesProvider
						pinOf={voicePin}
						localOnly={thread.conversation.encryption === "e2e"}
					>
						<ChatSurface
							chatRef={chatRef}
							loading={history.isLoading}
							runWidgetAction={runWidgetAction}
							sessionId={conversationId}
							config={chatConfig}
							messages={[...shownMessages, ...pendingMessages]}
							onSendMessage={send}
							onMessageReaction={readOnly ? undefined : react}
							onMessageUpdate={readOnly ? undefined : update}
							inlineContent={inline}
							inlinePrompt={
								<ConversationActivityLine
									bots={activity?.bots ?? NO_BOTS}
									typing={activity?.typing ?? NO_TYPING}
									drafting={draftSenders}
									directory={directory}
								/>
							}
							onDraftChange={activity?.notifyTyping}
							dictate={dictate}
							group={group}
						/>
					</MessageVoicesProvider>
				</ChatFeedbackEnabledContext.Provider>
			</PlainUnresolvedMentionsContext.Provider>
		</MentionReaderContext.Provider>
	);
}
