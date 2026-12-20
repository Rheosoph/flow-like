import { afterAll, beforeAll, describe, expect, mock, test } from "bun:test";
import { act, createElement } from "react";
import type { IBot } from "../../state/backend-state/bot-state";
import type { IConversation } from "../../state/backend-state/inbox-state";
import type { IUserLookup } from "../../state/backend-state/types";
import {
	fakeI18n,
	installDomGlobals,
	restoreDomGlobals,
	settle,
	translate,
	domWindow as window,
} from "./testing/dom-harness";

const navigation = {
	params: new URLSearchParams(),
	replace: mock((href: string) => {
		navigation.params = new URLSearchParams(href.split("?")[1] ?? "");
		window.history.replaceState(null, "", href);
	}),
};
// Like the real restore, the conversation (and with it its bot) comes on screen and is remembered.
const restoreConversation = mock(async (conversationId: string) => {
	useGlobalChatStore.getState().loadConversation(conversationId, []);
	rememberGlobalChatConversation(conversationId);
	return true;
});

const CHAT_BODY = "../global-chat/global-chat-body";
const CHAT_STREAM = "../../state/global-chat/global-chat-stream";
const EDITOR = "./editor";
const BOT_EXPRESSION = "../../hooks/use-bot-expression";
const renderEditor = mock(
	(_props: {
		open: boolean;
		botId?: string | null;
		onOpenChange: (open: boolean) => void;
		onDuplicated?: (bot: IBot) => void;
	}) => null,
);

// bun keeps module mocks for every later file in the process, so each one spreads the real
// module and is put back in afterAll.
const actual = {
	locales: { ...(await import("@flow-like/locales")) },
	navigation: { ...(await import("next/navigation")) },
	oidc: { ...(await import("react-oidc-context")) },
	apiAccount: { ...(await import("../../hooks/use-api-account-id")) },
	chatBody: { ...(await import(CHAT_BODY)) },
	chatStream: { ...(await import(CHAT_STREAM)) },
	editor: { ...(await import(EDITOR)) },
	expression: { ...(await import(BOT_EXPRESSION)) },
};
// The emotion model warms up after an avatar mounts and would update it outside act.
mock.module(BOT_EXPRESSION, () => ({
	...actual.expression,
	useBotExpression: () => ({ expression: "neutral", status: "idle" }),
}));
mock.module("@flow-like/locales", () => ({
	...actual.locales,
	useTranslation: () => ({ t: translate, i18n: fakeI18n }),
}));
mock.module("next/navigation", () => ({
	...actual.navigation,
	useRouter: () => ({ replace: navigation.replace, push: () => {} }),
	usePathname: () => "/bots",
	useSearchParams: () => navigation.params,
}));
mock.module("../../hooks/use-api-account-id", () => ({
	...actual.apiAccount,
	useApiAccountId: () => "me",
}));
mock.module("react-oidc-context", () => ({
	...actual.oidc,
	useAuth: () => ({
		isAuthenticated: true,
		user: {
			access_token: "token",
			profile: { sub: "me", given_name: "Felix" },
		},
	}),
}));
mock.module(CHAT_BODY, () => ({
	...actual.chatBody,
	GlobalChatBody: () =>
		createElement("div", { "data-testid": "global-chat" }, "Global chat"),
}));
mock.module(CHAT_STREAM, () => ({
	...actual.chatStream,
	restoreGlobalChatConversation: restoreConversation,
}));
mock.module(EDITOR, () => ({
	...actual.editor,
	BotEditorDialog: renderEditor,
}));

const { createRoot } = await import("react-dom/client");
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { useAuthStatusStore, useBackendStore } = await import(
	"../../state/backend-state"
);
const { rememberGlobalChatConversation, useGlobalChatStore } = await import(
	"../../state/global-chat/global-chat-store"
);
const { makeGlobalChatMessage } = await import(
	"../../state/global-chat/global-chat-stream"
);
const { IRole } = await import("../../lib/schema/llm/history");
const { useChatActivityStore } = await import(
	"../../state/chat-activity-store"
);
const { ChatActivityMenu } = await import("../global-chat/chat-activity");
const { botKeys } = await import("../../hooks/use-bots");
const { inboxKeys } = await import("../../hooks/use-inbox");
const { BotsView } = await import("./bots-view");

function bot(id: string, overrides: Partial<IBot> = {}): IBot {
	return {
		id,
		owner_id: "me",
		system: null,
		preset_id: null,
		name: null,
		description: null,
		instructions: null,
		appearance: {} as IBot["appearance"],
		model: { primary: null, fallbacks: [] },
		classification: {} as IBot["classification"],
		capabilities: [],
		profile_id: null,
		location: "server",
		device_id: null,
		created_at: "",
		updated_at: "",
		...overrides,
	};
}

const bots = [
	bot("bot_general", { system: "general" }),
	bot("bot_flux", { system: "flux" }),
	bot("bot_scout", {
		name: "Scout",
		description: "Research digest, weekdays at 7:00",
		capabilities: ["internet", "encryption"],
	}),
];

const now = new Date().toISOString();

function member(
	principal_id: string,
	kind: "user" | "bot" = "user",
): IConversation["members"][number] {
	return { principal_id, kind, added_by: null, joined_at: now };
}

