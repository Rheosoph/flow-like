import { create } from "zustand";
import type { ILogMetadata } from "../lib/schema/flow/log-metadata";

export type BoardOpenTarget =
	| { kind: "page"; pageId: string }
	| { kind: "run"; run: ILogMetadata };

export interface BoardOpenRequest {
	appId: string;
	boardId: string;
	target: BoardOpenTarget;
}

interface BoardOpenRequestState {
	request: BoardOpenRequest | null;
	/** The board that matches opens the target once it is loaded, then clears the request. */
	requestOpen: (request: BoardOpenRequest) => void;
	clear: (request: BoardOpenRequest) => void;
}

/** Lets surfaces outside the board (the palette) open a page tab or a run on it. */
export const useBoardOpenRequest = create<BoardOpenRequestState>()((set) => ({
	request: null,
	requestOpen: (request) => set({ request }),
	clear: (request) =>
		set((state) => (state.request === request ? { request: null } : state)),
}));

export function boardHref(appId: string, boardId: string): string {
	return `/flow?${new URLSearchParams({ id: boardId, app: appId })}`;
}
