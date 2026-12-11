import { afterAll, expect, mock, test } from "bun:test";
import { Window } from "happy-dom";
import { act, useState } from "react";
import type { LayoutStyle } from "../../lib/flow-auto-layout";
import type { LayoutScope } from "./auto-layout-dialog";

const window = new Window({ url: "https://localhost" });
Object.assign(window, { SyntaxError, TypeError, Error });
const globals = {
	window,
	document: window.document,
	navigator: window.navigator,
	HTMLElement: window.HTMLElement,
	HTMLInputElement: window.HTMLInputElement,
	HTMLButtonElement: window.HTMLButtonElement,
	Element: window.Element,
	Node: window.Node,
	NodeFilter: window.NodeFilter,
	MutationObserver: window.MutationObserver,
	CustomEvent: window.CustomEvent,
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

const translate = (
	_key: string,
	fallback: string,
	variables: Record<string, unknown> = {},
) =>
	fallback.replace(/\{\{(\w+)\}\}/g, (_, key) => String(variables[key] ?? ""));
mock.module("@flow-like/locales", () => ({
	...actualLocales,
	useTranslation: () => ({ t: translate }),
}));

const { createRoot } = await import("react-dom/client");
const { AutoLayoutDialog } = await import("./auto-layout-dialog");

afterAll(() => {
	mock.restore();
	mock.module("@flow-like/locales", () => actualLocales);
	for (const [key, descriptor] of globalDescriptors) {
		if (descriptor) Object.defineProperty(globalThis, key, descriptor);
		else Reflect.deleteProperty(globalThis, key);
	}
});

for (const [label, expected] of [
	["Compact", "compact"],
	["Routed", "routed"],
] as const) {
	test(`${label} applies only after selection and closes the dialog`, async () => {
		const selected: LayoutStyle[] = [];
		function Harness() {
			const [open, setOpen] = useState(true);
			return (
				<AutoLayoutDialog
					open={open}
					onOpenChange={setOpen}
					onSelect={(style) => selected.push(style)}
					selectionCount={3}
				/>
			);
		}
		const container = window.document.createElement("div");
		window.document.body.appendChild(container);
		const root = createRoot(container as unknown as HTMLElement);
		try {
			await act(async () => root.render(<Harness />));
			const dialog = window.document.querySelector('[role="dialog"]');
			expect(dialog).not.toBeNull();
			expect(selected).toEqual([]);
			expect(dialog?.textContent).not.toContain("Balanced");
			expect(dialog?.textContent).not.toContain("Expanded");
			expect(dialog?.textContent).toContain("3 selected nodes");
			const button = Array.from(dialog?.querySelectorAll("button") ?? []).find(
				(candidate) => candidate.querySelector("span")?.textContent === label,
			);
			expect(button).toBeDefined();
			await act(async () => button?.click());
			expect(selected).toEqual([expected]);
			expect(window.document.querySelector('[role="dialog"]')).toBeNull();
		} finally {
			await act(async () => root.unmount());
			container.remove();
		}
	});
}

test("the whole-board scope applies to every layer and resets when reopened", async () => {
	const selected: Array<[LayoutStyle, LayoutScope]> = [];
	let setOpen: (open: boolean) => void = () => {};
	function Harness() {
		const [open, changeOpen] = useState(true);
		setOpen = changeOpen;
		return (
			<AutoLayoutDialog
				open={open}
				onOpenChange={changeOpen}
				onSelect={(style, scope) => selected.push([style, scope])}
				selectionCount={3}
				hasLayers
			/>
		);
	}
	const container = window.document.createElement("div");
	window.document.body.appendChild(container);
	const root = createRoot(container as unknown as HTMLElement);
	const dialog = () => window.document.querySelector('[role="dialog"]');
	const tab = (label: string) =>
		Array.from(dialog()?.querySelectorAll('[role="tab"]') ?? []).find(
			(candidate) => candidate.textContent === label,
		);
	const card = (label: string) =>
		Array.from(dialog()?.querySelectorAll("button") ?? []).find(
			(candidate) => candidate.querySelector("span")?.textContent === label,
		);
	try {
		await act(async () => root.render(<Harness />));
		expect(tab("This layer")?.getAttribute("aria-selected")).toBe("true");
		expect(dialog()?.textContent).toContain("3 selected nodes");

		await act(async () => {
			tab("All layers & functions")?.dispatchEvent(
				new window.MouseEvent("mousedown", { bubbles: true, button: 0 }),
			);
		});
		expect(dialog()?.textContent).toContain("every layer and function");
		expect(dialog()?.textContent).not.toContain("3 selected nodes");

		await act(async () => card("Routed")?.click());
		expect(selected).toEqual([["routed", "board"]]);
		expect(dialog()).toBeNull();

		await act(async () => setOpen(true));
		expect(tab("This layer")?.getAttribute("aria-selected")).toBe("true");
		await act(async () => card("Compact")?.click());
		expect(selected).toEqual([
			["routed", "board"],
			["compact", "layer"],
		]);
	} finally {
		await act(async () => root.unmount());
		container.remove();
	}
});

test("without layers there is no scope to choose", async () => {
	const container = window.document.createElement("div");
	window.document.body.appendChild(container);
	const root = createRoot(container as unknown as HTMLElement);
	try {
		await act(async () =>
			root.render(
				<AutoLayoutDialog open onOpenChange={() => {}} onSelect={() => {}} />,
			),
		);
		expect(window.document.querySelector('[role="tablist"]')).toBeNull();
	} finally {
		await act(async () => root.unmount());
		container.remove();
	}
});
