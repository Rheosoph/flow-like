import { create } from "zustand";

/**
 * Phone presentation of the app pages a bot opens in a chat: which page fills the screen, and the
 * latest still of each page for its card in the reply. Desktop shows pages inline and ignores it.
 */
interface InlineAppPageStageState {
	/** The page filling the screen, or null while the chat shows. */
	stagedPageId: string | null;
	/** Object URLs of the latest capture per page, keyed by `inlineAppPagePreviewKey`. */
	previews: Readonly<Record<string, string>>;
	/** The one chat body that draws the stage, when several are mounted at once. */
	hostOwner: string | null;
}

export const useInlineAppPageStage = create<InlineAppPageStageState>(() => ({
	stagedPageId: null,
	previews: {},
	hostOwner: null,
}));

export function stageInlineAppPage(pageId: string) {
	useInlineAppPageStage.setState({ stagedPageId: pageId });
}

export function unstageInlineAppPage(pageId?: string) {
	useInlineAppPageStage.setState((state) =>
		pageId === undefined || state.stagedPageId === pageId
			? { stagedPageId: null }
			: state,
	);
}

export function claimInlineAppPageStageHost(owner: string) {
	useInlineAppPageStage.setState((state) =>
		state.hostOwner === null ? { hostOwner: owner } : state,
	);
}

export function releaseInlineAppPageStageHost(owner: string) {
	useInlineAppPageStage.setState((state) =>
		state.hostOwner === owner ? { hostOwner: null } : state,
	);
}

export function inlineAppPagePreviewKey(
	appId: string,
	eventId?: string | null,
) {
	return `${appId}:${eventId ?? ""}`;
}

/** Keeps the newest capture of a page as its still; the URL it replaces is released. */
export function rememberAppPagePreview(
	appId: string,
	eventId: string | null | undefined,
	image: Blob,
) {
	if (typeof URL === "undefined" || typeof URL.createObjectURL !== "function")
		return;
	const key = inlineAppPagePreviewKey(appId, eventId);
	const url = URL.createObjectURL(image);
	const previous = useInlineAppPageStage.getState().previews[key];
	useInlineAppPageStage.setState((state) => ({
		previews: { ...state.previews, [key]: url },
	}));
	if (previous) URL.revokeObjectURL(previous);
}

export function useAppPagePreview(appId: string, eventId?: string | null) {
	return useInlineAppPageStage(
		(state) => state.previews[inlineAppPagePreviewKey(appId, eventId)],
	);
}
