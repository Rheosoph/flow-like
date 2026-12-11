import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
const mocks = vi.hoisted(() => ({
	put: vi.fn(),
	post: vi.fn(),
	fetcher: vi.fn(),
	fetch: vi.fn(),
}));
vi.mock("@flow-like/flow-like-ui", () => ({
	IExecutionStage: {},
	ILogLevel: {},
	toWireVisibility: vi.fn(),
	isAzureBlobStorageUrl: () => false,
}));
vi.mock("./api-utils", () => ({
	apiGet: vi.fn(),
	apiPut: mocks.put,
	apiPost: mocks.post,
	apiDelete: vi.fn(),
	apiPatch: vi.fn(),
}));
vi.mock("../api", () => ({ fetcher: mocks.fetcher }));
import { learnApi } from "../learn-api";
import { WebAppState } from "./app-state";
import { WebTeamState } from "./team-state";

const file = new File(["fixture"], "logo.png", { type: "image/png" });
const auth = { user: { access_token: "synthetic-token" } };
const prepared = {
	signed_url: "https://bucket.test/source.png",
	upload_id: "upload1",
};
beforeEach(() => {
	vi.resetAllMocks();
	vi.stubGlobal("fetch", mocks.fetch);
	mocks.put.mockResolvedValue(prepared);
	mocks.fetcher.mockResolvedValue(prepared);
	mocks.fetch.mockResolvedValue(new Response(null));
});
afterEach(() => vi.unstubAllGlobals());

describe("browser artwork completion", () => {
	test("app artwork carries language through preparation and completion", async () => {
		await new WebAppState({ auth } as never).pushAppMedia(
			"app1",
			"thumbnail",
			file,
			"de",
		);
		const prepare = new URL(mocks.put.mock.calls[0][0], "https://api.test/");
		const complete = new URL(mocks.post.mock.calls[0][0], "https://api.test/");
		expect(prepare.searchParams.get("completion")).toBe("true");
		expect(complete.pathname).toBe("/apps/app1/meta/media/upload1/complete");
		expect(complete.searchParams.get("language")).toBe("de");
		expect(mocks.fetch).toHaveBeenCalledTimes(1);
	});
	test("group artwork cannot lose its group target at completion", async () => {
		await new WebTeamState({ auth } as never).pushGroupMedia(
			"app1",
			"group1",
			"icon",
			file,
		);
		for (const path of [
			mocks.put.mock.calls[0][0],
			mocks.post.mock.calls[0][0],
		]) {
			const url = new URL(path, "https://api.test/");
			expect(url.searchParams.get("group_id")).toBe("group1");
			expect(url.searchParams.get("language")).toBe("en");
		}
	});
	test("app artwork still uploads to a server without completion", async () => {
		mocks.put.mockResolvedValue({ signed_url: prepared.signed_url });
		await new WebAppState({ auth } as never).pushAppMedia("app1", "icon", file);
		expect(mocks.fetch).toHaveBeenCalledTimes(1);
		expect(mocks.fetch.mock.calls[0][0]).toBe(prepared.signed_url);
		expect(mocks.post).not.toHaveBeenCalled();
	});
	test("failed app uploads do not request completion", async () => {
		mocks.fetch.mockResolvedValue(new Response("denied", { status: 403 }));
		await expect(
			new WebAppState({ auth } as never).pushAppMedia("app1", "icon", file),
		).rejects.toThrow("403");
		expect(mocks.post).not.toHaveBeenCalled();
	});
	test("course artwork uses its course completion endpoint", async () => {
		await learnApi.uploadCourseMedia(
			{} as never,
			auth as never,
			"course1",
			"icon",
			file,
			"de",
		);
		expect(mocks.fetcher.mock.calls).toHaveLength(2);
		expect(mocks.fetcher.mock.calls[0][1]).toContain("completion=true");
		expect(mocks.fetcher.mock.calls[1][1]).toBe(
			"/courses/course1/meta/media/upload1/complete?language=de",
		);
		expect(mocks.fetcher.mock.calls[1][2]).toEqual({ method: "POST" });
	});
});
