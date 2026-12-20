import { describe, expect, test } from "bun:test";
import {
	fileLinkOf,
	isLongToastText,
	needsRichToast,
	parseToastMessage,
	shortLinkLabel,
} from "./toast-message";

const SIGNED_PDF =
	"https://bucket.s3.eu-west-1.amazonaws.com/apps/a1/upload/Offer%20Q4.pdf?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIA%2F20261212%2Feu-west-1%2Fs3%2Faws4_request&X-Amz-Date=20261212T133951Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature=2664d728f6f61094";

describe("fileLinkOf", () => {
	test("a signed S3 link names its decoded object", () => {
		expect(fileLinkOf(SIGNED_PDF)).toEqual({
			url: SIGNED_PDF,
			fileName: "Offer Q4.pdf",
		});
	});

	test("a signed link without an extension is still a file", () => {
		const url =
			"https://store.blob.core.windows.net/c/8f3a2b?sv=2024-05-04&se=2026-12-12&sig=abc";
		expect(fileLinkOf(url)?.fileName).toBe("8f3a2b");
	});

	test("the content disposition names the download", () => {
		const url = `https://b.s3.amazonaws.com/k/obj?response-content-disposition=${encodeURIComponent('attachment; filename="Report 2026.xlsx"')}&X-Amz-Signature=1`;
		expect(fileLinkOf(url)?.fileName).toBe("Report 2026.xlsx");
	});

	test("pages, bare hosts and version paths are not files", () => {
		expect(fileLinkOf("https://flow-like.com")).toBeNull();
		expect(fileLinkOf("https://example.com/docs/index.html")).toBeNull();
		expect(fileLinkOf("https://example.com/api/v1.2")).toBeNull();
	});

	test("an unsigned link with a file extension is a file", () => {
		expect(fileLinkOf("https://cdn.example.com/a/chart.png")?.fileName).toBe(
			"chart.png",
		);
	});
});

describe("parseToastMessage", () => {
	test("a lone file link leaves no text", () => {
		const parsed = parseToastMessage(SIGNED_PDF);
		expect(parsed.segments).toEqual([]);
		expect(parsed.files.map((file) => file.fileName)).toEqual(["Offer Q4.pdf"]);
		expect(needsRichToast(parsed)).toBe(true);
	});

	test("text around a file link stays, sentence punctuation is not part of the link", () => {
		const parsed = parseToastMessage(`Your offer is ready: ${SIGNED_PDF}.`);
		expect(parsed.files[0]?.url).toBe(SIGNED_PDF);
		expect(parsed.segments).toEqual([
			{ kind: "text", text: "Your offer is ready:" },
		]);
	});

	test("a markdown link keeps its label as the file name when it has an extension", () => {
		const parsed = parseToastMessage(`Saved [quote.docx](${SIGNED_PDF})`);
		expect(parsed.files).toEqual([{ url: SIGNED_PDF, fileName: "quote.docx" }]);
		expect(parsed.segments).toEqual([{ kind: "text", text: "Saved" }]);
	});

	test("a page link is shortened and stays inline", () => {
		const url =
			"https://console.example.com/s3/buckets/flow-like-production-artifacts/objects?region=eu-west-1";
		const parsed = parseToastMessage(`See (${url}) for details`);
		expect(parsed.files).toEqual([]);
		expect(parsed.segments).toEqual([
			{ kind: "text", text: "See (" },
			{ kind: "link", url, label: shortLinkLabel(url) },
			{ kind: "text", text: ") for details" },
		]);
		expect(shortLinkLabel(url)).toBe("console.example.com/…/objects");
	});

	test("short plain text stays an ordinary toast", () => {
		const parsed = parseToastMessage("Board finished");
		expect(needsRichToast(parsed)).toBe(false);
	});

	test("long text without links is clamped", () => {
		const long = parseToastMessage("x".repeat(400));
		expect(isLongToastText(long)).toBe(true);
		expect(needsRichToast(long)).toBe(true);
		const manyLines = parseToastMessage("a\nb\nc\nd\ne");
		expect(isLongToastText(manyLines)).toBe(true);
	});
});
