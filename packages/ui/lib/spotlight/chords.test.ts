import { describe, expect, test } from "bun:test";
import { formatChord, matchesChord } from "./chords";

const key = (
	value: string,
	modifiers: Partial<Record<"meta" | "ctrl" | "shift" | "alt", boolean>> = {},
) => ({
	key: value,
	metaKey: modifiers.meta ?? false,
	ctrlKey: modifiers.ctrl ?? false,
	shiftKey: modifiers.shift ?? false,
	altKey: modifiers.alt ?? false,
});

describe("formatChord", () => {
	test("Apple glyphs", () => {
		expect(formatChord("mod+shift+e", true)).toBe("⌘⇧E");
		expect(formatChord("mod+alt+enter", true)).toBe("⌘⌥↵");
	});

	test("words elsewhere", () => {
		expect(formatChord("mod+shift+e", false)).toBe("Ctrl+Shift+E");
		expect(formatChord("mod+\\", false)).toBe("Ctrl+\\");
	});
});

describe("matchesChord", () => {
	test("mod is ⌘ on Apple and Ctrl elsewhere", () => {
		expect(matchesChord(key("k", { meta: true }), "mod+k", true)).toBe(true);
		expect(matchesChord(key("k", { ctrl: true }), "mod+k", true)).toBe(false);
		expect(matchesChord(key("k", { ctrl: true }), "mod+k", false)).toBe(true);
	});

	test("extra modifiers do not match", () => {
		expect(
			matchesChord(key("E", { meta: true, shift: true }), "mod+shift+e", true),
		).toBe(true);
		expect(
			matchesChord(
				key("e", { meta: true, shift: true, alt: true }),
				"mod+shift+e",
				true,
			),
		).toBe(false);
	});
});
