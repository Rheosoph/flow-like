export type SpotlightKind =
	| "app"
	| "board"
	| "page"
	| "node"
	| "table"
	| "event"
	| "template"
	| "run"
	| "store"
	| "bot"
	| "chat"
	| "person"
	| "device"
	| "nav"
	| "setting"
	| "command"
	| "option"
	| "doc"
	| "ask";

export type SpotlightChip =
	| "all"
	| "build"
	| "data"
	| "bots"
	| "settings"
	| "commands"
	| "ask";

export const SPOTLIGHT_CHIPS: readonly SpotlightChip[] = [
	"all",
	"build",
	"data",
	"bots",
	"settings",
	"commands",
	"ask",
];

export const KIND_CHIP: Record<SpotlightKind, SpotlightChip> = {
	app: "build",
	board: "build",
	page: "build",
	node: "build",
	template: "build",
	store: "build",
	table: "data",
	event: "data",
	run: "data",
	bot: "bots",
	chat: "bots",
	person: "bots",
	device: "settings",
	nav: "settings",
	setting: "settings",
	doc: "settings",
	command: "commands",
	option: "commands",
	ask: "ask",
};

export const PREFIX_CHIP: Readonly<Record<string, SpotlightChip>> = {
	"#": "build",
	"@": "bots",
	"/": "settings",
	">": "commands",
	"?": "ask",
};

export const CHIP_PREFIX: Partial<Record<SpotlightChip, string>> =
	Object.fromEntries(
		Object.entries(PREFIX_CHIP).map(([prefix, chip]) => [chip, prefix]),
	);

/** A leading prefix typed into an unfiltered field picks its chip; the rest stays the query. */
export function parsePrefix(
	value: string,
): { chip: SpotlightChip; rest: string } | null {
	const chip = PREFIX_CHIP[value.charAt(0)];
	if (!chip) return null;
	return { chip, rest: value.slice(1).replace(/^\s+/, "") };
}

export function chipAccepts(chip: SpotlightChip, kind: SpotlightKind): boolean {
	return chip === "all" || KIND_CHIP[kind] === chip;
}

export function cycleChip(
	current: SpotlightChip,
	direction: 1 | -1,
): SpotlightChip {
	const index = SPOTLIGHT_CHIPS.indexOf(current);
	const next =
		(index + direction + SPOTLIGHT_CHIPS.length) % SPOTLIGHT_CHIPS.length;
	return SPOTLIGHT_CHIPS[next];
}
