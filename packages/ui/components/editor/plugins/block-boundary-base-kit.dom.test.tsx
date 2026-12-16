import { afterAll, afterEach, describe, expect, test } from "bun:test";
import { type Value, createSlateEditor, createSlatePlugin } from "platejs";
import { createElement } from "react";
import { installDom } from "../../settings/devices/testing/dom-harness";

const dom = installDom();
const { PlateStatic } = await import("platejs/static");
const { BaseEditorKit } = await import("../editor-base-kit");

afterEach(dom.cleanup);
afterAll(dom.restore);

function Throwing(): never {
	throw new Error("renderer rejected its input");
}

const ThrowingPlugin = createSlatePlugin({
	key: "throwing_block",
	node: { isElement: true },
}).withComponent(Throwing);

function paragraph(text: string) {
	return { type: "p", children: [{ text }] };
}

async function renderBlocks(value: Value) {
	const editor = createSlateEditor({
		plugins: [...BaseEditorKit, ThrowingPlugin],
		value,
		nodeId: false,
	});
	const originalError = console.error;
	console.error = () => {};
	try {
		await dom.render(createElement(PlateStatic, { editor }));
	} finally {
		console.error = originalError;
	}
}

describe("block boundaries in static Markdown", () => {
	test("replaces only the block that threw", async () => {
		await renderBlocks([
			paragraph("before"),
			{ type: "throwing_block", children: [{ text: "" }] },
			paragraph("after"),
		]);

		expect(document.body.textContent).toContain("before");
		expect(document.body.textContent).toContain("after");
		expect(document.querySelectorAll("[data-fl-render-failure]")).toHaveLength(
			1,
		);
	});

	test("contains a nested failure within its top-level block", async () => {
		await renderBlocks([
			paragraph("intro"),
			{
				type: "blockquote",
				children: [{ type: "throwing_block", children: [{ text: "" }] }],
			},
			paragraph("outro"),
		]);

		expect(document.body.textContent).toContain("intro");
		expect(document.body.textContent).toContain("outro");
		expect(document.querySelectorAll("[data-fl-render-failure]")).toHaveLength(
			1,
		);
	});

	test("renders healthy blocks without a wrapper element", async () => {
		await renderBlocks([paragraph("one"), paragraph("two")]);

		expect(document.querySelector("[data-fl-render-failure]")).toBeNull();
		const editorRoot = document.querySelector("[data-slate-editor]");
		expect(editorRoot?.children).toHaveLength(2);
	});
});
