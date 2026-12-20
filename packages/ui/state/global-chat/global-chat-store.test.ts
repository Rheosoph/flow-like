import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	test,
} from "bun:test";
import type { IChatWidget } from "../../components/interfaces/chat-default/chat-db";
import type { IMessage } from "./global-chat-db";
import { prepareChatReply } from "./global-chat-preparation";
import {
	type GlobalChatTurnSelection,
	MAX_CONCURRENT_GLOBAL_CHAT_RUNS,
	beginGlobalChatTurnSelection,
	getGlobalChatTurnSelection,
	isGlobalChatAtRunCapacity,
	selectGlobalChatQueue,
	selectGlobalChatRuns,
	useGlobalChatStore,
} from "./global-chat-store";
import {
	clearActiveRun,
	readActiveRun,
	setActiveRun,
} from "./global-chat-stream";

const sessionValues = new Map<string, string>();
const sessionStorageStub: Storage = {
	get length() {
		return sessionValues.size;
	},
	clear: () => sessionValues.clear(),
	getItem: (key) => sessionValues.get(key) ?? null,
	key: (index) => [...sessionValues.keys()][index] ?? null,
	removeItem: (key) => sessionValues.delete(key),
	setItem: (key, value) => sessionValues.set(key, value),
};
let originalSessionStorage: Storage | undefined;

