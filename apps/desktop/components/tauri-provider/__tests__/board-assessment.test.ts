import { beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), fetcher: vi.fn() }));
vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
	...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
	invoke: mocks.invoke,
}));
vi.mock("../../../lib/api", () => ({
	fetcher: mocks.fetcher,
	streamFetcher: vi.fn(),
}));

import { BoardState, localSummaryArgs } from "../board-state";

const ASSESSMENT = {
	grade: "C",
	grades: {
		security: "A",
		privacy: "C",
		governance: "A",
		reliability: "A",
		performance: "A",
		cost: "A",
	},
	findings: [],
	counts: { blocking: 0, high: 0, medium: 1, low: 0, accepted: 0 },
	profile: {
		usesAi: true,
		externalModels: false,
		personalData: true,
		untrustedInput: false,
		actsAutonomously: false,
		effects: ["model_call"],
	},
	knownNodes: 3,
	nodeCount: 3,
};

function backend(offline = false) {
	return {
		isLocalOnly: vi.fn().mockResolvedValue(offline),
		isOffline: vi.fn().mockResolvedValue(offline),
		profile: { id: "profile", hub: "hub" },
		auth: {
			isAuthenticated: true,
			user: { access_token: "token", profile: { sub: "user" } },
		},
		queryClient: {},
		backgroundTaskHandler: vi.fn(),
	};
}

beforeEach(() => {
	mocks.invoke.mockReset();
	mocks.fetcher.mockReset();
	vi.spyOn(console, "warn").mockImplementation(() => {});
});

describe("local summary arguments", () => {
	test("every requested include becomes its own native flag", () => {
		expect(
			localSummaryArgs("app", ["metrics", "node_types", "assessment"]),
		).toEqual({
			appId: "app",
			withNodeTypes: true,
			withMetrics: true,
			withAssessment: true,
		});
		expect(localSummaryArgs("app")).toEqual({
			appId: "app",
			withNodeTypes: false,
			withMetrics: false,
			withAssessment: false,
		});
	});

	test("an offline listing asks the native command for assessments", async () => {
		mocks.invoke.mockResolvedValue([]);
		const state = new BoardState(backend(true) as never);

		await state.getBoardSummaries("app", ["assessment"]);
		expect(mocks.invoke).toHaveBeenCalledWith("get_app_board_summaries", {
			appId: "app",
			withNodeTypes: false,
			withMetrics: false,
			withAssessment: true,
		});
		expect(mocks.fetcher).not.toHaveBeenCalled();
	});
});

describe("board assessment", () => {
	test("an online app is assessed by the hub with its app context", async () => {
		const source = backend();
		mocks.fetcher.mockResolvedValue(ASSESSMENT);
		const state = new BoardState(source as never);

		expect(await state.getBoardAssessment("app", "board")).toEqual(ASSESSMENT);
		expect(mocks.fetcher).toHaveBeenCalledWith(
			source.profile,
			"apps/app/board/board/assessment",
			expect.objectContaining({ method: "GET" }),
			source.auth,
		);
		expect(mocks.invoke).not.toHaveBeenCalled();
	});

	test("an offline app is assessed on the device", async () => {
		mocks.invoke.mockResolvedValue(ASSESSMENT);
		const state = new BoardState(backend(true) as never);

		expect(await state.getBoardAssessment("app", "board")).toEqual(ASSESSMENT);
		expect(mocks.invoke).toHaveBeenCalledWith("assess_board", {
			appId: "app",
			boardId: "board",
		});
		expect(mocks.fetcher).not.toHaveBeenCalled();
	});

	test("a failed or malformed hub answer falls back to the device", async () => {
		mocks.invoke.mockResolvedValue(ASSESSMENT);
		const state = new BoardState(backend() as never);

		mocks.fetcher.mockRejectedValueOnce(new Error("Hub unavailable"));
		expect(await state.getBoardAssessment("app", "board")).toEqual(ASSESSMENT);

		mocks.fetcher.mockResolvedValueOnce({ grade: "A" });
		expect(await state.getBoardAssessment("app", "board")).toEqual(ASSESSMENT);
		expect(mocks.invoke).toHaveBeenCalledTimes(2);
	});
});
