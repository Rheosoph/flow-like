import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ tauriFetch: vi.fn(), isTauri: vi.fn() }));

vi.mock("@tauri-apps/plugin-http", () => ({ fetch: mocks.tauriFetch }));
vi.mock("@tauri-apps/api/core", () => ({ isTauri: mocks.isTauri }));

import { nativeIconFetch } from "../native-app-icons";

const signed =
	"https://s3.eu-central-1.amazonaws.com/content/bots/avatar.png?X-Amz-Signature=abc";

describe("nativeIconFetch", () => {
	let webFetch: ReturnType<typeof vi.spyOn>;

	beforeEach(() => {
		mocks.isTauri.mockReturnValue(true);
		mocks.tauriFetch.mockResolvedValue(new Response("plugin"));
		webFetch = vi
			.spyOn(globalThis, "fetch")
			.mockResolvedValue(new Response("webview"));
	});

	afterEach(() => {
		vi.restoreAllMocks();
		mocks.tauriFetch.mockReset();
		mocks.isTauri.mockReset();
	});

	it("reads signed bucket links through the HTTP plugin, which CORS does not apply to", async () => {
		const response = await nativeIconFetch(signed, { credentials: "omit" });
		expect(await response.text()).toBe("plugin");
		expect(mocks.tauriFetch).toHaveBeenCalledWith(signed, {
			credentials: "omit",
		});
		expect(webFetch).not.toHaveBeenCalled();
	});

	it("falls back to the WebView fetch for hosts outside the plugin scope", async () => {
		mocks.tauriFetch.mockRejectedValue(
			"url not allowed on the configured scope",
		);
		const response = await nativeIconFetch("https://storage.example.com/a.png");
		expect(await response.text()).toBe("webview");
	});

	it("does not retry a cancelled request in the WebView", async () => {
		const controller = new AbortController();
		mocks.tauriFetch.mockImplementation(async () => {
			controller.abort();
			throw new DOMException("cancelled", "AbortError");
		});
		await expect(
			nativeIconFetch(signed, { signal: controller.signal }),
		).rejects.toThrow("cancelled");
		expect(webFetch).not.toHaveBeenCalled();
	});

	it.each([
		"https://localhost:8443/icon.png",
		"https://127.0.0.1/icon.png",
		"http://cdn.flow-like.com/icon.png",
		"data:image/png;base64,AAAA",
		"asset://localhost/icon.png",
	])("keeps %s on the WebView fetch", async (source) => {
		await nativeIconFetch(source);
		expect(mocks.tauriFetch).not.toHaveBeenCalled();
		expect(webFetch).toHaveBeenCalledWith(source, undefined);
	});

	it("uses the WebView fetch outside the apps", async () => {
		mocks.isTauri.mockReturnValue(false);
		await nativeIconFetch(signed);
		expect(mocks.tauriFetch).not.toHaveBeenCalled();
		expect(webFetch).toHaveBeenCalledTimes(1);
	});
});
