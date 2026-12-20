import { beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	invoke: vi.fn(),
	fetcher: vi.fn(),
	queued: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", async (original) => ({
	...(await original<typeof import("@tauri-apps/api/core")>()),
	invoke: mocks.invoke,
}));
vi.mock("../../../lib/api", () => ({ fetcher: mocks.fetcher, put: vi.fn() }));
vi.mock("../../../lib/apps-db", () => ({
	appsDB: { visibility: { put: vi.fn() } },
}));
vi.mock("@flow-like/flow-like-ui", async () => ({
	...(await vi.importActual("@flow-like/flow-like-ui/lib/schema/app/app")),
	offlineSyncDB: {
		commands: {
			where: () => ({
				equals: (appId: string) => ({
					filter: (predicate: (row: unknown) => boolean) => ({
						first: async () => mocks.queued(appId).find(predicate),
					}),
				}),
			}),
		},
	},
}));

import type { TauriBackend } from "../../tauri-provider";
import { AppState } from "../app-state";

const profile = { id: "profile", hub: "hub.example" };
const auth = { isAuthenticated: true, user: { access_token: "token" } };
const review = {
	revision: "r1",
	source_app_id: "original",
	items: [],
	has_base: true,
};
const apply = { revision: "r1", selected: ["page:p", "widget:w", "board:b"] };
const local = {
	id: "fork",
	visibility: "Offline",
	forked_from: "original",
	fork_id_seeds: ["s1", "s2"],
};
const file = { path: "snapshot.pb", url: "https://hub.example/signed" };

function fixture(offline: boolean, sourceInProfile = true) {
	const pending: Promise<unknown>[] = [];
	const backend = {
		profile,
		auth,
		backgroundTaskHandler: (task: Promise<unknown>) => pending.push(task),
		isLocalOnly: async () => offline,
		userState: {
			getProfile: async () => ({
				apps: sourceInProfile ? [{ app_id: "original" }] : [],
			}),
		},
		boardState: {
			getBoard: vi.fn(),
			listBoardEditJobs: vi.fn().mockResolvedValue([]),
		},
		pageState: { getPage: vi.fn() },
		widgetState: { getWidget: vi.fn() },
	};
	return {
		state: new AppState(backend as unknown as TauriBackend),
		backend,
		pending,
	};
}

beforeEach(() => {
	vi.resetAllMocks();
	mocks.queued.mockReturnValue([]);
});

