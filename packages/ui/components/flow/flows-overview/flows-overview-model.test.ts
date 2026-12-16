import { describe, expect, test } from "bun:test";
import type {
	IAssessmentDimension,
	IAssessmentFinding,
	IAssessmentGrade,
} from "../../../lib/board-assessment";
import type { IBoardSummary } from "../../../lib/schema/flow/board-summary";
import type { IEvent } from "../../../lib/schema/flow/event";
import type { PageListItem } from "../../../state/backend-state/page-state";
import {
	BAND_ORDER,
	type IFlowRow,
	appWideWorstGrade,
	buildFlowRow,
	groupIntoBands,
	indexPages,
	sortRows,
	withNodeParam,
} from "./flows-overview-model";

const board = (id: string) =>
	({
		id,
		name: id,
		description: "",
		nodeCount: 0,
		connectionCount: 0,
		variableCount: 0,
		layerCount: 0,
		pages: [],
	}) as unknown as IBoardSummary;

const index = (pages: PageListItem[]) => indexPages("app", pages);

const page = (pageId: string, boardId?: string): PageListItem => ({
	appId: "app",
	pageId,
	boardId,
	name: `Page ${pageId}`,
});

const event = (id: string, boardId: string, defaultPageId?: string): IEvent =>
	({
		id,
		name: id,
		board_id: boardId,
		default_page_id: defaultPageId ?? null,
		node_id: defaultPageId ? "" : "start",
	}) as unknown as IEvent;

const pageIds = (pages: PageListItem[]) => pages.map((item) => item.pageId);

describe("flow row pages", () => {
	test("lists a page an event binds to the board even when another board owns it", () => {
		const pages = index([page("setup", "editor"), page("own", "studio")]);
		const row = buildFlowRow(
			board("studio"),
			[event("route", "studio", "setup")],
			pages,
		);

		expect(pageIds(row.pages)).toEqual(["own", "setup"]);
		expect(row.pages.find((item) => item.pageId === "setup")?.boardId).toBe(
			"editor",
		);
		expect(row.ownedPageCount).toBe(1);
	});

	test("does not repeat an owned page its own route binds", () => {
		const row = buildFlowRow(
			board("studio"),
			[event("route", "studio", "own"), event("again", "studio", "own")],
			index([page("own", "studio")]),
		);

		expect(pageIds(row.pages)).toEqual(["own"]);
		expect(row.ownedPageCount).toBe(1);
	});

	test("names a bound page the listing does not carry as unavailable", () => {
		const row = buildFlowRow(
			board("studio"),
			[event("route", "studio", "gone")],
			index([]),
		);

		expect(row.pages).toEqual([
			{ appId: "app", pageId: "gone", name: "gone", unavailable: true },
		]);
		expect(row.ownedPageCount).toBe(0);
	});

	test("flags nothing before the page listing loads", () => {
		const row = buildFlowRow(
			board("studio"),
			[event("route", "studio", "setup")],
			undefined,
		);

		expect(row.pages).toEqual([]);
	});

	test("ignores workflow events and events bound to other boards", () => {
		const row = buildFlowRow(
			board("studio"),
			[event("chat", "studio"), event("elsewhere", "editor", "setup")],
			index([page("setup", "editor")]),
		);

		expect(row.pages).toEqual([]);
	});
});

const assessed = (
	id: string,
	grade: IAssessmentGrade,
	grades: Partial<Record<IAssessmentDimension, IAssessmentGrade>> = {},
	findings: IAssessmentFinding[] = [],
): IBoardSummary =>
	({
		...board(id),
		assessment: {
			grade,
			grades: {
				security: "A",
				privacy: "A",
				governance: "A",
				reliability: "A",
				performance: "A",
				cost: "A",
				...grades,
			},
			findings,
			counts: {
				blocking: 0,
				high: 0,
				medium: 0,
				low: 0,
				accepted: findings.filter((item) => item.accepted).length,
			},
			profile: {
				usesAi: false,
				externalModels: false,
				personalData: false,
				untrustedInput: false,
				actsAutonomously: false,
				effects: [],
			},
			knownNodes: 0,
			nodeCount: 0,
		},
	}) as IBoardSummary;

const finding = (
	fingerprint: string,
	accepted?: IAssessmentFinding["accepted"],
): IAssessmentFinding => ({
	rule: "oversight_missing",
	dimension: "governance",
	severity: "medium",
	fingerprint,
	accepted,
});

const row = (summary: IBoardSummary) => buildFlowRow(summary, [], undefined);
const names = (rows: IFlowRow[]) => rows.map((entry) => entry.board.name);

describe("flow row assessment", () => {
	test("bands follow the grade and a board without assessment is unassessed", () => {
		expect(row(assessed("a", "A")).band).toBe("good");
		expect(row(assessed("b", "B")).band).toBe("good");
		expect(row(assessed("c", "C")).band).toBe("watch");
		expect(row(assessed("d", "D")).band).toBe("risk");
		expect(row(assessed("f", "F")).band).toBe("risk");
		const unassessed = row(board("none"));
		expect(unassessed.band).toBe("unassessed");
		expect(unassessed.grade).toBeUndefined();
		expect(unassessed.findings).toEqual([]);
	});

	test("open findings exclude accepted ones, which are counted apart", () => {
		const entry = row(
			assessed("a", "C", { governance: "C" }, [
				finding("open"),
				finding("risk", "accepted_risk"),
				finding("fp", "false_positive"),
			]),
		);
		expect(entry.findings.map((item) => item.fingerprint)).toEqual(["open"]);
		expect(entry.accepted).toBe(2);
		expect(entry.weakest).toBe("governance");
	});

	test("sorting puts the worst grade first and unassessed boards last", () => {
		const rows = [
			row(board("none")),
			row(assessed("good", "A")),
			row(assessed("risky", "D", { privacy: "D" })),
			row(assessed("watch", "C", { cost: "C" }, [finding("x")])),
		];
		expect(names(sortRows(rows, null))).toEqual([
			"risky",
			"watch",
			"good",
			"none",
		]);
		expect(names(sortRows(rows, "cost"))).toEqual([
			"watch",
			"good",
			"risky",
			"none",
		]);
	});

	test("bands group in a fixed order and the app-wide grade is the worst one", () => {
		const rows = [
			row(assessed("good", "A")),
			row(assessed("risky", "D", { privacy: "D" })),
			row(board("none")),
		];
		const bands = groupIntoBands(rows);
		expect([...bands.keys()]).toEqual(BAND_ORDER);
		expect(names(bands.get("risk") ?? [])).toEqual(["risky"]);
		expect(names(bands.get("unassessed") ?? [])).toEqual(["none"]);
		expect(appWideWorstGrade(rows, "privacy")).toBe("D");
		expect(appWideWorstGrade(rows, "cost")).toBe("A");
		expect(appWideWorstGrade([row(board("none"))], "cost")).toBeUndefined();
	});

	test("a node link extends the board link the host builds", () => {
		expect(withNodeParam("/flow?id=b&app=a", "n 1")).toBe(
			"/flow?id=b&app=a&node=n%201",
		);
		expect(withNodeParam("/flow", "n1")).toBe("/flow?node=n1");
	});
});
