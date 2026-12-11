import { describe, expect, test } from "bun:test";
import { Window } from "happy-dom";
import { act } from "react";
import { IRole } from "../../../lib";
import type { IMessage } from "./chat-db";

const reply = {
	id: "reply",
	timestamp: 1,
	files: [],
	storageBotId: "bot-1",
	inner: { role: IRole.Assistant, content: "Here is your answer." },
} as unknown as IMessage;

const ask = {
	id: "ask",
	timestamp: 0,
	files: [],
	inner: { role: IRole.User, content: "What is the answer?" },
} as unknown as IMessage;

const hostedVoice = {
	id: "voice",
	type: "Tts",
	parameters: { provider: { provider_name: "hosted:openai" } },
};

async function setup() {
	const window = new Window();
	Object.assign(window, { SyntaxError, TypeError });
	Object.assign(globalThis, {
		document: window.document,
		Element: window.Element,
		Event: window.Event,
		HTMLElement: window.HTMLElement,
		MouseEvent: window.MouseEvent,
		Node: window.Node,
		navigator: window.navigator,
		window,
		Document: window.Document,
		DocumentFragment: window.DocumentFragment,
		ShadowRoot: window.ShadowRoot,
		Range: window.Range,
		Selection: window.Selection,
		Text: window.Text,
		Comment: window.Comment,
		DOMParser: window.DOMParser,
		getSelection: window.getSelection?.bind(window),
		getComputedStyle: window.getComputedStyle.bind(window),
		requestAnimationFrame: window.requestAnimationFrame.bind(window),
		cancelAnimationFrame: window.cancelAnimationFrame.bind(window),
		ResizeObserver: class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
		IS_REACT_ACT_ENVIRONMENT: true,
	});
	const { createRoot } = await import("react-dom/client");
	const container = document.createElement("div");
	document.body.append(container);
	return { container, root: createRoot(container) };
}

async function renderReply({
	message = reply,
	pin = "voice",
	localOnly = false,
	layout,
}: {
	message?: IMessage;
	pin?: string | null;
	localOnly?: boolean;
	layout?: "room";
} = {}) {
	const { MessageComponent } = await import("./message");
	const { MessageVoicesProvider } = await import("./message-read-aloud");
	const { BackendContext } = await import("../../../state/backend-state");
	const { QueryClient, QueryClientProvider } = await import(
		"@tanstack/react-query"
	);
	const backend = {
		capabilities: () => ({ canExecuteLocally: false }),
		bitState: {
			getBit: async () => hostedVoice,
			isBitInstalled: async () => false,
		},
		audioState: { speak: async () => new Blob() },
		userState: { getInfo: async () => ({}) },
	} as never;
	const pins: Record<string, string | null> = { "bot-1": pin };
	const pinOf = (botId: string | undefined) => (botId ? pins[botId] : null);
	const { container, root } = await setup();
	await act(async () => {
		root.render(
			<BackendContext.Provider value={backend}>
				<QueryClientProvider client={new QueryClient()}>
					<MessageVoicesProvider pinOf={pinOf} localOnly={localOnly}>
						<MessageComponent message={message} layout={layout} />
					</MessageVoicesProvider>
				</QueryClientProvider>
			</BackendContext.Provider>,
		);
	});
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, 0));
	});
	const button = container.querySelector('button[title="Read aloud"]');
	await act(async () => root.unmount());
	return button;
}

describe("read aloud", () => {
	test("sits under a reply whose bot pins a voice", async () => {
		expect(await renderReply()).not.toBeNull();
	});

	test("sits on a room reply's hover actions", async () => {
		expect(await renderReply({ layout: "room" })).not.toBeNull();
	});

	test("is absent when the bot pins no voice", async () => {
		expect(await renderReply({ pin: null })).toBeNull();
	});

	test("is absent on your own messages", async () => {
		expect(await renderReply({ message: ask, layout: "room" })).toBeNull();
	});

	test("an encrypted chat refuses a hosted voice", async () => {
		expect(await renderReply({ localOnly: true })).toBeNull();
	});
});
