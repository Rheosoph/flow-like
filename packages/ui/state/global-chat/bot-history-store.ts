import { create } from "zustand";
import { compareInboxCursors } from "../../lib/inbox-cursor";
import type { IBotNoteRef } from "../backend-state/bot-state";
import type { TranscriptPage } from "./bot-history";

/** Where a bot chat on screen sits in its history. */
export interface BotHistoryView {
	/** The `to_seq` that loads the page before the oldest message shown; null at the start. */
	olderTo: number | null;
	/** True when the screen shows a window around a jump, not the newest messages. */
	windowed: boolean;
	seqs: Record<string, number>;
	/** Cursor of the newest entry loaded, where pushed entries continue. */
	cursor: string | null;
}

/** A "New topic" marker written in this session, listed before its summary exists. */
export interface NewTopicMark {
	seq: number;
	title: string | null;
	at: number;
}

/** Views and topic marks are kept per chat, by its global chat session id (`bot:<botId>[@<chat>]`). */
interface BotHistoryState {
	views: Record<string, BotHistoryView>;
	topics: Record<string, NewTopicMark[]>;
	/**
	 * Notes of pushed bot replies by the message they answer. A reply the chat streamed stays on
	 * screen under its own id, so its chip reads the note through the message it answered.
	 */
	replyNotes: Record<string, IBotNoteRef>;
	noteTopic: (chat: string, mark: NewTopicMark) => void;
	noteReply: (answeredId: string, note: IBotNoteRef) => void;
	show: (chat: string, page: TranscriptPage, windowed: boolean) => void;
	prepend: (chat: string, page: TranscriptPage) => void;
	note: (chat: string, messageId: string, seq: number) => void;
	advance: (chat: string, cursor: string) => void;
	/** Drops a deleted chat's view and topic marks. */
	forget: (chat: string) => void;
}

export const useBotHistoryStore = create<BotHistoryState>((set) => ({
	views: {},
	topics: {},
	replyNotes: {},
	noteReply: (answeredId, note) =>
		set((state) => ({
			replyNotes: { ...state.replyNotes, [answeredId]: note },
		})),
	noteTopic: (chat, mark) =>
		set((state) => ({
			topics: {
				...state.topics,
				[chat]: [...(state.topics[chat] ?? []), mark],
			},
		})),
	show: (chat, page, windowed) =>
		set((state) => ({
			views: {
				...state.views,
				[chat]: {
					olderTo: page.olderTo,
					windowed,
					seqs: page.seqs,
					cursor: page.newestCursor,
				},
			},
		})),
	prepend: (chat, page) =>
		set((state) => {
			const view = state.views[chat];
			return {
				views: {
					...state.views,
					[chat]: {
						olderTo: page.olderTo,
						windowed: view?.windowed ?? false,
						seqs: { ...page.seqs, ...view?.seqs },
						cursor: view?.cursor ?? page.newestCursor,
					},
				},
			};
		}),
	note: (chat, messageId, seq) =>
		set((state) => {
			const view = state.views[chat];
			if (!view) return state;
			return {
				views: {
					...state.views,
					[chat]: { ...view, seqs: { ...view.seqs, [messageId]: seq } },
				},
			};
		}),
	advance: (chat, cursor) =>
		set((state) => {
			const view = state.views[chat];
			if (
				!view ||
				(view.cursor && compareInboxCursors(cursor, view.cursor) <= 0)
			)
				return state;
			return {
				views: { ...state.views, [chat]: { ...view, cursor } },
			};
		}),
	forget: (chat) =>
		set((state) => {
			if (!(chat in state.views) && !(chat in state.topics)) return state;
			const { [chat]: _view, ...views } = state.views;
			const { [chat]: _topics, ...topics } = state.topics;
			return { views, topics };
		}),
}));
