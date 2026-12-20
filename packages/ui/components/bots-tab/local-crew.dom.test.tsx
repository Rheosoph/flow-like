import { afterAll, beforeAll, describe, expect, mock, test } from "bun:test";
import { act, createElement } from "react";
import type { IBot } from "../../state/backend-state/bot-state";
import type {
	IConversation,
	IInboxEntry,
} from "../../state/backend-state/inbox-state";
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
const editorProps: { open: boolean; botId?: string | null }[] = [];

const CHAT_BODY = "../global-chat/global-chat-body";
const EDITOR = "./editor";
const BOT_EXPRESSION = "../../hooks/use-bot-expression";

const actual = {
	locales: { ...(await import("@flow-like/locales")) },
	navigation: { ...(await import("next/navigation")) },
	oidc: { ...(await import("react-oidc-context")) },
	chatBody: { ...(await import(CHAT_BODY)) },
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
mock.module("react-oidc-context", () => ({
	...actual.oidc,
	useAuth: () => ({ isAuthenticated: false, user: null }),
}));
mock.module(CHAT_BODY, () => ({
	...actual.chatBody,
	GlobalChatBody: () =>
		createElement("div", { "data-testid": "global-chat" }, "Global chat"),
}));
mock.module(EDITOR, () => ({
	...actual.editor,
	BotEditorDialog: (props: { open: boolean; botId?: string | null }) => {
		editorProps.push({ open: props.open, botId: props.botId });
		return null;
	},
}));

const { createRoot } = await import("react-dom/client");
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { BackendContext, useAuthStatusStore, useBackendStore } = await import(
	"../../state/backend-state"
);
const { useGlobalChatStore } = await import(
	"../../state/global-chat/global-chat-store"
);
const { BotsView } = await import("./bots-view");

const SCOUT = "bot_scoutlocal000000001";
const WRITER = "bot_writerlocal00000001";
const now = new Date().toISOString();

function localBot(id: string, name: string): IBot {
	return {
		id,
		owner_id: "local",
		system: null,
		preset_id: null,
		name,
		description: `${name} lives here`,
		instructions: null,
		appearance: { kind: "mochi" },
		model: { primary: null, fallbacks: [] },
		classification: { pii: false },
		capabilities: ["internet"],
		profile_id: null,
		location: "desktop",
		device_id: null,
		created_at: now,
		updated_at: now,
		local: true,
	};
}

function member(principal_id: string, kind: "user" | "bot" = "bot") {
	return { principal_id, kind, added_by: "local", joined_at: now };
}

function message(id: string, sender: string, text: string, minute: number) {
	const time = Date.now() - (60 - minute) * 60_000;
	return {
		id: `e_${id}`,
		message_id: id,
		conversation_id: "local-direct",
		sender_id: sender,
		kind: "message",
		envelope: { v: 1, enc: "none", body: { text } },
		created_at: new Date(time).toISOString(),
		cursor: `${time * 1000}:e_${id}`,
	} satisfies IInboxEntry;
}

const entries = [
	message("m2", SCOUT, "Hello! I live on this computer.", 2),
	message("m1", "local", "Hi Scout", 1),
];

const direct: IConversation = {
	id: "local-direct",
	kind: "direct",
	title: null,
	encryption: "plain",
	created_by: "local",
	created_at: now,
	last_activity_at: now,
	members: [member("local", "user"), member(SCOUT)],
	unread_count: 0,
	last_entry: entries[1] ?? null,
	local: true,
};

const room: IConversation = {
	...direct,
	id: "local-room",
	kind: "group",
	title: "Weekend plans",
	members: [member("local", "user"), member(SCOUT), member(WRITER)],
	last_entry: null,
};

const lookupUser = mock(
	async (id: string): Promise<IUserLookup> => ({
		id,
		name: id === "local" ? "You" : id,
		created_at: "",
	}),
);
const lookupUsers = mock(async (_ids: string[]): Promise<IUserLookup[]> => []);
const markRead = mock(async () => ({ last_read_at: now }));

const localHost = {
	checkMove: mock(async () => {
		throw new Error("Moving needs an account");
	}),
	move: mock(async () => {
		throw new Error("Moving needs an account");
	}),
};

const backend = {
	appState: { getApps: async () => [] },
	botState: {
		local: localHost,
		listBots: async () => [
			localBot(SCOUT, "Scout"),
			localBot(WRITER, "Writer"),
		],
	},
	inboxState: {
		listConversations: async () => [direct, room],
		getConversation: async (id: string) => (id === room.id ? room : direct),
		listEntries: async () => ({ entries, next_before: null }),
		markRead,
	},
	userState: {
		getInfo: async () => {
			throw new Error("Signed out");
		},
		getProfile: async () => null,
		getSettingsProfile: async () => ({
			hub_profile: { id: "profile_1", bits: [] },
		}),
		lookupUser,
		lookupUsers,
	},
};

const previousBackend = useBackendStore.getState().backend;
const previousSignedIn = useAuthStatusStore.getState().signedIn;
const previousChat = useGlobalChatStore.getState();
const client = new QueryClient({
	defaultOptions: { queries: { retry: false } },
});
let root: ReturnType<typeof createRoot>;
let container: HTMLElement;

function buttonContaining(...texts: string[]) {
	return Array.from(window.document.body.querySelectorAll("button")).find(
		(button) => texts.every((text) => button.textContent?.includes(text)),
	) as HTMLButtonElement | undefined;
}

function chatRow(name: string) {
	return Array.from(
		container.querySelectorAll<HTMLButtonElement>("nav button"),
	).find(
		(button) =>
			button.querySelector(".font-semibold span.truncate")?.textContent ===
				name || button.querySelector(".font-semibold")?.textContent === name,
	);
}

function lookOf(element?: Element) {
	return element?.querySelector("[data-kind]")?.getAttribute("data-kind");
}

function dockText() {
	return container.querySelector("aside")?.textContent ?? "";
}

async function click(element: { click(): void } | null | undefined) {
	expect(element ?? undefined).toBeDefined();
	await act(async () => {
		element?.click();
	});
	await settle();
}

/** Ids the directory was asked about, one per call argument. */
function lookedUp(): string[] {
	return [
		...lookupUser.mock.calls.map(([id]) => id),
		...lookupUsers.mock.calls.flatMap(([ids]) => ids),
	];
}

beforeAll(async () => {
	installDomGlobals();
	useAuthStatusStore.getState().setSignedIn(false);
	useBackendStore.getState().setBackend(backend as never);
	container = window.document.createElement("div") as unknown as HTMLElement;
	window.document.body.appendChild(container as never);
	root = createRoot(container);
	await act(async () =>
		root.render(
			createElement(QueryClientProvider, { client }, createElement(BotsView)),
		),
	);
	await settle();
	await settle(100);
});

afterAll(async () => {
	await act(async () => root.unmount());
	client.clear();
	useBackendStore.setState({ backend: previousBackend });
	useAuthStatusStore.setState({ signedIn: previousSignedIn });
	useGlobalChatStore.setState(previousChat, true);
	window.sessionStorage.clear();
	window.history.replaceState(null, "", "/bots");
	await new Promise((resolve) => setTimeout(resolve, 0));
	mock.restore();
	mock.module("@flow-like/locales", () => actual.locales);
	mock.module("next/navigation", () => actual.navigation);
	mock.module("react-oidc-context", () => actual.oidc);
	mock.module(CHAT_BODY, () => actual.chatBody);
	mock.module(EDITOR, () => actual.editor);
	mock.module(BOT_EXPRESSION, () => actual.expression);
	restoreDomGlobals();
});

describe("the org chart signed out on the desktop", () => {
	test("New bot creates a bot on this computer", async () => {
		const header = Array.from(container.querySelectorAll("header button")).find(
			(button) => button.textContent === "New bot",
		) as HTMLButtonElement | undefined;
		expect(header?.disabled ?? false).toBe(false);
		await click(header);
		expect(editorProps.at(-1)).toEqual({ open: true, botId: null });
	});
});
