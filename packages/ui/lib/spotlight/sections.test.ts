import { describe, expect, test } from "bun:test";
import {
	type SpotlightItem,
	type SpotlightRecent,
	itemKind,
} from "../../state/spotlight-state";
import { parsePrefix } from "./kinds";
import {
	type SectionInput,
	buildScopeSections,
	buildSections,
	flattenSearchable,
} from "./sections";

const noop = () => {};

const item = (
	id: string,
	label: string,
	extra: Partial<SpotlightItem> = {},
): SpotlightItem => ({ id, type: "action", label, action: noop, ...extra });

const labels: SectionInput["labels"] = {
	kind: (kind) => kind,
	plural: (kind) => `${kind}s`,
	topHit: "Top hit",
	results: "Results",
	related: "Related",
	askABot: "Ask a bot",
	askTypeQuestion: "Type a question",
	nothingMatches: (query) => `Nothing matches ${query}`,
	nothingIn: (scope, query) => `Nothing in ${scope} matches ${query}`,
	pinned: "Pinned",
	recent: "Recent",
	bots: "Your bots",
	places: "Go to",
	chats: "Chats",
};

const ask = item("ask:general", "Ask Assistant", { kind: "ask" });

function input(patch: Partial<SectionInput>): SectionInput {
	return {
		items: [],
		groups: [],
		query: "",
		chip: "all",
		recents: [],
		pinned: [],
		frecency: {},
		askRows: [ask],
		labels,
		fromSnapshot: () => null,
		kindOf: itemKind,
		now: 0,
		...patch,
	};
}

const ids = (sections: ReturnType<typeof buildSections>) =>
	sections.map((section) => [section.id, section.items.map((i) => i.id)]);

describe("buildSections, empty field", () => {
	test("the page's commands come first, whatever their priority", () => {
		const sections = buildSections(
			input({
				items: [
					item("home", "Home", { type: "navigation", group: "navigation" }),
					item("explorer", "Explorer", { group: "board" }),
				],
				groups: [
					{ id: "navigation", label: "Navigation", priority: 100 },
					{ id: "board", label: "Lead scoring", priority: 5, context: true },
				],
			}),
		);
		expect(sections[0]).toMatchObject({
			id: "group:board",
			title: "Lead scoring",
		});
		expect(ids(sections)).toEqual([
			["group:board", ["explorer"]],
			["places", ["home"]],
		]);
	});

	test("an item shows once, even when pinned and recent", () => {
		const recent: SpotlightRecent = {
			id: "crm",
			label: "CRM",
			kind: "app",
			at: 1,
		};
		const sections = buildSections(
			input({
				items: [item("crm", "CRM", { kind: "app" })],
				pinned: [recent],
				recents: [recent],
			}),
		);
		expect(ids(sections)).toEqual([["pinned", ["crm"]]]);
	});

	test("a remembered item whose source is not loaded comes from its snapshot", () => {
		const sections = buildSections(
			input({
				recents: [
					{
						id: "board:x",
						label: "Old board",
						kind: "board",
						href: "/x",
						at: 1,
					},
				],
				fromSnapshot: (recent) =>
					item(recent.id, recent.label, { kind: recent.kind }),
			}),
		);
		expect(ids(sections)).toEqual([["recent", ["board:x"]]]);
	});

	test("search-only and sub-items stay hidden", () => {
		const sections = buildSections(
			input({
				items: [
					item("fleet", "Fleet", {
						type: "navigation",
						subItems: [item("device-1", "Edge box")],
					}),
					item("hidden", "Hidden", { type: "navigation", searchOnly: true }),
				],
			}),
		);
		expect(ids(sections)).toEqual([["places", ["fleet"]]]);
	});

	test("a chip lists its kinds grouped", () => {
		const sections = buildSections(
			input({
				chip: "build",
				items: [
					item("a", "CRM", { kind: "app" }),
					item("b", "Lead scoring", { kind: "board" }),
					item("c", "Theme", { kind: "command" }),
				],
			}),
		);
		expect(ids(sections)).toEqual([
			["kind:app", ["a"]],
			["kind:board", ["b"]],
		]);
	});
});

