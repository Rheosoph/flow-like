import { afterEach, describe, expect, mock, test } from "bun:test";
import { requireArtworkUpload, uploadArtwork } from "./artwork-upload";

const originalFetch = globalThis.fetch;
afterEach(() => {
	globalThis.fetch = originalFetch;
});
function stubFetch(
	respond: (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>,
) {
	const handler = mock(respond);
	globalThis.fetch = Object.assign(handler, {
		preconnect: originalFetch.preconnect,
	});
	return handler;
}
const prepared = {
	signed_url: "https://bucket.test/source.png",
	upload_id: "upload1",
};
const file = new Blob(["synthetic image"], { type: "image/png" });

describe("staged artwork upload", () => {
	test("rejects malformed responses before sending image bytes", async () => {
		const transport = stubFetch(async () => new Response(null));
		const complete = mock(async () => {});
		for (const value of [
			null,
			{},
			{ signed_url: "" },
			{ signed_url: prepared.signed_url, upload_id: null },
			{ ...prepared, upload_id: "../other" },
		]) {
			await expect(uploadArtwork(value, file, complete)).rejects.toThrow(
				"does not support",
			);
		}
		expect(transport).not.toHaveBeenCalled();
		expect(complete).not.toHaveBeenCalled();
	});
	test("writes to a legacy server's signed URL without completion", async () => {
		const transport = stubFetch(async () => new Response(null));
		const complete = mock(async () => {});
		await uploadArtwork({ signed_url: prepared.signed_url }, file, complete);
		expect(transport).toHaveBeenCalledTimes(1);
		expect(transport.mock.calls[0]?.[0]).toBe(prepared.signed_url);
		expect(complete).not.toHaveBeenCalled();
		stubFetch(async () => new Response("denied", { status: 403 }));
		await expect(
			uploadArtwork({ signed_url: prepared.signed_url }, file, complete),
		).rejects.toThrow("403");
	});
	test("publishes only after a successful storage PUT", async () => {
		const order: string[] = [];
		const transport = stubFetch(async () => {
			order.push("upload");
			return new Response(null);
		});
		await uploadArtwork(prepared, file, async (id) => {
			expect(id).toBe("upload1");
			order.push("complete");
		});
		expect(order).toEqual(["upload", "complete"]);
		expect(transport.mock.calls[0]?.[1]?.headers).toEqual({
			"Content-Type": "image/png",
		});
	});
	test("does not publish failed uploads and propagates completion failures", async () => {
		const complete = mock(async () => {});
		stubFetch(async () => new Response("failed", { status: 403 }));
		await expect(uploadArtwork(prepared, file, complete)).rejects.toThrow(
			"403",
		);
		expect(complete).not.toHaveBeenCalled();
		stubFetch(async () => new Response(null));
		await expect(
			uploadArtwork(prepared, file, async () => {
				throw new Error("Metadata changed");
			}),
		).rejects.toThrow("Metadata changed");
	});
	test("keeps Azure Blob headers on staged uploads", async () => {
		const transport = stubFetch(async () => new Response(null));
		await uploadArtwork(
			{
				...prepared,
				signed_url:
					"https://lab.blob.core.windows.net/bucket/source.png?sig=fixture",
			},
			file,
			async () => {},
		);
		expect(transport.mock.calls[0]?.[1]?.headers).toEqual({
			"Content-Type": "image/png",
			"x-ms-blob-type": "BlockBlob",
		});
	});
	test("accepts only a bounded server-issued identifier", () => {
		expect(requireArtworkUpload(prepared)).toEqual(prepared);
		expect(() =>
			requireArtworkUpload({ ...prepared, upload_id: "a".repeat(129) }),
		).toThrow();
	});
});
