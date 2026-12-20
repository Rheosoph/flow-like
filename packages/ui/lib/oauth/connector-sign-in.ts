import type {
	IBotConnector,
	IBotState,
} from "../../state/backend-state/bot-state";
import { BOT_CONNECTOR_SIGNED_IN } from "./service";
import type { IOAuthPendingAuth, IOAuthTokenStoreWithPending } from "./types";

/**
 * Finishes a bot connector's sign-in from its redirect: the host trades the code for the bot's
 * access, then every open connector list refreshes.
 */
export async function finishConnectorSignInCallback(
	botState: Pick<IBotState, "finishConnectorSignIn"> | undefined,
	tokenStore: IOAuthTokenStoreWithPending,
	pending: IOAuthPendingAuth,
	code: string,
): Promise<IBotConnector> {
	const signIn = pending.connectorSignIn;
	if (!signIn) throw new Error("This callback is not a connector sign-in");
	if (!botState?.finishConnectorSignIn)
		throw new Error("This app cannot sign bots in to MCP servers");
	await tokenStore.consumePendingAuth(pending.state);
	const connector = await botState.finishConnectorSignIn(
		signIn.botId,
		signIn.pending,
		pending.state,
		code,
	);
	window.dispatchEvent(
		new CustomEvent(BOT_CONNECTOR_SIGNED_IN, {
			detail: { botId: signIn.botId },
		}),
	);
	return connector;
}
