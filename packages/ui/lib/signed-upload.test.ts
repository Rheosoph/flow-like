import { afterEach, describe, expect, test } from "bun:test";
import { uploadToSignedUrl } from "./signed-upload";

const originalXhr = globalThis.XMLHttpRequest;

class UploadRequest {
	static last: UploadRequest;
	upload = new EventTarget();
	events = new EventTarget();
	status = 204;
	statusText = "No Content";
	method = "";
	headers = new Map<string, string>();
	body?: XMLHttpRequestBodyInit;
	constructor() {
		UploadRequest.last = this;
	}
	addEventListener(type: string, callback: EventListener) {
		this.events.addEventListener(type, callback);
	}
	open(method: string) {
		this.method = method;
	}
	setRequestHeader(key: string, value: string) {
		this.headers.set(key, value);
	}
	send(body: XMLHttpRequestBodyInit) {
		this.body = body;
		queueMicrotask(() => this.events.dispatchEvent(new Event("load")));
	}
	abort() {
		this.events.dispatchEvent(new Event("abort"));
	}
}

afterEach(() => {
	globalThis.XMLHttpRequest = originalXhr;
});

describe("signed uploads", () => {
	test("S3 policy uploads use multipart POST with the file last", async () => {
		globalThis.XMLHttpRequest =
			UploadRequest as unknown as typeof XMLHttpRequest;
		const file = new File(["data"], "data.parquet");
		await uploadToSignedUrl(
			"https://bucket.s3.eu-central-1.amazonaws.com/",
			file,
			{
				fields: {
					key: "apps/app/upload/data.parquet",
					policy: "signed-policy",
					"x-amz-signature": "signature",
				},
			},
		);
		const request = UploadRequest.last;
		expect(request.method).toBe("POST");
		expect(request.headers.has("Content-Type")).toBe(false);
		expect(request.headers.has("x-amz-security-token")).toBe(false);
		expect(request.body).toBeInstanceOf(FormData);
		const form = request.body as FormData;
		expect([...form.keys()]).toEqual([
			"key",
			"policy",
			"x-amz-signature",
			"file",
		]);
		expect(form.get("policy")).toBe("signed-policy");
		expect((form.get("file") as File).size).toBe(4);
	});

	test("temporary S3 credentials reach both the POST form and its authentication header", async () => {
		globalThis.XMLHttpRequest =
			UploadRequest as unknown as typeof XMLHttpRequest;
		const fields = {
			key: "apps/app/upload/fixture.bin",
			"x-amz-security-token": "disposable-session-token",
			policy: "signed-policy",
			"x-amz-signature": "signature",
		};
		await uploadToSignedUrl(
			"https://s3.company.test/content/",
			new Blob(["data"]),
			{ fields },
		);
		const request = UploadRequest.last;
		expect(request.method).toBe("POST");
		expect(Object.fromEntries(request.headers)).toEqual({
			"x-amz-security-token": fields["x-amz-security-token"],
		});
		const form = request.body as FormData;
		for (const [name, value] of Object.entries(fields))
			expect(form.get(name)).toBe(value);
		expect([...form.keys()].at(-1)).toBe("file");
		expect((form.get("file") as File).size).toBe(4);
	});

	test("existing Azure signed URLs keep PUT and their required blob header", async () => {
		globalThis.XMLHttpRequest =
			UploadRequest as unknown as typeof XMLHttpRequest;
		const file = new Blob(["data"], { type: "text/plain" });
		await uploadToSignedUrl(
			"https://account.blob.core.windows.net/container/file?sig=test",
			file,
		);
		expect(UploadRequest.last.method).toBe("PUT");
		expect(UploadRequest.last.headers.get("x-ms-blob-type")).toBe("BlockBlob");
		expect(UploadRequest.last.body).toBe(file);
	});

	test("signed headers are sent verbatim without derived ones", async () => {
		globalThis.XMLHttpRequest =
			UploadRequest as unknown as typeof XMLHttpRequest;
		const file = new File(["data"], "Übersicht (2)#1.pdf", {
			type: "application/pdf",
		});
		const headers = {
			"content-type": "application/octet-stream",
			"x-amz-checksum-sha256": "c2lnbmVk",
			"x-amz-object-lock-mode": "COMPLIANCE",
			"x-ms-blob-type": "BlockBlob",
		};
		await uploadToSignedUrl(
			"https://account.blob.core.windows.net/locked/item?sig=test",
			file,
			{ headers, contentDisposition: "attachment" },
		);
		const request = UploadRequest.last;
		expect(request.method).toBe("PUT");
		expect(Object.fromEntries(request.headers)).toEqual(headers);
		expect(request.body).toBe(file);
	});
});
