import {
	afterAll,
	afterEach,
	beforeEach,
	describe,
	expect,
	it,
	mock,
} from "bun:test";
import { Window } from "happy-dom";
import { act } from "react";
import type { Root } from "react-dom/client";
import type { LanceField } from "../../ui/lance-viewer";

const window = new Window({ url: "https://localhost" });
Object.assign(window, { SyntaxError, TypeError, Error });
const globals = {
	window,
	document: window.document,
	navigator: window.navigator,
	HTMLElement: window.HTMLElement,
	HTMLInputElement: window.HTMLInputElement,
	HTMLButtonElement: window.HTMLButtonElement,
	DOMRect: window.DOMRect,
	Element: window.Element,
	Node: window.Node,
	Text: window.Text,
	DocumentFragment: window.DocumentFragment,
	NodeFilter: window.NodeFilter,
	MutationObserver: window.MutationObserver,
	ResizeObserver: window.ResizeObserver,
	Event: window.Event,
	CustomEvent: window.CustomEvent,
	InputEvent: window.InputEvent,
	KeyboardEvent: window.KeyboardEvent,
	FocusEvent: window.FocusEvent,
	MouseEvent: window.MouseEvent,
	PointerEvent: window.PointerEvent,
	getComputedStyle: window.getComputedStyle.bind(window),
	requestAnimationFrame: (callback: FrameRequestCallback) =>
		setTimeout(() => callback(0), 0),
	cancelAnimationFrame: (id: number) => clearTimeout(id),
	IS_REACT_ACT_ENVIRONMENT: true,
};
// bun keeps globals and module mocks for every later file in the process, so both are
// captured first and put back in afterAll.
const globalDescriptors = Object.keys(globals).map(
	(key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)] as const,
);
Object.assign(globalThis, globals);
const actualLocales = { ...(await import("@flow-like/locales")) };
mock.module("@flow-like/locales", () => ({
	...actualLocales,
	useTranslation: () => ({
		t: (_key: string, fallback: string, options?: Record<string, unknown>) =>
			fallback.replace(/\{\{(\w+)\}\}/g, (_, name: string) =>
				String(options?.[name] ?? ""),
			),
	}),
}));

const { createRoot } = await import("react-dom/client");
const { TableRecordSheet, TableRowCards, pickCardFields } = await import(
	"./table-row-cards"
);

afterAll(() => {
	mock.restore();
	mock.module("@flow-like/locales", () => actualLocales);
	for (const [key, descriptor] of globalDescriptors) {
		if (descriptor) Object.defineProperty(globalThis, key, descriptor);
		else Reflect.deleteProperty(globalThis, key);
	}
});

const fields: LanceField[] = [
	{ name: "id", kind: "string" },
	{ name: "vendor", kind: "string" },
	{ name: "invoice_no", kind: "string" },
	{ name: "amount", kind: "number" },
	{ name: "due", kind: "date", temporal: "day" },
	{ name: "paid", kind: "boolean" },
	{ name: "embedding", kind: "vector", dims: 3 },
	{
		name: "notes",
		kind: "string",
		columnMetadata: { display_name: "Notes for the auditor" },
	},
];

const rows = [
	{
		id: "a1",
		vendor: "Lufthansa AG",
		invoice_no: "INV-2041",
		amount: 1284,
		due: "2026-12-12",
		paid: false,
		embedding: [0.1, 0.2, 0.3],
		notes: "Booked twice.\nAsk for a credit note.",
	},
	{
		id: "a2",
		vendor: "Hetzner Online",
		invoice_no: "INV-2038",
		amount: 412.9,
		due: "2026-12-10",
		paid: true,
		embedding: [0.4, 0.5, 0.6],
		notes: null,
	},
];

const number = (value: number) =>
	new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 }).format(value);

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	container = window.document.createElement("div") as unknown as HTMLDivElement;
	window.document.body.append(container as never);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

const buttonNamed = (scope: ParentNode, label: string) =>
	[...scope.querySelectorAll("button")].find(
		(button) =>
			button.getAttribute("aria-label") === label ||
			button.textContent?.includes(label),
	);