describe("global chat overlay dismissal", () => {
	beforeAll(() => {
		originalSessionStorage = globalThis.sessionStorage;
		Object.defineProperty(globalThis, "sessionStorage", {
			configurable: true,
			value: sessionStorageStub,
		});
	});

	afterAll(() => {
		if (originalSessionStorage) {
			Object.defineProperty(globalThis, "sessionStorage", {
				configurable: true,
				value: originalSessionStorage,
			});
		} else {
			Reflect.deleteProperty(globalThis, "sessionStorage");
		}
	});

	beforeEach(() => {
		sessionStorageStub.clear();
		useGlobalChatStore.setState({
			mode: "closed",
			overlayAutoOpenDismissed: false,
			provider: "bits",
			selectedModelId: "",
			reasoningEffort: "",
			activeConversationId: "conversation-1",
			messages: [],
			runs: {},
			queue: [],
			isStreaming: false,
			streamingMessages: [],
			inlineAppPages: [],
		});
	});

	/** Register a run the way the stream engine does, so per-run state has somewhere to live. */
	const startRun = (runId: string, selection: GlobalChatTurnSelection) => {
		useGlobalChatStore.getState().startRun({
			runId,
			conversationId: selection.runId === runId ? "conversation-1" : "other",
			selection,
			label: runId,
			message: null,
			sourceAttachments: [],
		});
	};

	test("keeps neutral closes eligible for a later automatic open", () => {
		const state = useGlobalChatStore.getState();
		state.openOverlay();
		state.closeOverlay();
		useGlobalChatStore.getState().openOverlayIfAllowed();

		expect(useGlobalChatStore.getState()).toMatchObject({
			mode: "overlay",
			overlayAutoOpenDismissed: false,
		});
	});

	test("does not clear a dismissal during the neutral close on the chat page", () => {
		const state = useGlobalChatStore.getState();
		state.dismissOverlay();
		state.closeOverlay();
		useGlobalChatStore.getState().openOverlayIfAllowed();

		expect(useGlobalChatStore.getState()).toMatchObject({
			mode: "closed",
			overlayAutoOpenDismissed: true,
		});
	});

	test("blocks automatic opens after the user dismisses the overlay", () => {
		const state = useGlobalChatStore.getState();
		state.openOverlay();
		state.dismissOverlay();
		useGlobalChatStore.getState().openOverlayIfAllowed();

		expect(useGlobalChatStore.getState()).toMatchObject({
			mode: "closed",
			overlayAutoOpenDismissed: true,
		});
	});

	test("allows automatic opens after renewed FlowPilot page interaction", () => {
		const state = useGlobalChatStore.getState();
		state.dismissOverlay();
		useGlobalChatStore.getState().enableOverlayAutoOpen();
		useGlobalChatStore.getState().openOverlayIfAllowed();

		expect(useGlobalChatStore.getState()).toMatchObject({
			mode: "overlay",
			overlayAutoOpenDismissed: false,
		});
	});

	test("keeps explicit opens available while automatic opens are dismissed", () => {
		useGlobalChatStore.getState().dismissOverlay();
		useGlobalChatStore.getState().openOverlay();

		expect(useGlobalChatStore.getState()).toMatchObject({
			mode: "overlay",
			overlayAutoOpenDismissed: true,
		});
	});

	test("retargets an inline page without replacing its card identity", () => {
		useGlobalChatStore.setState({
			inlineAppPages: [
				{
					id: "live-card",
					appId: "orders-app",
					eventId: "orders-list",
					name: "Orders",
				},
				{
					id: "other-app-card",
					appId: "reports-app",
					eventId: "order-detail",
					name: "Reports",
				},
			],
		});

		useGlobalChatStore
			.getState()
			.retargetInlineAppPage("live-card", "order-detail");

		expect(useGlobalChatStore.getState().inlineAppPages).toEqual([
			{
				id: "live-card",
				appId: "orders-app",
				eventId: "order-detail",
				name: "Orders",
			},
			{
				id: "other-app-card",
				appId: "reports-app",
				eventId: "order-detail",
				name: "Reports",
			},
		]);
	});

	test("keeps the navigating card when its destination already has a card", () => {
		useGlobalChatStore.setState({
			inlineAppPages: [
				{
					id: "destination-card",
					appId: "orders-app",
					eventId: "order-detail",
					name: "Old detail card",
				},
				{
					id: "navigating-card",
					appId: "orders-app",
					eventId: "orders-list",
					name: "Live orders card",
				},
				{
					id: "unrelated-card",
					appId: "orders-app",
					eventId: "order-create",
					name: "Create order",
				},
			],
		});

		useGlobalChatStore
			.getState()
			.retargetInlineAppPage("navigating-card", "order-detail");

		expect(useGlobalChatStore.getState().inlineAppPages).toEqual([
			{
				id: "navigating-card",
				appId: "orders-app",
				eventId: "order-detail",
				name: "Live orders card",
			},
			{
				id: "unrelated-card",
				appId: "orders-app",
				eventId: "order-create",
				name: "Create order",
			},
		]);
	});

	test("restores the dismissal latch from session storage", () => {
		useGlobalChatStore.getState().dismissOverlay();
		expect(
			sessionStorageStub.getItem("flow-like:global-chat:auto-open-dismissed"),
		).toBe("true");

		// Simulate a freshly-created in-memory store after a hard reload.
		useGlobalChatStore.setState({
			mode: "closed",
			overlayAutoOpenDismissed: false,
		});
		useGlobalChatStore.getState().openOverlayIfAllowed();
		expect(useGlobalChatStore.getState()).toMatchObject({
			mode: "closed",
			overlayAutoOpenDismissed: true,
		});

		useGlobalChatStore.getState().enableOverlayAutoOpen();
		expect(
			sessionStorageStub.getItem("flow-like:global-chat:auto-open-dismissed"),
		).toBeNull();
	});

	test("pins one immutable provider/model/effort selection for a complete turn", () => {
		useGlobalChatStore.setState({
			provider: "codex",
			selectedModelId: "gpt-5.6-terra",
			reasoningEffort: "high",
		});
		const captured = beginGlobalChatTurnSelection("run-1");
		startRun("run-1", captured);

		expect(Object.isFrozen(captured)).toBe(true);
		expect(captured).toEqual({
			runId: "run-1",
			provider: "codex",
			selectedModelId: "gpt-5.6-terra",
			reasoningEffort: "high",
		});

		// Catalog hydration or a user picker change may update the next-turn preference while this
		// run streams; every nested specialist must continue to see the captured selection.
		useGlobalChatStore.setState({
			provider: "claude-code",
			selectedModelId: "claude-opus",
			reasoningEffort: "max",
		});
		expect(getGlobalChatTurnSelection("run-1")).toBe(captured);
		expect(
			beginGlobalChatTurnSelection("run-1", {
				provider: "github-copilot",
				selectedModelId: "different-model",
				reasoningEffort: "low",
			}),
		).toBe(captured);
	});

	test("ending a run releases only its own pinned selection", () => {
		const captured = beginGlobalChatTurnSelection("run-1", {
			provider: "codex",
			selectedModelId: "gpt-5.6-terra",
			reasoningEffort: "high",
		});
		startRun("run-1", captured);

		useGlobalChatStore.getState().endRun("stale-run");
		expect(getGlobalChatTurnSelection("run-1")).toBe(captured);

		useGlobalChatStore.getState().endRun("run-1");
		expect(useGlobalChatStore.getState().runs["run-1"]).toBeUndefined();
		expect(getGlobalChatTurnSelection("run-1")).toEqual({
			provider: "bits",
			selectedModelId: "",
			reasoningEffort: "",
		});
	});

	test("concurrent runs each pin their own selection", () => {
		const first = beginGlobalChatTurnSelection("run-1", {
			provider: "codex",
			selectedModelId: "gpt-5.6-terra",
			reasoningEffort: "high",
		});
		startRun("run-1", first);
		const second = beginGlobalChatTurnSelection("run-2", {
			provider: "claude-code",
			selectedModelId: "claude-opus",
			reasoningEffort: "max",
		});
		startRun("run-2", second);

		expect(getGlobalChatTurnSelection("run-1")).toBe(first);
		expect(getGlobalChatTurnSelection("run-2")).toBe(second);
		expect(selectGlobalChatRuns(useGlobalChatStore.getState())).toHaveLength(2);
		expect(useGlobalChatStore.getState().isStreaming).toBe(true);
	});

	test("keeps other conversations' runs alive across a conversation switch", () => {
		const selection = beginGlobalChatTurnSelection("run-1");
		startRun("run-1", selection);
		expect(useGlobalChatStore.getState().isStreaming).toBe(true);

		useGlobalChatStore.getState().loadConversation("conversation-2", []);
		expect(useGlobalChatStore.getState().runs["run-1"]).toBeDefined();
		expect(useGlobalChatStore.getState().isStreaming).toBe(false);

		useGlobalChatStore.getState().loadConversation("conversation-1", []);
		expect(useGlobalChatStore.getState().isStreaming).toBe(true);
	});

	test("queues per conversation and drains in send order", () => {
		const store = useGlobalChatStore.getState();
		store.enqueueMessage({
			conversationId: "conversation-1",
			content: "first",
		});
		store.enqueueMessage({
			conversationId: "conversation-1",
			content: "second",
		});
		store.enqueueMessage({ conversationId: "other", content: "elsewhere" });

		expect(
			selectGlobalChatQueue(useGlobalChatStore.getState()).map(
				(entry) => entry.content,
			),
		).toEqual(["first", "second"]);
		expect(
			useGlobalChatStore.getState().takeNextQueuedMessage("conversation-1")
				?.content,
		).toBe("first");
		expect(
			useGlobalChatStore.getState().takeNextQueuedMessage("conversation-1")
				?.content,
		).toBe("second");
		expect(
			useGlobalChatStore.getState().takeNextQueuedMessage("conversation-1"),
		).toBeUndefined();
		expect(useGlobalChatStore.getState().queue).toHaveLength(1);
	});

	test("reports capacity once the concurrency cap is reached", () => {
		for (let index = 0; index < 4; index++) {
			const runId = `run-${index}`;
			startRun(runId, beginGlobalChatTurnSelection(runId));
		}
		expect(isGlobalChatAtRunCapacity(useGlobalChatStore.getState())).toBe(true);
		useGlobalChatStore.getState().endRun("run-0");
		expect(isGlobalChatAtRunCapacity(useGlobalChatStore.getState())).toBe(
			false,
		);
	});

	test("setup reserves slots only in its conversation and releases them when finished", () => {
		const preparations = Array.from(
			{ length: MAX_CONCURRENT_GLOBAL_CHAT_RUNS },
			() => prepareChatReply("conversation-1"),
		);
		try {
			const state = useGlobalChatStore.getState();
			expect(isGlobalChatAtRunCapacity(state)).toBe(true);
			expect(isGlobalChatAtRunCapacity(state, "other-conversation")).toBe(
				false,
			);
			expect(
				isGlobalChatAtRunCapacity(
					state,
					"conversation-1",
					preparations[0].runId,
				),
			).toBe(false);
			preparations[0].finish();
			expect(isGlobalChatAtRunCapacity(state)).toBe(false);
			startRun("ready", beginGlobalChatTurnSelection("ready"));
			expect(isGlobalChatAtRunCapacity(useGlobalChatStore.getState())).toBe(
				true,
			);
		} finally {
			for (const preparation of preparations) preparation.finish();
		}
	});

	test("a finished run only commits into the conversation it belongs to", () => {
		useGlobalChatStore.getState().appendMessage({
			id: "m1",
			appId: "global",
			sessionId: "other-conversation",
			inner: { role: "user" as never, content: "stale" },
			files: [],
			tools: [],
			actions: [],
			timestamp: Date.now(),
		});
		expect(useGlobalChatStore.getState().messages).toHaveLength(0);
	});

	test("persists the turn selection alongside the resumable run pointer", () => {
		setActiveRun("conversation-1", "run-1", {
			provider: "codex",
			selectedModelId: "gpt-5.6-terra",
			reasoningEffort: "high",
		});

		expect(readActiveRun()).toEqual({
			conversationId: "conversation-1",
			runId: "run-1",
			agentSelection: {
				provider: "codex",
				selectedModelId: "gpt-5.6-terra",
				reasoningEffort: "high",
			},
		});
		clearActiveRun("stale-run");
		expect(readActiveRun()?.runId).toBe("run-1");
		clearActiveRun("run-1");
		expect(readActiveRun()).toBeNull();
	});
});

