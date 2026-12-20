import { afterAll, afterEach, describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import {
	installDom,
	settleUntil,
} from "../../settings/devices/testing/dom-harness";
import type { ChartInput } from "./chart-data-parser";

const NIVO_COLORS_ERROR =
	"Invalid colors, when using an object, you should either pass a 'datum' or a 'scheme' property";

const actualNivoPreview = { ...(await import("./chart-nivo-preview")) };

mock.module("./chart-nivo-preview", () => ({
	default: ({ input }: { input: ChartInput }) => {
		if (input.config.title === "broken") throw new Error(NIVO_COLORS_ERROR);
		return createElement("svg", { "data-chart-preview": "nivo" });
	},
}));

const dom = installDom();
const { ChartCodeBlock } = await import("./chart-code-block");

afterEach(dom.cleanup);
afterAll(async () => {
	dom.restore();
	mock.module("./chart-nivo-preview", () => actualNivoPreview);
	mock.restore();
	expect((await import("./chart-nivo-preview")).default).toBe(
		actualNivoPreview.default,
	);
});

function chartBlock(title: string) {
	return createElement(
		"main",
		{ "data-page": true },
		createElement(ChartCodeBlock, {
			content: `type: bar\ntitle: ${title}\n---\nquarter,revenue\nQ1,120`,
			language: "nivo",
		}),
	);
}

describe("ChartCodeBlock render failures", () => {
	test("keeps a throwing chart inside its block instead of the page", async () => {
		const originalError = console.error;
		console.error = () => {};
		try {
			const view = await dom.render(chartBlock("broken"));
			await settleUntil(() =>
				Boolean(document.body.textContent?.includes(NIVO_COLORS_ERROR)),
			);

			expect(document.querySelector("[data-page]")).not.toBeNull();
			expect(document.body.textContent).toContain(NIVO_COLORS_ERROR);
			expect(document.querySelector("[data-chart-preview]")).toBeNull();

			await view.rerender(chartBlock("fixed"));
			await settleUntil(() =>
				Boolean(document.querySelector("[data-chart-preview]")),
			);
			expect(document.querySelector("[data-chart-preview]")).not.toBeNull();
			expect(document.body.textContent).not.toContain(NIVO_COLORS_ERROR);
		} finally {
			console.error = originalError;
		}
	});
});