describe("buildSections, typing", () => {
	const items = [
		item("crm", "CRM", { kind: "app" }),
		item("lead", "Lead scoring", { kind: "board", context: "CRM" }),
		item("leads", "leads", { kind: "table", context: "CRM" }),
		item("theme", "Theme…", { kind: "command" }),
	];

	test("one ranked list: top hit, results, then the ask row", () => {
		const sections = buildSections(input({ items, query: "lead" }));
		expect(ids(sections)).toEqual([
			["top", ["lead"]],
			["results", ["leads"]],
			["ask", ["ask:general"]],
		]);
	});

	test("habit reorders near ties but never beats a better match", () => {
		const sections = buildSections(
			input({
				items,
				query: "lead",
				frecency: { leads: { count: 1000, lastUsed: 0 } },
			}),
		);
		expect(sections[0].items[0].id).toBe("leads");
		const weak = buildSections(
			input({
				items: [
					item("exact", "Lead scoring"),
					item("weak", "Pipeline", { keywords: ["lead"] }),
				],
				query: "lead",
				frecency: { weak: { count: 1000, lastUsed: 0 } },
			}),
		);
		expect(weak[0].items[0].id).toBe("exact");
	});

	test("a question puts the ask row on top", () => {
		const sections = buildSections(
			input({ items, query: "why is lead scoring slow?" }),
		);
		expect(ids(sections)).toEqual([
			["top", ["ask:general"]],
			["related", ["lead", "leads"]],
		]);
	});

	test("nothing found offers the bot", () => {
		const sections = buildSections(input({ items, query: "zebra" }));
		expect(sections).toEqual([
			{ id: "none", title: "Nothing matches zebra", items: [ask] },
		]);
	});

	test("sub-items are found from the top level, labelled with their parent", () => {
		const sections = buildSections(
			input({
				items: [
					item("fleet", "Fleet", {
						type: "navigation",
						subItems: [item("device-1", "Edge box")],
					}),
				],
				query: "edge",
			}),
		);
		expect(sections[0].items[0]).toMatchObject({
			id: "device-1",
			context: "Fleet",
		});
	});

	test("the ask chip lists every bot and matching chats", () => {
		const second = item("ask:flux", "Ask Flux", { kind: "ask" });
		const sections = buildSections(
			input({
				chip: "ask",
				query: "invoice",
				askRows: [ask, second],
				items: [
					item("chat-1", "Invoice questions", { kind: "chat" }),
					item("chat-2", "Weekend plans", { kind: "chat" }),
				],
			}),
		);
		expect(ids(sections)).toEqual([
			["ask", ["ask:general", "ask:flux"]],
			["chats", ["chat-1"]],
		]);
	});
});

describe("flattenSearchable", () => {
	test("dedupes by id, first wins", () => {
		const flat = flattenSearchable([item("a", "One"), item("a", "Two")]);
		expect(flat.map((entry) => entry.label)).toEqual(["One"]);
	});
});

describe("buildScopeSections", () => {
	const items = [
		item("b1", "Lead scoring", { kind: "board" }),
		item("p1", "Pipeline", { kind: "page" }),
	];

	test("empty field groups by section", () => {
		expect(
			buildScopeSections({
				items,
				query: "",
				scopeLabel: "CRM",
				ask,
				labels,
				kindOf: itemKind,
			}).map((section) => section.title),
		).toEqual(["boards", "pages"]);
	});

	test("typing ranks inside the scope and offers the bot last", () => {
		const sections = buildScopeSections({
			items,
			query: "zebra",
			scopeLabel: "CRM",
			ask,
			labels,
			kindOf: itemKind,
		});
		expect(sections).toEqual([
			{ id: "ask", title: "Nothing in CRM matches zebra", items: [ask] },
		]);
	});
});

describe("parsePrefix", () => {
	test("maps the leading character to its chip", () => {
		expect(parsePrefix("#lead")).toEqual({ chip: "build", rest: "lead" });
		expect(parsePrefix("? why")).toEqual({ chip: "ask", rest: "why" });
		expect(parsePrefix("lead")).toBeNull();
	});
});
