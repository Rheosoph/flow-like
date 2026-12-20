import { describe, expect, it } from "vitest";
import { IAppVisibility } from "../types";
import {
	CONFIG_ROUTES,
	type INavigationItem,
	buildNavigationItems,
	resolveNavigationItems,
} from "./config-nav";
import {
	MAX_PINS,
	SETTINGS_HREF,
	type SectionSignal,
	buildSuggestions,
	defaultPins,
	desktopTabs,
	groupSections,
	moveIntoPhoneBar,
	phoneBarDisplaced,
	phoneTabs,
	pinSection,
	recentSections,
	resolvePins,
	searchSections,
	sectionBadges,
	unpinSection,
} from "./config-sections";

const t = (_key: string, defaultValue: string) => defaultValue;
const REASON = (item: INavigationItem) => `locked:${item.label}`;

const FLOWS = "/library/config/flows";
const EVENTS = "/library/config/pages";
const DATA_STUDIO = "/library/config/explore";
const STORAGE = "/library/config/storage";
const TEMPLATES = "/library/config/templates";
const TEAM = "/library/config/team";

function items(
	overrides: Partial<Parameters<typeof resolveNavigationItems>[1]> = {},
) {
	return resolveNavigationItems(buildNavigationItems(t), {
		visibility: IAppVisibility.Prototype,
		developerMode: true,
		isPaid: false,
		can: () => true,
		permissionLockReason: REASON,
		...overrides,
	});
}

const SIGNALS: SectionSignal[] = [
	{
		id: "runs-a",
		tone: "critical",
		label: "4 runs failed",
		subject: "Index",
		section: FLOWS,
	},
	{
		id: "runs-b",
		tone: "critical",
		label: "2 runs failed",
		subject: "Process",
		section: FLOWS,
	},
	{
		id: "paused",
		tone: "warning",
		label: "Trigger is paused",
		subject: "Sync",
		section: EVENTS,
	},
	{
		id: "ai-act",
		tone: "warning",
		label: "EU AI Act assessment not submitted",
		section: CONFIG_ROUTES.publishing,
	},
	{
		id: "visibility",
		tone: "info",
		label: "Team and Roles need Prototype",
		section: SETTINGS_HREF,
	},
];

describe("defaultPins", () => {
	it("gives a builder the dashboard, flows, events and data studio", () => {
		expect(
			defaultPins(items(), { developerMode: true, sellsInStore: false }),
		).toEqual([CONFIG_ROUTES.dashboard, FLOWS, EVENTS, DATA_STUDIO]);
	});

	it("fills gaps with open sections when the wanted ones are hidden", () => {
		const pins = defaultPins(items({ developerMode: false }), {
			developerMode: false,
			sellsInStore: false,
		});
		expect(pins).toHaveLength(4);
		expect(pins[0]).toBe(CONFIG_ROUTES.dashboard);
		expect(pins).toContain(STORAGE);
		expect(pins).toContain(TEAM);
		expect(pins).not.toContain(SETTINGS_HREF);
	});

	it("skips locked sections", () => {
		const pins = defaultPins(items({ visibility: IAppVisibility.Private }), {
			developerMode: false,
			sellsInStore: false,
		});
		expect(pins).not.toContain(TEAM);
	});

	it("adds monetization for a store app's owner", () => {
		expect(
			defaultPins(items(), { developerMode: true, sellsInStore: true }),
		).toContain("/library/config/sales");
	});
});

describe("pins", () => {
	it("drops stored pins the app no longer lists", () => {
		const listed = items({ developerMode: false });
		expect(resolvePins([FLOWS, STORAGE], listed, [])).toEqual([STORAGE]);
	});

	it("falls back to the defaults when nothing is stored", () => {
		expect(resolvePins(undefined, items(), [FLOWS])).toEqual([FLOWS]);
	});

	it("caps pins and never unpins the last one", () => {
		const full = Array.from({ length: MAX_PINS }, (_, i) => `/p/${i}`);
		expect(pinSection(full, "/p/x")).toEqual(full);
		expect(unpinSection(["/p/0"], "/p/0")).toEqual(["/p/0"]);
	});

	it("keeps Settings out of the desktop tabs but not the phone bar", () => {
		const pins = [SETTINGS_HREF, FLOWS];
		expect(desktopTabs(pins)).toEqual([FLOWS]);
		expect(phoneTabs(pins)).toEqual([SETTINGS_HREF, FLOWS]);
	});

	it("moves a section into the phone bar's last slot", () => {
		const pins = [CONFIG_ROUTES.dashboard, FLOWS, EVENTS, DATA_STUDIO];
		expect(phoneBarDisplaced(pins)).toBe(DATA_STUDIO);
		const next = moveIntoPhoneBar(pins, TEMPLATES);
		expect(phoneTabs(next)).toEqual([
			CONFIG_ROUTES.dashboard,
			FLOWS,
			EVENTS,
			TEMPLATES,
		]);
		expect(next).toContain(DATA_STUDIO);
		expect(phoneTabs(moveIntoPhoneBar(next, DATA_STUDIO))).toContain(
			DATA_STUDIO,
		);
	});
});

