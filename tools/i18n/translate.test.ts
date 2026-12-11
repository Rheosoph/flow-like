import { describe, expect, test } from "bun:test";
import { protect, restore, shouldTranslate } from "./translate";

describe("translation safety classifier", () => {
	test.each([
		"flex flex-col items-center justify-center gap-4 h-full p-4",
		"minmax(240px, 1fr)",
		"brew install ngrok",
		"from flow_like import Flow",
		'<img src="{{url}}" style="max-width: 100%; height: auto;" />',
	])("copies technical values without translating them: %s", (value) => {
		expect(shouldTranslate(value)).toBe(false);
	});

	test.each([
		"Save your changes",
		"{{count}} packages updated",
		"This will disable {{name}} and remove it from search results.",
	])("translates human-facing prose: %s", (value) => {
		expect(shouldTranslate(value)).toBe(true);
	});
});

describe("product names sent to the translator", () => {
	test.each(["Flow Like", "Flow-Like", "FlowLike", "FlowPilot", "Data Studio"])(
		"hides %s from the translator as one token",
		(name) => {
			const source = `${name} could not be updated`;
			const { text, tokens } = protect(source);

			expect(tokens).toEqual([name]);
			expect(text).toBe("ZZFLTOKEN0000ZZ could not be updated");
			expect(restore(text, tokens)).toBe(source);
		},
	);

	test("keeps the name whole next to a placeholder", () => {
		const { text, tokens } = protect("Downloading Flow Like {{version}}…");

		expect(tokens).toEqual(["Flow Like", "{{version}}"]);
		expect(text).toBe("Downloading ZZFLTOKEN0000ZZ ZZFLTOKEN0001ZZ…");
	});
});
