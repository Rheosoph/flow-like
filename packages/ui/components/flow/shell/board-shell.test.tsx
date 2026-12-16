import { afterAll, describe, expect, mock, test } from "bun:test";
import { Window } from "happy-dom";
import { act, createElement } from "react";
import { createPortal } from "react-dom";
import { createRoot } from "react-dom/client";
import type { IBoard } from "../../../lib/schema/flow/board";

const window = new Window({ url: "https://localhost" });
// happy-dom's Window does not carry the error constructors its own selector parser
// reaches for, so querying inside this harness throws unless they are patched in.
Object.assign(window, { SyntaxError, TypeError, Error });
const globals = {
	window,
	document: window.document,
	navigator: window.navigator,
	localStorage: window.localStorage,
	HTMLElement: window.HTMLElement,
	Element: window.Element,
	Node: window.Node,
	ResizeObserver: class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
	IS_REACT_ACT_ENVIRONMENT: true,
};
const globalDescriptors = Object.keys(globals).map(
	(key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)] as const,
);
Object.assign(globalThis, globals);

// Spread over the real module: the shell reaches module-level locale data and components
// that read the i18n instance directly, and one missing export fails the entire import chain
// rather than an assertion. bun keeps a module mock for every later file in the process, so
// the real module is put back in afterAll.
const actualLocales = { ...(await import("@flow-like/locales")) };
const translate = (_key: string, fallback: string) => fallback;
const fakeI18n = {
	t: translate,
	language: "en",
	changeLanguage: async () => {},
	on: () => {},
	off: () => {},
};
mock.module("@flow-like/locales", () => ({
	...actualLocales,
	useTranslation: () => ({ t: translate, i18n: fakeI18n }),
	Trans: ({ children }: { children?: unknown }) => children ?? null,
	i18n: fakeI18n,
	getI18n: () => fakeI18n,
	createI18n: () => fakeI18n,
	I18nProvider: ({ children }: { children?: unknown }) => children ?? null,
	useLanguage: () => ({ language: "en", setLanguage: () => {} }),
}));

const { BoardActivityRail } = await import("./board-activity-rail");
const { BoardPane, BoardPanel, usePanelToolbarSlot } = await import(
	"./board-panes"
);
const { BoardInspector } = await import("./board-inspector");
const { BoardShell } = await import("./board-shell");

const roots: ReturnType<typeof createRoot>[] = [];

function render(element: React.ReactElement): HTMLElement {
	const container = window.document.createElement(
		"div",
	) as unknown as HTMLElement;
	window.document.body.appendChild(container as never);
	const root = createRoot(container);
	roots.push(root);
	act(() => root.render(element));
	return container;
}

afterAll(async () => {
	await act(async () => {
		for (const root of roots) root.unmount();
	});
	mock.restore();
	mock.module("@flow-like/locales", () => actualLocales);
	for (const [key, descriptor] of globalDescriptors) {
		if (descriptor) Object.defineProperty(globalThis, key, descriptor);
		else Reflect.deleteProperty(globalThis, key);
	}
});