describe("pickCardFields", () => {
	it("names the row, picks two short facts and the figure", () => {
		const card = pickCardFields(fields, "id");
		expect(card.title?.name).toBe("vendor");
		expect(card.amount?.name).toBe("amount");
		expect(card.facts.map((field) => field.name)).toEqual([
			"invoice_no",
			"due",
		]);
	});

	it("falls back to the first readable text column and skips ids and vectors", () => {
		const card = pickCardFields(
			[
				{ name: "row_id", kind: "string" },
				{ name: "embedding", kind: "vector", dims: 8 },
				{ name: "summary", kind: "string" },
				{ name: "score", kind: "number" },
			],
			"row_id",
		);
		expect(card.title?.name).toBe("summary");
		expect(card.amount?.name).toBe("score");
	});
});

describe("TableRowCards", () => {
	it("shows each row as a card and opens the tapped one", async () => {
		const onOpenRow = mock();
		await act(async () =>
			root.render(
				<TableRowCards
					fields={fields}
					primaryKey="id"
					rows={rows}
					total={2}
					page={1}
					pageSize={25}
					onPageChange={mock()}
					onOpenRow={onOpenRow}
				/>,
			),
		);
		const cards = container.querySelectorAll("ul > li > button");
		expect(cards).toHaveLength(2);
		const first = cards[0]?.textContent ?? "";
		expect(first).toContain("Lufthansa AG");
		expect(first).toContain("INV-2041");
		expect(first).toContain("2026");
		expect(first).toContain(number(1284));
		expect(container.querySelector("nav")).toBeNull();
		await act(async () => (cards[1] as HTMLButtonElement).click());
		expect(onOpenRow).toHaveBeenCalledWith(rows[1]);
	});

	it("filters the loaded page", async () => {
		await act(async () =>
			root.render(
				<TableRowCards
					fields={fields}
					rows={rows}
					total={2}
					page={1}
					pageSize={25}
					onPageChange={mock()}
					onOpenRow={mock()}
				/>,
			),
		);
		const input = container.querySelector("input");
		if (!input) throw new Error("no filter field");
		await act(async () => {
			const setValue = Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set;
			setValue?.call(input, "hetzner");
			input.dispatchEvent(
				new window.Event("input", { bubbles: true }) as never,
			);
		});
		const cards = container.querySelectorAll("ul > li > button");
		expect(cards).toHaveLength(1);
		expect(cards[0]?.textContent).toContain("Hetzner Online");
	});

	it("pages through the table with the host's page contract", async () => {
		const onPageChange = mock();
		await act(async () =>
			root.render(
				<TableRowCards
					fields={fields}
					rows={rows}
					total={52}
					page={2}
					pageSize={25}
					onPageChange={onPageChange}
					onOpenRow={mock()}
				/>,
			),
		);
		const pager = container.querySelector("nav");
		expect(pager?.textContent).toContain("26–27 of 52");
		await act(async () => buttonNamed(container, "Next page")?.click());
		expect(onPageChange).toHaveBeenCalledWith(3);
		await act(async () => buttonNamed(container, "Previous page")?.click());
		expect(onPageChange).toHaveBeenCalledWith(1);
	});
});

describe("TableRecordSheet", () => {
	it("lists every field of the row and switches to the grid", async () => {
		const onOpenGrid = mock();
		await act(async () =>
			root.render(
				<TableRecordSheet
					row={rows[0] ?? null}
					fields={fields}
					primaryKey="id"
					tableName="invoices"
					onOpenChange={mock()}
					onOpenGrid={onOpenGrid}
				/>,
			),
		);
		const dialog = window.document.querySelector(
			'[role="dialog"]',
		) as unknown as HTMLElement | null;
		if (!dialog) throw new Error("The record sheet did not open");
		expect(dialog.querySelector("h2")?.textContent).toBe("Lufthansa AG");
		const labels = [...dialog.querySelectorAll("dt")].map(
			(term) => term.textContent,
		);
		expect(labels).toEqual([
			"id",
			"vendor",
			"invoice_no",
			"amount",
			"due",
			"paid",
			"embedding",
			"Notes for the auditor",
		]);
		const values = [...dialog.querySelectorAll("dd")].map(
			(value) => value.textContent,
		);
		expect(values).toContain("No");
		expect(values).toContain("3-dimension vector");
		expect(values).toContain("Booked twice.\nAsk for a credit note.");
		await act(async () => buttonNamed(dialog, "Open in grid")?.click());
		expect(onOpenGrid).toHaveBeenCalled();
	});
});
