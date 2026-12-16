import { afterAll, afterEach, expect, test } from "bun:test";
import { parseToastMessage } from "../../lib/toast-message";
import {
	byRole,
	click,
	installDom,
	queryByRole,
} from "../settings/devices/testing/dom-harness";

const dom = installDom();
const { richToastParts } = await import("./flow-toast-content");

afterEach(dom.cleanup);
afterAll(dom.restore);

const SIGNED_PDF =
	"https://bucket.s3.eu-west-1.amazonaws.com/upload/Offer%20Q4.pdf?X-Amz-Expires=3600&X-Amz-Security-Token=IQoJb3JpZ2luX2VjEHYaCWV1LXdlc3QtMSJ&X-Amz-Signature=2664d728f6f61094";

async function renderToast(message: string) {
	const { title, description } = richToastParts(
		parseToastMessage(message),
		message,
	);
	return dom.render(
		<>
			{title}
			{description}
		</>,
	);
}

test("a signed file link shows as a file card instead of its URL", async () => {
	const { container } = await renderToast(`Your offer is ready: ${SIGNED_PDF}`);
	const text = container.textContent ?? "";
	expect(text).toContain("Your offer is ready:");
	expect(text).toContain("Offer Q4.pdf");
	expect(text).toContain("PDF · bucket.s3.eu-west-1.amazonaws.com");
	expect(text).not.toContain("X-Amz");
	byRole("button", "Download", container);
	byRole("button", "Open", container);

	await click(byRole("button", "Copy Link", container));
	expect(dom.clipboard).toEqual([SIGNED_PDF]);
});

test("a message that is only a file link is just the card", async () => {
	const { container } = await renderToast(SIGNED_PDF);
	expect(container.textContent).toStartWith("Offer Q4.pdf");
	expect(queryByRole("button", "Show more", container)).toBeNull();
});

test("long text collapses behind Show more and copies in full", async () => {
	const message = `Import finished. ${"Row 12 skipped: missing customer id. ".repeat(12)}`;
	const { container } = await renderToast(message);

	await click(byRole("button", "Show more", container));
	byRole("button", "Show less", container);

	await click(byRole("button", "Copy", container));
	expect(dom.clipboard.at(-1)).toBe(message);
});

test("a page link renders shortened", async () => {
	const url =
		"https://console.example.com/s3/buckets/flow-like-production-artifacts/objects?region=eu-west-1";
	const { container } = await renderToast(`Inspect it at ${url}`);
	const link = byRole("link", "console.example.com/…/objects", container);
	expect(link.getAttribute("href")).toBe(url);
});
