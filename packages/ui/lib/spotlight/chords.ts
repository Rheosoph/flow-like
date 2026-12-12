export function isApplePlatform(): boolean {
	return (
		typeof navigator !== "undefined" &&
		/Mac|iPod|iPhone|iPad/.test(navigator.platform)
	);
}

const KEY_NAMES: Record<string, [apple: string, other: string]> = {
	enter: ["↵", "Enter"],
	escape: ["esc", "Esc"],
	backspace: ["⌫", "Backspace"],
	tab: ["⇥", "Tab"],
	space: ["Space", "Space"],
	arrowup: ["↑", "↑"],
	arrowdown: ["↓", "↓"],
	arrowleft: ["←", "←"],
	arrowright: ["→", "→"],
};

/** `mod+shift+p` → `⌘⇧P` on Apple platforms, `Ctrl+Shift+P` elsewhere. */
export function formatChord(chord: string, apple = isApplePlatform()): string {
	return chord
		.split("+")
		.map((part) => {
			const lower = part.toLowerCase();
			switch (lower) {
				case "mod":
					return apple ? "⌘" : "Ctrl";
				case "shift":
					return apple ? "⇧" : "Shift";
				case "alt":
					return apple ? "⌥" : "Alt";
				case "ctrl":
					return apple ? "⌃" : "Ctrl";
				default: {
					const named = KEY_NAMES[lower];
					if (named) return apple ? named[0] : named[1];
					return part.toUpperCase();
				}
			}
		})
		.join(apple ? "" : "+");
}

/** The single-character key a chord ends in, compared case-insensitively. */
export function matchesChord(
	event: Pick<
		KeyboardEvent,
		"key" | "metaKey" | "ctrlKey" | "shiftKey" | "altKey"
	>,
	chord: string,
	apple = isApplePlatform(),
): boolean {
	const parts = chord.toLowerCase().split("+");
	const key = parts[parts.length - 1];
	const mod = apple ? event.metaKey : event.ctrlKey;
	if (parts.includes("mod") !== mod) return false;
	if (parts.includes("shift") !== event.shiftKey) return false;
	if (parts.includes("alt") !== event.altKey) return false;
	return event.key.toLowerCase() === key;
}

/** Typing anywhere editable — including the Monaco textarea — never triggers a chord. */
export function isEditableTarget(target: EventTarget | null): boolean {
	const element = target as HTMLElement | null;
	if (!element || typeof element.closest !== "function") return false;
	return Boolean(
		element.closest(
			"input, textarea, select, [contenteditable='true'], .monaco-editor",
		),
	);
}