describe("desktop upstream changes", () => {
	test("a hosted preview sends an empty request and leaves local copies alone", async () => {
		const { state, pending } = fixture(false);
		mocks.fetcher.mockResolvedValue(review);
		expect(await state.mergeUpstream("fork", {})).toBe(review);
		expect(mocks.fetcher).toHaveBeenCalledWith(
			profile,
			"apps/fork/fork/upstream",
			{ method: "POST", body: "{}" },
			auth,
		);
		expect(pending).toHaveLength(0);
		expect(mocks.invoke).not.toHaveBeenCalled();
	});

	test("a hosted apply ignores completed receipts and refreshes the selected drafts", async () => {
		const { state, pending, backend } = fixture(false);
		mocks.queued.mockReturnValue([
			{ pendingReceiptAck: "receipt", chunks: [] },
		]);
		mocks.fetcher
			.mockResolvedValueOnce({ ...review, applied: 3 })
			.mockResolvedValueOnce({ id: "fork" });
		await state.mergeUpstream("fork", apply);
		await Promise.all(pending);
		expect(mocks.fetcher).toHaveBeenCalledWith(
			profile,
			"apps/fork/fork/upstream",
			{ method: "POST", body: JSON.stringify(apply) },
			auth,
		);
		expect(backend.boardState.getBoard).toHaveBeenCalledWith(
			"fork",
			"b",
			undefined,
			true,
		);
		expect(backend.pageState.getPage).toHaveBeenCalledWith("fork", "p");
		expect(backend.widgetState.getWidget).toHaveBeenCalledWith("fork", "w");
	});

	test("an offline original in this profile needs no hub", async () => {
		const { state } = fixture(true);
		mocks.invoke
			.mockResolvedValueOnce(local)
			.mockResolvedValueOnce({ id: "original", visibility: "Offline" })
			.mockResolvedValueOnce(review);
		expect(await state.mergeUpstream("fork", {})).toBe(review);
		expect(mocks.invoke).toHaveBeenLastCalledWith("merge_upstream", {
			appId: "fork",
			request: {},
			file: undefined,
		});
		expect(mocks.fetcher).not.toHaveBeenCalled();
	});

	test.each([true, false])(
		"a hosted original uses its signed snapshot even if cached (in profile %s)",
		async (inProfile) => {
			const { state } = fixture(true, inProfile);
			mocks.invoke.mockResolvedValueOnce(local);
			if (inProfile)
				mocks.invoke.mockResolvedValueOnce({
					id: "original",
					visibility: "Public",
				});
			mocks.invoke.mockResolvedValueOnce(review);
			mocks.fetcher.mockResolvedValue(file);
			await state.mergeUpstream("fork", apply);
			expect(mocks.fetcher).toHaveBeenCalledWith(
				profile,
				"apps/original/fork/upstream/snapshot",
				{
					method: "POST",
					body: JSON.stringify({ app_id: "fork", fork_id_seeds: ["s1", "s2"] }),
				},
				auth,
			);
			expect(mocks.invoke).toHaveBeenLastCalledWith("merge_upstream", {
				appId: "fork",
				request: apply,
				file,
			});
			if (!inProfile)
				expect(mocks.invoke).not.toHaveBeenCalledWith("get_app", {
					appId: "original",
				});
		},
	);

	test("a failed signed request never falls back to the device cache", async () => {
		const { state } = fixture(true, false);
		mocks.invoke.mockResolvedValueOnce(local);
		mocks.fetcher.mockRejectedValue(new Error("Access denied"));
		await expect(state.mergeUpstream("fork", apply)).rejects.toThrow(
			"Access denied",
		);
		expect(mocks.invoke).toHaveBeenCalledTimes(1);
	});

	test("a missing ID mapping stops before requesting a snapshot", async () => {
		const { state } = fixture(true, false);
		mocks.invoke.mockResolvedValueOnce({ ...local, fork_id_seeds: null });
		await expect(state.mergeUpstream("fork", {})).rejects.toThrow(
			/predates ID tracking/,
		);
		expect(mocks.fetcher).not.toHaveBeenCalled();
	});

	test("an empty ID mapping keeps original IDs", async () => {
		const { state } = fixture(true, false);
		mocks.invoke.mockResolvedValueOnce({ ...local, fork_id_seeds: [] });
		mocks.fetcher.mockResolvedValue(file);
		await state.mergeUpstream("fork", {});
		expect(mocks.fetcher.mock.calls[0][2].body).toBe(
			JSON.stringify({ app_id: "fork", fork_id_seeds: [] }),
		);
	});

	test.each([true, false])(
		"queued edits block apply before any writes (offline %s)",
		async (offline) => {
			const { state } = fixture(offline);
			mocks.queued.mockReturnValue([{ chunks: [[{}]] }]);
			await expect(state.mergeUpstream("fork", apply)).rejects.toThrow(
				/syncing/,
			);
			expect(mocks.queued).toHaveBeenCalledWith("fork");
			expect(mocks.fetcher).not.toHaveBeenCalled();
			expect(mocks.invoke).not.toHaveBeenCalled();
		},
	);

	test("an unfinished native delivery blocks an apply", async () => {
		const { state, backend } = fixture(false);
		backend.boardState.listBoardEditJobs.mockResolvedValue([
			{ phase: "applied_pending_delivery" },
		]);
		await expect(state.mergeUpstream("fork", apply)).rejects.toThrow(/syncing/);
		expect(mocks.fetcher).not.toHaveBeenCalled();
	});
});