describe("sectionBadges", () => {
	it("counts critical and warning signals per section", () => {
		const badges = sectionBadges(SIGNALS);
		expect(badges.get(FLOWS)).toEqual({ count: 2, tone: "critical" });
		expect(badges.get(EVENTS)).toEqual({ count: 1, tone: "warning" });
		expect(badges.has(SETTINGS_HREF)).toBe(false);
	});
});

describe("buildSuggestions", () => {
	const listed = items();
	const badges = sectionBadges(SIGNALS);

	it("leaves out what the bar already shows with a count", () => {
		const suggestions = buildSuggestions({
			items: listed,
			activeHref: CONFIG_ROUTES.dashboard,
			signals: SIGNALS,
			shownInBar: new Set([FLOWS, EVENTS, SETTINGS_HREF]),
			badges,
			habits: [],
		});
		expect(suggestions.map((s) => s.item.href)).toEqual([
			CONFIG_ROUTES.publishing,
			SETTINGS_HREF,
		]);
	});

	it("suggests flows once they leave the bar", () => {
		const suggestions = buildSuggestions({
			items: listed,
			signals: SIGNALS,
			shownInBar: new Set([EVENTS]),
			badges,
			habits: [],
		});
		const first = suggestions[0];
		expect(first?.item.href).toBe(FLOWS);
		expect(first?.kind === "attention" && first.more).toBe(1);
	});

	it("adds a habit only when it repeats and is not in the bar", () => {
		const suggestions = buildSuggestions({
			items: listed,
			activeHref: DATA_STUDIO,
			signals: [],
			shownInBar: new Set([FLOWS]),
			badges: new Map(),
			habits: [
				{ to: FLOWS, count: 9 },
				{ to: STORAGE, count: 4 },
				{ to: TEMPLATES, count: 2 },
			],
		});
		expect(suggestions.map((s) => s.item.href)).toEqual([STORAGE]);
	});

	it("never suggests a section someone else has to unlock", () => {
		const locked = items({ can: () => false });
		expect(
			buildSuggestions({
				items: locked,
				signals: SIGNALS,
				shownInBar: new Set(),
				badges,
				habits: [],
			}).map((s) => s.item.href),
		).toEqual([SETTINGS_HREF]);
	});
});

describe("recentSections", () => {
	it("drops the current section and what the bar shows", () => {
		expect(
			recentSections(
				[TEMPLATES, FLOWS, STORAGE],
				items(),
				STORAGE,
				new Set([FLOWS]),
			).map((item) => item.href),
		).toEqual([TEMPLATES]);
	});
});

describe("searchSections", () => {
	const anchors = [
		{ section: SETTINGS_HREF, hash: "danger", label: "Danger zone" },
	];

	it("finds settings inside a section", () => {
		const hits = searchSections(items(), anchors, "danger");
		expect(hits).toHaveLength(1);
		expect(hits[0]?.item.href).toBe(SETTINGS_HREF);
		expect(hits[0]?.anchor?.hash).toBe("danger");
	});

	it("matches section labels before their parts", () => {
		const hits = searchSections(items(), anchors, "set");
		expect(hits[0]?.anchor).toBeUndefined();
	});

	it("returns nothing for a blank query", () => {
		expect(searchSections(items(), anchors, "  ")).toEqual([]);
	});
});

describe("groupSections", () => {
	it("keeps nav order", () => {
		expect(groupSections(items()).map((g) => g.group)).toEqual([
			"General",
			"Build",
			"Data",
			"Collaborate",
			"Insights",
		]);
	});
});