const conversations: IConversation[] = [
	{
		id: "c1",
		kind: "group",
		title: "Q4 launch",
		encryption: "plain",
		created_by: "me",
		created_at: now,
		last_activity_at: now,
		members: [member("me"), member("anna"), member("bot_scout", "bot")],
		unread_count: 2,
		last_entry: {
			id: "e1",
			message_id: "m1",
			conversation_id: "c1",
			sender_id: "bot_scout",
			kind: "message",
			envelope: { v: 1, enc: "none", body: { text: "Digest is ready." } },
			created_at: now,
			cursor: "1:e1",
		},
	},
	{
		id: "c2",
		kind: "direct",
		title: null,
		encryption: "plain",
		created_by: "anna",
		created_at: now,
		last_activity_at: now,
		members: [member("me"), member("anna")],
		unread_count: 0,
		last_entry: null,
	},
];

const users: Record<string, IUserLookup> = {
	anna: { id: "anna", name: "Anna Weber", created_at: "" },
};

const profile = {
	id: "profile_1",
	name: "Work",
	bits: [],
	hidden_bots: [] as string[],
};
const updateProfileHiddenBots = mock(
	async (_profile: unknown, hiddenBots: string[]) => {
		profile.hidden_bots = hiddenBots;
	},
);

const backend = {
	botState: { listBots: async () => bots },
	appState: { getApps: async () => [] },
	inboxState: {
		listConversations: async () => conversations,
	},
	userState: {
		getInfo: async () => ({ id: "me", name: "Felix Schultz" }),
		getProfile: async () => null,
		getSettingsProfile: async () => ({ hub_profile: { ...profile } }),
		updateProfileHiddenBots,
		lookupUser: async (id: string) => users[id] ?? null,
		lookupUsers: async (ids: string[]) =>
			ids.map((id) => users[id]).filter(Boolean),
	},
};

const previousBackend = useBackendStore.getState().backend;
const client = new QueryClient({
	defaultOptions: { queries: { retry: false } },
});
let root: ReturnType<typeof createRoot>;
let container: HTMLElement;

function headerButton(label: string) {
	return Array.from(container.querySelectorAll("header button")).find(
		(button) =>
			button.textContent === label ||
			button.getAttribute("aria-label") === label,
	) as HTMLButtonElement | undefined;
}

async function show(search: string) {
	navigation.params = new URLSearchParams(search);
	window.history.replaceState(null, "", `/bots${search ? `?${search}` : ""}`);
	navigation.replace.mockClear();
	await act(async () =>
		root.render(
			createElement(QueryClientProvider, { client }, createElement(BotsView)),
		),
	);
	await settle();
	await settle(100);
}

beforeAll(async () => {
	installDomGlobals();
	useAuthStatusStore.getState().setSignedIn(true);
	useBackendStore.getState().setBackend(backend as never);
	container = window.document.createElement("div") as unknown as HTMLElement;
	window.document.body.appendChild(container as never);
	root = createRoot(container);
});

afterAll(async () => {
	await act(async () => root.unmount());
	client.clear();
	useBackendStore.setState({ backend: previousBackend });
	window.sessionStorage.clear();
	window.history.replaceState(null, "", "/bots");
	await new Promise((resolve) => setTimeout(resolve, 0));
	mock.restore();
	mock.module("@flow-like/locales", () => actual.locales);
	mock.module("next/navigation", () => actual.navigation);
	mock.module("react-oidc-context", () => actual.oidc);
	mock.module("../../hooks/use-api-account-id", () => actual.apiAccount);
	mock.module(CHAT_BODY, () => actual.chatBody);
	mock.module(CHAT_STREAM, () => actual.chatStream);
	mock.module(EDITOR, () => actual.editor);
	mock.module(BOT_EXPRESSION, () => actual.expression);
	restoreDomGlobals();
});

describe("BotsView, the org chart", () => {
	test("shows the org chart under a header with New bot and the profile's visibility", async () => {
		await show("");
		expect(navigation.replace).not.toHaveBeenCalled();
		expect(container.textContent).toContain("Org chart");
		expect(headerButton("New bot")?.disabled).toBe(false);
		expect(headerButton("Bots in this profile")).toBeDefined();
		expect(headerButton("Starred")).toBeUndefined();
		expect(headerButton("New room")).toBeUndefined();
		expect(container.querySelector("[data-testid='global-chat']")).toBeNull();
	});

	test("New bot opens the editor", async () => {
		await act(async () => headerButton("New bot")?.click());
		const props = renderEditor.mock.calls.at(-1)?.[0];
		expect({ open: props?.open, botId: props?.botId }).toEqual({
			open: true,
			botId: null,
		});
	});

	test("an old link to a bot's chat opens the chat page", async () => {
		await show("bot=bot_scout&panel=files");
		expect(navigation.replace).toHaveBeenLastCalledWith(
			"/chat?bot=bot_scout&panel=files",
		);
	});

	test("an old link to a conversation keeps its other parameters", async () => {
		await show("conversation=room-1&voice=1");
		expect(navigation.replace).toHaveBeenLastCalledWith(
			"/chat?conversation=room-1&voice=1",
		);
	});

	test("a move review request stays on the org chart", async () => {
		await show("move=local&bot=bot_scout");
		expect(navigation.replace).not.toHaveBeenCalled();
	});
});
