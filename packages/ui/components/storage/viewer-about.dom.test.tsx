import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ViewerAbout } from "./viewer-about";

const open = vi.hoisted(() => vi.fn());
vi.mock("../../lib/open-external", () => ({ openExternalUrl: open }));
vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({ t: (_key: string, fallback: string) => fallback }),
}));

const licenses =
	"https://cdn.flow-like.com/editors/soundcraft/0123/licenses/index.html";
let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	open.mockResolvedValue(undefined);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.clearAllMocks();
});

async function openAbout() {
	await act(async () =>
		root.render(<ViewerAbout label="Flows Audio" licensesUrl={licenses} />),
	);
	await act(async () =>
		container
			.querySelector<HTMLButtonElement>('[aria-label="About Flows Audio"]')
			?.click(),
	);
	const dialog = document.querySelector('[role="dialog"]');
	if (!dialog) throw new Error("The About dialog did not open");
	return dialog;
}

it("shows the editor's hosted license page", async () => {
	const dialog = await openAbout();
	const frame = dialog.querySelector("iframe");
	expect(frame?.getAttribute("src")).toBe(licenses);
	expect(frame?.title).toBe("Flows Audio third-party licenses and source");
	expect(dialog.textContent).toContain(
		"Source code downloads open in your browser.",
	);
});

it("opens the license page outside the app for source downloads", async () => {
	const dialog = await openAbout();
	const button = [...dialog.querySelectorAll("button")].find((item) =>
		item.textContent?.includes("Open in browser"),
	);
	await act(async () => button?.click());
	expect(open).toHaveBeenCalledWith(licenses);
});
