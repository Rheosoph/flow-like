import type { ISettingsProfile } from "@flow-like/flow-like-ui/types";
import { afterEach, describe, expect, test, vi } from "vitest";
import { type WebBackendRef, getApiAccountId } from "./api-utils";
import { WebUserState } from "./user-state";

function backend(subject = "user-a"): WebBackendRef {
	return {
		auth: {
			isAuthenticated: true,
			user: {
				access_token: subject,
				profile: { sub: subject, iss: "https://login.test" },
			},
		},
	} as WebBackendRef;
}

function pendingResponse() {
	let resolve!: (response: Response) => void;
	const promise = new Promise<Response>((done) => {
		resolve = done;
	});
	return { promise, resolve };
}

const profile = {
	id: "profile-a",
	name: "Workspace",
	hub: "api.test",
	user_id: "user-a",
	created_at: "2026-09-01",
	updated_at: "2026-09-01",
};

afterEach(() => {
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
	vi.restoreAllMocks();
});

describe("account reads in one synchronous fan-out", () => {
	test("derives the selected profile and settings list from one HTTP read", async () => {
		const response = pendingResponse();
		const request = vi.fn(async () => (await response.promise).clone());
		vi.stubGlobal("fetch", request);
		const state = new WebUserState(backend());
		const selected = state.getSettingsProfile();
		const profiles = state.getAllSettingsProfiles();
		response.resolve(Response.json([profile]));
		expect((await selected).hub_profile.id).toBe("profile-a");
		expect((await profiles).map((entry) => entry.hub_profile.id)).toEqual([
			"profile-a",
		]);
		expect(request).toHaveBeenCalledTimes(1);
		await state.getProfiles();
		expect(request).toHaveBeenCalledTimes(2);
	});

	test("shares same-turn user info, keeping explicit refetches fresh", async () => {
		const response = pendingResponse();
		const request = vi.fn(async () => (await response.promise).clone());
		vi.stubGlobal("fetch", request);
		const state = new WebUserState(backend());
		const first = state.getInfo();
		const second = state.getInfo();
		response.resolve(Response.json({ id: "user-a" }));
		expect(await first).toEqual(await second);
		expect(request).toHaveBeenCalledTimes(1);
		await state.getInfo();
		expect(request).toHaveBeenCalledTimes(2);
	});

	test("never joins a pending request from another account or backend", async () => {
		const responses = [pendingResponse(), pendingResponse(), pendingResponse()];
		const request = vi.fn(
			() => responses[request.mock.calls.length - 1].promise,
		);
		vi.stubGlobal("fetch", request);
		const reference = backend();
		const state = new WebUserState(reference);
		const first = state.getInfo();
		reference.auth = backend("user-b").auth;
		const second = state.getInfo();
		const other = new WebUserState(reference).getInfo();
		const settled = Promise.allSettled([first, second, other]);
		responses.forEach((entry, index) =>
			entry.resolve(Response.json({ id: `api-${index}` })),
		);
		const result = await settled;
		expect(result[0].status).toBe("rejected");
		expect(result[1]).toEqual({ status: "fulfilled", value: { id: "api-1" } });
		expect(result[2]).toEqual({ status: "fulfilled", value: { id: "api-2" } });
		expect(getApiAccountId(reference)).toBe("api-2");
		expect(request).toHaveBeenCalledTimes(3);
	});

	test("API identity can differ from the OIDC subject and clears on logout or account change", async () => {
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => Response.json({ id: "api-pairwise-subject" })),
		);
		const reference = backend("spa-pairwise-subject");
		await new WebUserState(reference).getInfo();
		expect(reference.auth?.user?.profile.sub).toBe("spa-pairwise-subject");
		expect(getApiAccountId(reference)).toBe("api-pairwise-subject");
		reference.auth = backend("someone-else").auth;
		expect(getApiAccountId(reference)).toBeUndefined();
		reference.auth = backend("spa-pairwise-subject").auth;
		if (!reference.auth) throw new Error("Missing test authentication");
		reference.auth.isAuthenticated = false;
		expect(getApiAccountId(reference)).toBeUndefined();
	});

	test("a failed shared read is retried by the next caller", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const response = pendingResponse();
		const request = vi.fn(async () => (await response.promise).clone());
		vi.stubGlobal("fetch", request);
		const state = new WebUserState(backend());
		const first = state.getInfo();
		const second = state.getInfo();
		response.resolve(
			Response.json({ message: "Unavailable" }, { status: 503 }),
		);
		const result = await Promise.allSettled([first, second]);
		expect(result.map((entry) => entry.status)).toEqual([
			"rejected",
			"rejected",
		]);
		request.mockImplementation(() =>
			Promise.resolve(Response.json({ id: "user-a" })),
		);
		await expect(state.getInfo()).resolves.toEqual({ id: "user-a" });
		expect(request).toHaveBeenCalledTimes(2);
	});

	test("a successful write makes the next read independent of older in-flight reads", async () => {
		const old = pendingResponse();
		let reads = 0;
		const request = vi.fn((_url: string, options: RequestInit) => {
			if (options.method === "POST") return Promise.resolve(Response.json({}));
			return ++reads === 1
				? old.promise
				: Promise.resolve(Response.json([{ ...profile, name: "Updated" }]));
		});
		vi.stubGlobal("fetch", request);
		const state = new WebUserState(backend());
		const first = state.getProfiles();
		await state.updateProfileShortcuts(
			{ hub_profile: profile } as unknown as ISettingsProfile,
			[],
		);
		expect((await state.getProfiles())[0].name).toBe("Updated");
		old.resolve(Response.json([profile]));
		expect((await first)[0].name).toBe("Workspace");
		expect(reads).toBe(2);
	});

	test("a post-await read starts fresh while the initial response is still pending", async () => {
		const old = pendingResponse();
		const fresh = pendingResponse();
		const request = vi.fn(() =>
			request.mock.calls.length === 1 ? old.promise : fresh.promise,
		);
		vi.stubGlobal("fetch", request);
		const state = new WebUserState(backend());
		const first = state.getProfiles();
		await Promise.resolve();
		const second = state.getProfiles();
		const third = state.getProfiles();
		// The session is prepared asynchronously before each request goes out.
		await vi.waitFor(() => expect(request).toHaveBeenCalledTimes(2));
		old.resolve(Response.json([profile]));
		fresh.resolve(Response.json([{ ...profile, name: "Updated" }]));
		expect((await first)[0].name).toBe("Workspace");
		expect((await second)[0].name).toBe("Updated");
		expect((await third)[0].name).toBe("Updated");
	});
});
