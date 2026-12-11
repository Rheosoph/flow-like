import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	invoke: vi.fn(),
	fetcher: vi.fn(),
	mkdir: vi.fn(),
	writeFile: vi.fn(),
	fetch: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
	...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
	invoke: mocks.invoke,
}));

vi.mock("@tauri-apps/api/path", async (importOriginal) => ({
	...(await importOriginal<typeof import("@tauri-apps/api/path")>()),
	dirname: async (path: string) => path.replace(/[\\/][^\\/]*$/, ""),
}));

vi.mock("@tauri-apps/plugin-fs", async (importOriginal) => ({
	...(await importOriginal<typeof import("@tauri-apps/plugin-fs")>()),
	mkdir: mocks.mkdir,
	writeFile: mocks.writeFile,
}));

vi.mock("../../../lib/api", () => ({
	fetcher: mocks.fetcher,
	streamFetcher: vi.fn(),
}));

vi.mock("../../../lib/apps-db", () => ({
	appsDB: { visibility: { get: vi.fn(), put: vi.fn() }, shortcuts: {} },
}));

vi.mock("sonner", () => ({
	toast: Object.assign(vi.fn(), {
		success: vi.fn(),
		error: vi.fn(),
		info: vi.fn(),
		warning: vi.fn(),
		dismiss: vi.fn(),
	}),
}));

import { TauriBackend } from "../../tauri-provider";

const APP = "app-1";
const WEBP = new Uint8Array([82, 73, 70, 70]);
const PNG = new File([new Uint8Array([137, 80, 78, 71])], "logo.png", {
	type: "image/png",
});

function backend(offline: boolean) {
	const target = new TauriBackend(
		() => undefined,
		{} as never,
		{
			isAuthenticated: true,
			user: { access_token: "token", profile: { sub: "user-1" } },
		} as never,
		{ id: "profile-1", hub: "hub-1" } as never,
	);
	vi.spyOn(target, "isOffline").mockResolvedValue(offline);
	return target;
}

function localStoreAnswers(uploadUrl: string) {
	mocks.invoke.mockImplementation(async (command: string) => {
		if (command === "encode_app_media") return WEBP.buffer.slice(0);
		if (command === "push_app_media") return uploadUrl;
		throw new Error(`unexpected command ${command}`);
	});
}

beforeEach(() => {
	vi.clearAllMocks();
	vi.stubGlobal("fetch", mocks.fetch);
});

afterEach(() => {
	vi.unstubAllGlobals();
});

describe("app artwork upload", () => {
	// Windows asset URLs carry a backslash path. The file name used to be cut
	// at the last "/", so the whole path went to the converter and the upload
	// failed after the old artwork was already gone.
	test("a local app on Windows writes WebP to the decoded path", async () => {
		localStoreAnswers(
			"http://asset.localhost/C%3A%5CUsers%5Cme%5Capps%5Capp-1%5Cmedia%5Cid.webp",
		);

		await backend(true).appState.pushAppMedia(APP, "icon", PNG);

		expect(mocks.invoke).toHaveBeenCalledWith("push_app_media", {
			appId: APP,
			query: { language: "en", item: "icon", extension: "webp" },
		});
		expect(mocks.mkdir).toHaveBeenCalledWith(
			"C:\\Users\\me\\apps\\app-1\\media",
			{
				recursive: true,
			},
		);
		expect(mocks.writeFile).toHaveBeenCalledWith(
			"C:\\Users\\me\\apps\\app-1\\media\\id.webp",
			WEBP,
		);
		expect(mocks.invoke).toHaveBeenCalledTimes(2);
	});

	test("a local app on macOS writes WebP to the decoded path", async () => {
		localStoreAnswers(
			"asset://localhost/%2FUsers%2Fme%2Fapps%2Fapp-1%2Fmedia%2Fid.webp",
		);

		await backend(true).appState.pushAppMedia(APP, "thumbnail", PNG);

		expect(mocks.writeFile).toHaveBeenCalledWith(
			"/Users/me/apps/app-1/media/id.webp",
			WEBP,
		);
	});

	// The cloud transformer only runs on non-WebP uploads and finishes some
	// time after the PUT. Uploading the final WebP means the URL the refresh
	// signs right after already points at a file.
	test("a cloud app uploads the encoded WebP, not the original", async () => {
		localStoreAnswers("unused");
		mocks.fetcher.mockResolvedValue({
			signed_url: "https://bucket/put",
			upload_id: "upload1",
		});
		mocks.fetch.mockResolvedValue(new Response(null, { status: 200 }));

		await backend(false).appState.pushAppMedia(APP, "thumbnail", PNG);

		expect(mocks.fetcher.mock.calls[0]?.[1]).toBe(
			`apps/${APP}/meta/media?language=en&item=thumbnail&extension=webp&completion=true`,
		);
		const [url, init] = mocks.fetch.mock.calls[0] ?? [];
		expect(url).toBe("https://bucket/put");
		expect(init.headers).toEqual({ "Content-Type": "image/webp" });
		expect(new Uint8Array(await (init.body as File).arrayBuffer())).toEqual(
			WEBP,
		);
		expect(mocks.fetcher.mock.calls[1]?.[1]).toBe(
			`apps/${APP}/meta/media/upload1/complete?language=en&item=thumbnail&extension=webp&completion=true`,
		);
		expect(mocks.fetcher.mock.calls[1]?.[2]).toEqual({ method: "POST" });
	});

	test("an image that cannot be encoded leaves the current artwork alone", async () => {
		mocks.invoke.mockImplementation(async (command: string) => {
			if (command === "encode_app_media") {
				throw { error: "Could not decode the 4 byte image" };
			}
			throw new Error(`unexpected command ${command}`);
		});

		await expect(
			backend(true).appState.pushAppMedia(APP, "icon", PNG),
		).rejects.toThrow(
			"Could not use logo.png as the icon: Could not decode the 4 byte image",
		);
		expect(mocks.invoke).not.toHaveBeenCalledWith(
			"push_app_media",
			expect.anything(),
		);
		expect(mocks.fetcher).not.toHaveBeenCalled();
	});
});
