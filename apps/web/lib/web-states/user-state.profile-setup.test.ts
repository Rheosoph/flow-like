import { describe, expect, mock, test } from "bun:test";

const apiGetCalls: Array<{ path: string }> = [];
const apiPostCalls: Array<{ path: string; body: unknown }> = [];

let mockedProfiles: Array<{
	id: string;
	name: string;
	hub: string;
	created_at: string;
	updated_at: string;
	deleted_at?: string | null;
}> = [];
let mockedTemplates: unknown[] = [];
let shouldFailTemplatesFetch = false;

mock.module("./api-utils", () => ({
	apiGet: async (path: string) => {
		apiGetCalls.push({ path });
		if (path === "profile") return mockedProfiles;
		if (path === "info/profiles") {
			if (shouldFailTemplatesFetch) {
				throw new Error("network error");
			}
			return mockedTemplates;
		}
		return [];
	},
	apiGetConditional: async () => ({}),
	apiPost: async (path: string, body: unknown) => {
		apiPostCalls.push({ path, body });
		if (path === "profile/from-template") {
			return {
				profile: {
					id: "created-prof-1",
					name: "Engineering",
					description: "Workspace",
					hub: "https://hub.example.com",
					created_at: "2026-12-10T00:00:00Z",
					updated_at: "2026-12-10T00:00:00Z",
					bit_ids: ["hub:model-1"],
					apps: [],
				},
				joined_app_ids: ["app-1"],
				already_member_app_ids: [],
				skipped_app_ids: [],
				created_bots: [
					{
						id: "bot-created-1",
						template_bot_id: "tpl-bot-1",
						name: "Guide",
					},
				],
				skipped_bots: [],
			};
		}
		if (path.startsWith("profile/")) {
			return {
				profile: {
					id: path.slice("profile/".length),
					name: "Default Profile",
					description: "Your default profile",
					hub: "https://hub.example.com",
					created_at: "2026-12-10T00:00:00Z",
					updated_at: "2026-12-10T00:00:00Z",
					bit_ids: [],
					apps: [],
				},
			};
		}
		return {};
	},
	apiPostBlob: async () => new Blob(),
	apiPostStream: async () => new Response(),
	apiPut: async () => ({}),
	apiDelete: async () => ({}),
	getApiBaseUrl: () => "https://hub.example.com",
}));

import {
	ProfileSetupRequiredError,
	WebUserState,
	isProfileSetupRequiredError,
} from "./user-state";

function makeUserState() {
	return new WebUserState({
		auth: { isAuthenticated: true } as never,
	} as never);
}

describe("WebUserState profile onboarding setup", () => {
	test("getProfile throws ProfileSetupRequiredError when 0 profiles exist and starter templates exist", async () => {
		apiGetCalls.length = 0;
		apiPostCalls.length = 0;
		mockedProfiles = [];
		mockedTemplates = [{ id: "tpl-eng", name: "Engineering", bits: [] }];
		shouldFailTemplatesFetch = false;

		const state = makeUserState();
		let caught: unknown;
		try {
			await state.getProfile();
		} catch (error) {
			caught = error;
		}
		expect(caught).toBeInstanceOf(ProfileSetupRequiredError);
		expect(isProfileSetupRequiredError(caught)).toBe(true);
		expect(apiPostCalls.length).toBe(0);
	});

	test("getProfile creates Default Profile when the hub confirms there are no starter templates", async () => {
		apiPostCalls.length = 0;
		mockedProfiles = [];
		mockedTemplates = [];
		shouldFailTemplatesFetch = false;

		const state = makeUserState();
		const fallbackProfile = await state.getProfile();
		expect(fallbackProfile.name).toBe("Default Profile");
		expect(apiPostCalls.length).toBe(1);
	});

	test("a failed template lookup leaves the profile choice open for retry", async () => {
		apiPostCalls.length = 0;
		mockedProfiles = [];
		shouldFailTemplatesFetch = true;
		const state = makeUserState();
		await expect(state.getProfile()).rejects.toBeInstanceOf(
			ProfileSetupRequiredError,
		);
		shouldFailTemplatesFetch = false;
		mockedTemplates = [{ id: "tpl-eng", name: "Engineering", bits: [] }];
		await expect(state.getProfile()).rejects.toBeInstanceOf(
			ProfileSetupRequiredError,
		);
		expect(apiPostCalls).toHaveLength(0);
	});

	test("instantiateProfileTemplate sends only template_id and allowed metadata (never client apps/bots)", async () => {
		apiPostCalls.length = 0;
		const state = makeUserState();
		const result = await state.instantiateProfileTemplate({
			template_id: "tpl-eng",
			name: "My Engineering",
			// Simulate extra untrusted properties that could be injected at runtime
			...({
				apps: [{ app_id: "injected-admin-app" }],
				template_bots: [{ name: "injected-bot" }],
			} as object),
		});

		expect(apiPostCalls.length).toBe(1);
		expect(apiPostCalls[0].path).toBe("profile/from-template");
		expect(apiPostCalls[0].body).toEqual({
			template_id: "tpl-eng",
			name: "My Engineering",
		});
		expect(result.mode).toBe("hub");
		expect(result.joined_app_ids).toEqual(["app-1"]);
		expect(result.created_bots).toHaveLength(1);
		expect(result.profile.id).toBe("created-prof-1");
	});
});
