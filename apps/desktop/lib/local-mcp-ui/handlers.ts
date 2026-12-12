import type { IBackendState } from "@flow-like/flow-like-ui/state/backend-state";
import type { QueryClient } from "@tanstack/react-query";
import { deployHandlers } from "./deploy";
import { deviceHandlers } from "./devices";
import { profileHandlers } from "./profiles";
import { setupHandlers } from "./setup";

/** What a handler for a local MCP request gets from the main window. */
export interface LocalMcpUiContext {
	readonly backend: IBackendState;
	readonly queryClient: QueryClient;
	/** Bearer token of the signed-in hub session, when there is one. */
	readonly accessToken?: string;
	/** Aborted when the MCP call's deadline passes. */
	readonly signal: AbortSignal;
}

/**
 * Runs one operation the desktop's local MCP server asked the window for and returns its
 * JSON-serializable result; a thrown error's message goes back to the agent.
 */
export type LocalMcpUiHandler = (
	args: Record<string, unknown>,
	context: LocalMcpUiContext,
) => Promise<unknown>;

export const LOCAL_MCP_UI_HANDLERS: Readonly<
	Record<string, LocalMcpUiHandler>
> = {
	...deviceHandlers,
	...deployHandlers,
	...profileHandlers,
	...setupHandlers,
};
