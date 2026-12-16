import { expect, mock, test } from "bun:test";
import type { IBackendState } from "../state/backend-state";
import { readInterfaceApproval } from "./interface-approval";

function fixture() {
	const fetch = mock(
		async (
			_profile: unknown,
			_path: string,
			_init: RequestInit,
		): Promise<unknown> => ({ approved: true }),
	);
	const backend = {
		profile: { id: "profile", hub: "hub.example.com" },
		isOffline: async () => true,
		isLocalOnly: async () => false,
		apiState: { fetch },
	} as unknown as IBackendState;
	return { fetch, backend };
}

test("the active hub decides for an uncached app and only an explicit approval counts", async () => {
	const { fetch, backend } = fixture();
	expect(await readInterfaceApproval(backend, "a & b")).toBe(true);
	expect(fetch.mock.calls[0]).toMatchObject([
		backend.profile,
		"apps/a%20%26%20b/interface-approval",
		{ method: "GET", cache: "no-store" },
	]);
	for (const result of [null, {}, { approved: false }, { approved: "true" }]) {
		fetch.mockResolvedValueOnce(result);
		expect(await readInterfaceApproval(backend, "a & b")).toBe(false);
	}
});

test("a local app cannot borrow the approval of a hub app with the same id", async () => {
	const { fetch, backend } = fixture();
	backend.isLocalOnly = async () => true;
	expect(await readInterfaceApproval(backend, "app")).toBe(false);
	expect(fetch).not.toHaveBeenCalled();
});

test("a response for a previous profile cannot approve the new profile's app", async () => {
	const { fetch, backend } = fixture();
	fetch.mockImplementationOnce(async () => {
		if (backend.profile) backend.profile = { ...backend.profile, id: "other" };
		return { approved: true };
	});
	expect(await readInterfaceApproval(backend, "app")).toBe(false);
});