describe("global chat inline anchors", () => {
	const reply = (
		id: string,
		content: string,
		sessionId = "conversation-1",
	): IMessage => ({
		id,
		appId: "global",
		sessionId,
		inner: { role: "assistant" as never, content },
		files: [],
		timestamp: 0,
	});

	const stream = (
		runId: string,
		content: string,
		conversationId = "conversation-1",
	) =>
		useGlobalChatStore.getState().startRun({
			runId,
			conversationId,
			selection: {
				runId,
				provider: "bits",
				selectedModelId: "",
				reasoningEffort: "",
			},
			label: runId,
			message: reply(runId, content, conversationId),
			sourceAttachments: [],
		});

	const widget = (
		updates: unknown[],
		content_offset?: number,
	): IChatWidget => ({
		instance_id: "inst-1",
		widget_id: "w1",
		surface_id: "inst-1",
		component: {},
		updates,
		content_offset,
	});

	beforeEach(() => {
		useGlobalChatStore.setState({
			activeConversationId: "conversation-1",
			messages: [],
			runs: {},
			isStreaming: false,
			streamingMessages: [],
			inlineAppChats: [],
			inlineAppPages: [],
			inlineAppSurfaces: [],
		});
	});

	test("nested widgets anchor against the parent reply and keep their first-seen anchor", () => {
		stream("run-1", "Opening the map. ");
		// The child processor stamps offsets into the nested run's own text; they must not leak.
		useGlobalChatStore.getState().addSubWidgets("run-1", [widget([], 99)]);
		useGlobalChatStore
			.getState()
			.setRunMessage(
				"run-1",
				reply("run-1", "Opening the map. It shows Berlin."),
			);
		useGlobalChatStore.getState().addSubWidgets("run-1", [widget(["u"], 3)]);

		const run = useGlobalChatStore.getState().runs["run-1"];
		expect(run?.subWidgets.map((w) => w.content_offset)).toEqual([
			"Opening the map. ".length,
		]);
		expect(run?.subWidgets[0]?.updates).toEqual(["u"]);
		expect(run?.message?.widgets?.[0]?.content_offset).toBe(
			"Opening the map. ".length,
		);
	});

	test("a re-publish that adds nothing leaves the run untouched", () => {
		stream("run-1", "Hi");
		useGlobalChatStore.getState().addSubWidgets("run-1", [widget(["u"])]);
		const before = useGlobalChatStore.getState().runs["run-1"];
		useGlobalChatStore.getState().addSubWidgets("run-1", [widget(["u"])]);
		expect(useGlobalChatStore.getState().runs["run-1"]).toBe(before);
	});

	test("main widget commands survive parent text updates and stay within their run", () => {
		stream("run-1", "Opening a browser.");
		stream("run-2", "Other work.");
		const mainWidget = {
			widget: { ...widget([]), origin: { appId: "app", boardId: "board" } },
			title: "Browser",
			command_id: "set-browser",
			updated_at: 100,
		};
		useGlobalChatStore.getState().setSubMainWidget("run-1", mainWidget);
		useGlobalChatStore
			.getState()
			.setRunMessage("run-1", reply("run-1", "Browser ready."));
		const runs = useGlobalChatStore.getState().runs;
		expect(runs["run-1"].message?.main_widget).toBe(mainWidget);
		expect(runs["run-1"].message?.widgets).toBeUndefined();
		expect(runs["run-2"].message?.main_widget).toBeUndefined();
	});

	test("clearing a main widget persists through a later parent message snapshot", () => {
		stream("run-1", "Opening a browser.");
		const store = useGlobalChatStore.getState();
		store.setSubMainWidget("run-1", { widget: widget([]), title: "Browser" });
		const cleared = { widget: null, command_id: "clear" };
		store.setSubMainWidget("run-1", cleared);
		store.setRunMessage("run-1", reply("run-1", "Done."));
		expect(
			useGlobalChatStore.getState().runs["run-1"].message?.main_widget,
		).toBe(cleared);
		store.setSubMainWidget("missing-run", { widget: widget([]) });
		expect(useGlobalChatStore.getState().runs["missing-run"]).toBeUndefined();
	});

	test("inline cards anchor into the only streaming reply at its current text", () => {
		stream("run-1", "Let me open it. ");
		const store = useGlobalChatStore.getState();
		store.addInlineAppPage({
			appId: "orders",
			eventId: "list",
			name: "Orders",
		});
		store.addInlineAppSurface({
			appId: "orders",
			name: "Orders",
			surfaces: [{ id: "s1", rootComponentId: "root", components: {} }],
		});
		store.addInlineAppChat({ appId: "orders", eventId: "chat", name: "Chat" });

		const anchor = {
			messageId: "run-1",
			content_offset: "Let me open it. ".length,
		};
		const state = useGlobalChatStore.getState();
		expect(state.inlineAppPages[0]).toMatchObject(anchor);
		expect(state.inlineAppSurfaces[0]).toMatchObject(anchor);
		expect(state.inlineAppChats[0]).toMatchObject(anchor);
	});

	test("re-adding a page keeps the first card and its anchor", () => {
		stream("run-1", "First. ");
		useGlobalChatStore
			.getState()
			.addInlineAppPage({ appId: "orders", eventId: "list", name: "Orders" });
		useGlobalChatStore
			.getState()
			.setRunMessage("run-1", reply("run-1", "First. Second."));
		useGlobalChatStore
			.getState()
			.addInlineAppPage({ appId: "orders", eventId: "list", name: "Orders" });

		const pages = useGlobalChatStore.getState().inlineAppPages;
		expect(pages).toHaveLength(1);
		expect(pages[0]?.content_offset).toBe("First. ".length);
	});

	test("cards stay unanchored without exactly one owning reply on screen", () => {
		useGlobalChatStore
			.getState()
			.addInlineAppPage({ appId: "a", eventId: "idle", name: "A" });

		stream("run-1", "one");
		stream("run-2", "two");
		useGlobalChatStore
			.getState()
			.addInlineAppPage({ appId: "a", eventId: "concurrent", name: "A" });

		useGlobalChatStore.getState().endRun("run-1");
		useGlobalChatStore.getState().endRun("run-2");
		stream("run-3", "elsewhere", "conversation-2");
		useGlobalChatStore
			.getState()
			.addInlineAppChat({ appId: "a", eventId: "chat", name: "A" });

		const state = useGlobalChatStore.getState();
		for (const card of [...state.inlineAppPages, ...state.inlineAppChats]) {
			expect(card.messageId).toBeUndefined();
			expect(card.content_offset).toBeUndefined();
		}
		expect(state.inlineAppPages).toHaveLength(2);
	});

	test("a card names its run, so concurrent replies still anchor it", () => {
		stream("run-1", "one ");
		stream("run-2", "second reply ");
		const store = useGlobalChatStore.getState();
		store.addInlineAppPage({ appId: "a", eventId: "page", name: "A" }, "run-2");
		store.addInlineAppChat({ appId: "a", eventId: "chat", name: "A" }, "gone");

		const state = useGlobalChatStore.getState();
		expect(state.inlineAppPages[0]).toMatchObject({
			messageId: "run-2",
			content_offset: "second reply ".length,
		});
		expect(state.inlineAppChats[0]?.messageId).toBeUndefined();
	});

	test("a closed page keeps its card, and opening it again revives that card", () => {
		stream("run-1", "Here it is. ");
		const store = useGlobalChatStore.getState();
		store.addInlineAppPage({ appId: "desk", eventId: "new", name: "New" });
		const id = useGlobalChatStore.getState().inlineAppPages[0]?.id ?? "";

		store.closeInlineAppPage(id);
		expect(useGlobalChatStore.getState().inlineAppPages[0]).toMatchObject({
			id,
			closed: true,
			content_offset: "Here it is. ".length,
		});

		store.reopenInlineAppPage(id);
		expect(useGlobalChatStore.getState().inlineAppPages[0]?.closed).toBe(false);

		store.closeInlineAppPage(id);
		store.addInlineAppPage({ appId: "desk", eventId: "new", name: "New" });
		const pages = useGlobalChatStore.getState().inlineAppPages;
		expect(pages).toHaveLength(1);
		expect(pages[0]).toMatchObject({ id, closed: false });
	});

	test("closing or reopening an unknown page changes nothing", () => {
		const store = useGlobalChatStore.getState();
		store.addInlineAppPage({ appId: "desk", eventId: "new", name: "New" });
		const before = useGlobalChatStore.getState().inlineAppPages;
		store.closeInlineAppPage("missing");
		store.reopenInlineAppPage("missing");
		expect(useGlobalChatStore.getState().inlineAppPages).toBe(before);
	});
});