describe("board shell surfaces", () => {
	test("the rail labels every entry and reports which view is open", () => {
		let opened = "";
		const container = render(
			createElement(BoardActivityRail, {
				top: [
					{
						id: "variables",
						title: "Variables",
						icon: null,
						active: true,
						onSelect: () => {
							opened = "variables";
						},
					},
					{
						id: "quality",
						title: "Quality",
						icon: null,
						badge: 143,
						badgeLabel: "143 errors and warnings",
						onSelect: () => {},
					},
				],
				bottom: [
					{
						id: "flowpilot",
						title: "FlowPilot",
						icon: null,
						onSelect: () => {},
					},
				],
			}),
		);

		const buttons = Array.from(container.querySelectorAll("button"));
		expect(buttons).toHaveLength(3);
		// The dock rendered identically whether a surface was open or not.
		expect(buttons[0].getAttribute("aria-pressed")).toBe("true");
		expect(buttons[1].getAttribute("aria-pressed")).toBe("false");
		expect(buttons.map((b) => b.getAttribute("aria-label"))).toEqual([
			"Variables",
			"Quality: 143 errors and warnings",
			"FlowPilot",
		]);
		expect(buttons[1].textContent).toBe("99+");
		expect(buttons[1].querySelector('[aria-hidden="true"]')?.textContent).toBe(
			"99+",
		);

		act(() => buttons[0].click());
		expect(opened).toBe("variables");
	});

	test("the rail exposes navigation links and preserves browser new-tab clicks", () => {
		let commandRuns = 0;
		for (const href of ["/library/config/flows?id=app-1", "/library"]) {
			const container = render(
				<BoardActivityRail
					top={[
						{
							id: "back",
							title: "Back to app",
							icon: null,
							href,
							onSelect: () => {
								commandRuns += 1;
							},
						},
					]}
					bottom={[]}
				/>,
			);
			const link = container.querySelector("a");
			expect(link?.getAttribute("href")).toBe(href);
			expect(link?.getAttribute("aria-label")).toBe("Back to app");
			expect(container.querySelector("button")).toBeNull();
			for (const options of [{ metaKey: true }, { ctrlKey: true }]) {
				const event = new window.MouseEvent("click", {
					bubbles: true,
					cancelable: true,
					...options,
				});
				act(() => link?.dispatchEvent(event as unknown as MouseEvent));
				expect(event.defaultPrevented).toBe(false);
			}
		}
		expect(commandRuns).toBe(0);
	});

	test("a pane exposes its title and one close affordance", () => {
		let closed = false;
		const container = render(
			<BoardPane
				title="Inspector"
				onClose={() => {
					closed = true;
				}}
			>
				body
			</BoardPane>,
		);
		expect(container.textContent).toContain("Inspector");
		act(() => container.querySelector("button")?.click());
		expect(closed).toBe(true);
	});

	test("the panel switches tabs and reports its badge", () => {
		let active = "problems";
		const container = render(
			<BoardPanel
				tabs={[
					{
						id: "problems",
						label: "Problems",
						badge: 2,
						badgeTone: "danger" as const,
					},
					{ id: "runs", label: "Runs" },
				]}
				active="problems"
				onSelect={(id: string) => {
					active = id;
				}}
				onClose={() => {}}
			>
				body
			</BoardPanel>,
		);
		expect(container.textContent).toContain("Problems");
		expect(container.textContent).toContain("2");

		const runsTab = Array.from(container.querySelectorAll("button")).find((b) =>
			b.textContent?.includes("Runs"),
		);
		act(() => runsTab?.click());
		expect(active).toBe("runs");
	});

	test("a view hoists its own toolbar into the panel tab strip", () => {
		function ViewWithToolbar() {
			const slot = usePanelToolbarSlot();
			return slot
				? createPortal(
						createElement("button", { type: "button" }, "Refresh"),
						slot,
					)
				: null;
		}

		const container = render(
			<BoardPanel
				tabs={[{ id: "runs", label: "Runs" }]}
				active="runs"
				onSelect={() => {}}
				onClose={() => {}}
			>
				<ViewWithToolbar />
			</BoardPanel>,
		);

		// The control belongs to the view but renders in the strip, so a short
		// panel spends no row on it.
		const strip = container.firstElementChild?.firstElementChild;
		expect(strip?.textContent).toContain("Refresh");
	});

	test("the inspector shows pin types, constraints and effects for one node", () => {
		const board = {
			nodes: {
				n1: {
					id: "n1",
					name: "for_each",
					friendly_name: "For Each",
					category: "control",
					description: "Iterates an array",
					effects: ["network_egress", "human_approval"],
					pins: {
						p1: {
							id: "p1",
							name: "array",
							friendly_name: "Array",
							description: "",
							index: 0,
							pin_type: "Input",
							data_type: "String",
							value_type: "HashSet",
							connected_to: [],
							depends_on: [],
							options: { sensitive: true, step: 2 },
						},
						p2: {
							id: "p2",
							name: "exec_out",
							friendly_name: "Done",
							description: "",
							index: 1,
							pin_type: "Output",
							data_type: "Execution",
							value_type: "Normal",
							connected_to: [],
							depends_on: [],
						},
					},
				},
			},
		} as unknown as IBoard;

		const container = render(
			createElement(BoardInspector, { board, selectedNodeIds: ["n1"] }),
		);

		expect(container.textContent).toContain("For Each");
		expect(container.textContent).toContain("HashSet<String>");
		expect(container.textContent).toContain("Step 2");
		expect(container.textContent).toContain("Not connected");
		expect(container.textContent).toContain("Sends data out");
		expect(container.textContent).toContain("Human approval");
	});

	test("the inspector says a node with no declared effects has none", () => {
		const board = {
			nodes: {
				n1: {
					id: "n1",
					name: "add",
					friendly_name: "Add",
					category: "math",
					description: "Adds two numbers",
					effects: [],
					pins: {},
				},
			},
		} as unknown as IBoard;

		const declaredNone = render(
			createElement(BoardInspector, { board, selectedNodeIds: ["n1"] }),
		);
		expect(declaredNone.textContent).toContain("No outside effects");

		const undeclared = render(
			createElement(BoardInspector, {
				board: {
					...board,
					nodes: { n1: { ...board.nodes.n1, effects: null } },
				} as IBoard,
				selectedNodeIds: ["n1"],
			}),
		);
		expect(undeclared.textContent).not.toContain("No outside effects");
		expect(undeclared.textContent).not.toContain("Effects");
	});

	test("toggling the script pane keeps the canvas mounted", () => {
		// The graph owns the xyflow store and refits on mount, so a remount here
		// dropped the user back to the whole-board overview on every open/close.
		const shell = (script: boolean) =>
			createElement(BoardShell, {
				rail: null,
				canvas: createElement("div", { id: "canvas" }, "graph"),
				script: script ? createElement("div", null, "flowscript") : undefined,
				statusBar: null,
			});

		const container = render(shell(false));
		const canvas = container.querySelector("#canvas");
		expect(canvas).not.toBeNull();

		act(() => roots[roots.length - 1].render(shell(true)));
		expect(container.textContent).toContain("flowscript");
		expect(container.querySelector("#canvas")).toBe(canvas as never);

		act(() => roots[roots.length - 1].render(shell(false)));
		expect(container.textContent).not.toContain("flowscript");
		expect(container.querySelector("#canvas")).toBe(canvas as never);
	});

	test("the inspector says what to do when the selection is not one node", () => {
		const empty = render(
			createElement(BoardInspector, {
				board: { nodes: {} } as unknown as IBoard,
				selectedNodeIds: [],
			}),
		);
		expect(empty.textContent).toContain("Select a node to inspect it.");

		const many = render(
			createElement(BoardInspector, {
				board: { nodes: {} } as unknown as IBoard,
				selectedNodeIds: ["a", "b"],
			}),
		);
		expect(many.textContent).toContain("Select one node to inspect it.");
	});
});
