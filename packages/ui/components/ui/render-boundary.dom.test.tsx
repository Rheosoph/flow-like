import { afterAll, afterEach, describe, expect, test } from "bun:test";
import { createElement } from "react";
import { click, installDom } from "../settings/devices/testing/dom-harness";

const dom = installDom();
const { RenderBoundary } = await import("./render-boundary");

afterEach(dom.cleanup);
afterAll(dom.restore);

let shouldThrow = true;

function Flaky({ label }: { label: string }) {
	if (shouldThrow) throw new Error(`${label} failed`);
	return createElement("p", { "data-ok": true }, label);
}

function tree(resetKey: string) {
	return createElement(
		"main",
		null,
		createElement("h1", null, "page"),
		createElement(
			RenderBoundary,
			{ culprit: "test/flaky", resetKey },
			createElement(Flaky, { label: resetKey }),
		),
	);
}

async function quietly<T>(run: () => Promise<T>): Promise<T> {
	const originalError = console.error;
	console.error = () => {};
	try {
		return await run();
	} finally {
		console.error = originalError;
	}
}

describe("RenderBoundary", () => {
	test("shows a notice in place of the child and keeps the page", async () => {
		shouldThrow = true;
		await quietly(() => dom.render(tree("a")));

		expect(document.querySelector("h1")?.textContent).toBe("page");
		expect(document.querySelector("[data-fl-render-failure]")).not.toBeNull();
		expect(document.querySelector("[data-ok]")).toBeNull();
	});

	test("renders the child again on retry", async () => {
		shouldThrow = true;
		await quietly(() => dom.render(tree("a")));
		shouldThrow = false;

		const retry = document.querySelector("[data-fl-render-failure] button");
		if (!retry) throw new Error("Missing retry button");
		await click(retry);

		expect(document.querySelector("[data-fl-render-failure]")).toBeNull();
		expect(document.querySelector("[data-ok]")?.textContent).toBe("a");
	});

	test("clears the error when the reset key changes", async () => {
		shouldThrow = true;
		const view = await quietly(() => dom.render(tree("a")));
		shouldThrow = false;

		await view.rerender(tree("b"));

		expect(document.querySelector("[data-fl-render-failure]")).toBeNull();
		expect(document.querySelector("[data-ok]")?.textContent).toBe("b");
	});

	test("keeps the error while the reset key holds", async () => {
		shouldThrow = true;
		const view = await quietly(() => dom.render(tree("a")));
		shouldThrow = false;

		await view.rerender(tree("a"));

		expect(document.querySelector("[data-fl-render-failure]")).not.toBeNull();
	});
});
