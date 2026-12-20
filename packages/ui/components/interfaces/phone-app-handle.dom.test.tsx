import type { AnchorHTMLAttributes } from "react";
import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IRouteMapping } from "../../state/backend-state/route-state";
import {
	MobileHeaderProvider,
	useMobileHeaderControls,
} from "../ui/mobile-header";
import { handleSpotKey } from "./app-handle-spot";
import { PhoneAppFullScreen, PhoneAppHandle } from "./phone-app-handle";
import { HANDLE_TOUR_DELAY_MS } from "./phone-app-handle-tour";

const state = vi.hoisted(() => ({
	apps: [] as [unknown, unknown][],
	tasks: [] as { needs: boolean }[],
	safeTop: 0,
	/** Where the handle is drawn; without it the handle has no size and the tour never starts. */
	handleRect: null as DOMRect | null,
}));

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string, values?: Record<string, string>) =>
			fallback.replace(/\{\{(\w+)\}\}/g, (_, name) => values?.[name] ?? ""),
	}),
}));
vi.mock("../ui/sidebar", () => ({ SidebarTrigger: () => null }));
vi.mock("../../state/backend-state", () => ({
	useBackend: () => ({ appState: { getApps: () => {} } }),
}));
vi.mock("../../hooks/use-invoke", () => ({
	useInvoke: () => ({ data: state.apps }),
}));
vi.mock("../app-shell/shell-link", () => ({
	ShellLink: (props: AnchorHTMLAttributes<HTMLAnchorElement>) => (
		<a {...props} />
	),
}));
vi.mock("../ui/app-type-mark", () => ({ AppTypeMark: () => null }));
vi.mock("../execution-indicator", () => ({
	RunningTasksIndicator: () =>
		state.tasks.length > 0 ? <button type="button">Activity</button> : null,
	needsYou: (task: { needs: boolean }) => task.needs,
	useExecutionTasks: () => state.tasks,
}));

const route = (path: string) => ({ path }) as unknown as IRouteMapping;
const ROUTES = [route("/"), route("/inbox")];

/** Where each spot's mark sits on a 390×844 phone, for the snap after a drag. */
const MARK_CENTERS: Record<string, { x: number; y: number }> = {
	"Top right": { x: 349, y: 50 },
	"Top left": { x: 64, y: 50 },
	"Right edge": { x: 387, y: 319 },
	"Left edge": { x: 3, y: 319 },
};

let root: Root;
let container: HTMLDivElement;

async function show(node: React.ReactNode) {
	await act(async () => root.render(node));
	await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
}

const handle = () =>
	document.querySelector<HTMLButtonElement>("[data-fl-app-handle]");
const sheetRows = () =>
	[
		...document.querySelectorAll<HTMLElement>(
			'[role="dialog"] > div button, [role="dialog"] > div a',
		),
	].map((row) => row.textContent);
const spotButton = (label: string) =>
	document.querySelector<HTMLButtonElement>(
		`[data-fl-handle-placement] button[aria-label="${label}"]`,
	);

function pointer(
	type: string,
	x: number,
	y: number,
	target?: Element | null,
	pointerType = "touch",
) {
	const event = new PointerEvent(type, {
		bubbles: true,
		button: 0,
		pointerId: 1,
		pointerType,
		clientX: x,
		clientY: y,
	});
	(target ?? document.body).dispatchEvent(event);
}

async function openMoveFromSheet() {
	await act(async () => handle()?.click());
	const move = [
		...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
	].find((row) => row.textContent === "Move this button");
	await act(async () => move?.click());
	await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
}

const placing = () => document.querySelector("[data-fl-handle-placement]");

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	state.apps = [
		[
			{ id: "helpdesk", app_type: "Page" },
			{ name: "Helpdesk", description: "IT help for the office" },
		],
	];
	state.tasks = [];
	state.safeTop = 0;
	state.handleRect = null;
	vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(
		function (this: HTMLElement) {
			if (state.handleRect && this.hasAttribute("data-fl-app-handle"))
				return state.handleRect;
			if (
				this.style.height.includes("--fl-safe-top") &&
				!this.closest("button")
			)
				return new DOMRect(0, 0, 1, state.safeTop);
			const spot = this.closest("[data-fl-handle-placement] button");
			const center = MARK_CENTERS[spot?.getAttribute("aria-label") ?? ""];
			if (center && this.tagName === "SPAN")
				return new DOMRect(center.x - 3, center.y - 3, 6, 6);
			return new DOMRect(0, 0, 0, 0);
		},
	);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	localStorage.clear();
	vi.restoreAllMocks();
	vi.useRealTimers();
});

describe("PhoneAppHandle", () => {
	it("sits in the right ear where the status bar has room under the battery", async () => {
		state.safeTop = 59;
		await show(<PhoneAppHandle appId="helpdesk" />);
		expect(handle()?.dataset.flAppHandle).toBe("ear-right");
		expect(handle()?.getAttribute("aria-label")).toBe("Helpdesk: menu");
	});

	it("falls back to the left edge, clear of the scroll bar, on a short status bar", async () => {
		state.safeTop = 47;
		await show(<PhoneAppHandle appId="helpdesk" />);
		expect(handle()?.dataset.flAppHandle).toBe("edge-left");
	});

	it("keeps the edge chosen for this app", async () => {
		localStorage.setItem(handleSpotKey("helpdesk"), "edge-right");
		await show(<PhoneAppHandle appId="helpdesk" />);
		expect(handle()?.dataset.flAppHandle).toBe("edge-right");
	});

	it("says when a run needs the person", async () => {
		state.tasks = [{ needs: false }, { needs: true }];
		await show(<PhoneAppHandle appId="helpdesk" />);
		expect(handle()?.getAttribute("aria-label")).toBe(
			"Helpdesk: menu, something needs you",
		);
	});

	it("opens the app's sheet: activity, pages, links, Move and the way back", async () => {
		state.tasks = [{ needs: false }];
		const navigate = vi.fn();
		await show(
			<PhoneAppHandle
				appId="helpdesk"
				routes={ROUTES}
				currentRoutePath="/"
				onNavigateRoute={navigate}
			/>,
		);
		await act(async () => handle()?.click());
		expect(sheetRows()).toEqual([
			"Activity",
			"Home",
			"inbox",
			"About this app",
			"All my apps",
			"Move this button",
			"Back to Flow-Like",
		]);
		expect(
			document
				.querySelector('[role="dialog"] a[href="/"]')
				?.textContent?.trim(),
		).toBe("Back to Flow-Like");
	});

	it("opens when pulled inwards from the edge", async () => {
		await show(<PhoneAppHandle appId="helpdesk" />);
		const tab = handle();
		if (!tab) throw new Error("no handle");
		await act(async () => {
			pointer("pointerdown", 2, 320, tab);
			pointer("pointermove", 10, 321);
			pointer("pointermove", 22, 321);
		});
		expect(document.querySelector('[role="dialog"]')).not.toBeNull();
	});

	it("moves to a spot picked from the sheet and remembers it for this app", async () => {
		state.safeTop = 59;
		await show(<PhoneAppHandle appId="helpdesk" />);
		await openMoveFromSheet();

		expect(
			[
				...document.querySelectorAll(
					"[data-fl-handle-placement] button[aria-label]",
				),
			].map((spot) => spot.getAttribute("aria-label")),
		).toEqual(["Top right", "Top left", "Left edge", "Right edge"]);
		expect(spotButton("Top right")?.getAttribute("aria-pressed")).toBe("true");

		await act(async () => spotButton("Right edge")?.click());
		expect(document.querySelector("[data-fl-handle-placement]")).toBeNull();
		expect(handle()?.dataset.flAppHandle).toBe("edge-right");
		expect(localStorage.getItem(handleSpotKey("helpdesk"))).toBe("edge-right");
	});

	it("comes loose when held and lands on the spot nearest to where it is let go", async () => {
		vi.useFakeTimers();
		state.safeTop = 59;
		await act(async () => root.render(<PhoneAppHandle appId="helpdesk" />));
		const ear = handle();
		if (!ear) throw new Error("no handle");
		await act(async () => pointer("pointerdown", 349, 50, ear));
		await act(async () => vi.advanceTimersByTime(500));
		expect(document.querySelector("[data-fl-handle-placement]")).not.toBeNull();

		await act(async () => {
			pointer("pointermove", 200, 200);
			pointer("pointermove", 30, 330);
			pointer("pointerup", 30, 330);
		});
		await act(async () => vi.advanceTimersByTime(500));
		expect(document.querySelector("[data-fl-handle-placement]")).toBeNull();
		expect(handle()?.dataset.flAppHandle).toBe("edge-left");
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it("leaves moving as soon as the page is touched or scrolled", async () => {
		await show(<PhoneAppHandle appId="helpdesk" />);
		await openMoveFromSheet();
		const veil = () => document.querySelector("[data-fl-handle-veil]");
		await act(async () => pointer("pointerdown", 200, 500, veil()));
		expect(placing()).toBeNull();

		await openMoveFromSheet();
		await act(async () => {
			veil()?.dispatchEvent(
				new WheelEvent("wheel", { bubbles: true, deltaY: 80 }),
			);
		});
		expect(placing()).toBeNull();
		expect(handle()?.dataset.flAppHandle).toBe("edge-left");
	});

	it("opens on a mouse click and moves on a mouse drag, with no hold", async () => {
		vi.useFakeTimers();
		await act(async () => root.render(<PhoneAppHandle appId="helpdesk" />));
		await act(async () => {
			pointer("pointerdown", 12, 320, handle(), "mouse");
			vi.advanceTimersByTime(800);
		});
		expect(placing()).toBeNull();
		await act(async () => pointer("pointerup", 12, 320, handle(), "mouse"));

		await act(async () => {
			pointer("pointerdown", 12, 320, handle(), "mouse");
			pointer("pointermove", 40, 300, null, "mouse");
		});
		expect(placing()).not.toBeNull();
		await act(async () => {
			pointer("pointermove", 380, 320, null, "mouse");
			pointer("pointerup", 380, 320, null, "mouse");
		});
		expect(placing()).toBeNull();
		expect(handle()?.dataset.flAppHandle).toBe("edge-right");
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it("names the app even before the app list has it", async () => {
		state.apps = [];
		await show(<PhoneAppHandle appId="helpdesk" />);
		expect(handle()?.getAttribute("aria-label")).toBe("This app: menu");
	});
});

describe("PhoneAppHandle first-run tour", () => {
	const TOUR_KEY = "flow-like:app-handle-tour:v1";
	const overlay = () => document.querySelector("[data-fl-handle-tour]");
	const tip = () => document.querySelector("[data-fl-handle-tour-tip]");
	const sheet = () => document.querySelector('[role="dialog"]');
	const buttonIn = (selector: string, text: string) =>
		[
			...document.querySelectorAll<HTMLButtonElement>(`${selector} button`),
		].find((button) => button.textContent === text);
	const waitForTour = () =>
		act(
			async () =>
				new Promise((resolve) =>
					setTimeout(resolve, HANDLE_TOUR_DELAY_MS + 60),
				),
		);

	beforeEach(() => {
		state.safeTop = 59;
		state.handleRect = new DOMRect(262, 0, 128, 59);
	});

	it("points at the dots the first time, and the handle itself opens the sheet with the tip", async () => {
		await show(<PhoneAppHandle appId="helpdesk" />);
		expect(overlay()).toBeNull();
		await waitForTour();
		expect(overlay()?.textContent).toContain("Your way back");
		expect(overlay()?.textContent).toContain(
			"Helpdesk fills the screen. Tap the dots up here",
		);

		await act(async () => handle()?.click());
		expect(overlay()).toBeNull();
		expect(tip()?.textContent).toContain("Hold the dots");

		await act(async () =>
			buttonIn("[data-fl-handle-tour-tip]", "Got it")?.click(),
		);
		expect(tip()).toBeNull();
		expect(sheet()).not.toBeNull();
		expect(localStorage.getItem(TOUR_KEY)).toBe("done");
	});

	it("names the edge tab, opens the sheet on Show me and ends when the sheet closes", async () => {
		state.safeTop = 47;
		state.handleRect = new DOMRect(0, 280, 24, 76);
		await show(<PhoneAppHandle appId="helpdesk" />);
		await waitForTour();
		expect(overlay()?.textContent).toContain("Tap the tab on the edge");

		await act(async () =>
			buttonIn("[data-fl-handle-tour]", "Show me")?.click(),
		);
		expect(tip()?.textContent).toContain("Hold the tab");
		await act(async () => {
			document.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
			);
		});
		expect(sheet()).toBeNull();
		expect(localStorage.getItem(TOUR_KEY)).toBe("done");
	});

	it("ends for good when the washed-out page is tapped", async () => {
		await show(<PhoneAppHandle appId="helpdesk" />);
		await waitForTour();
		await act(async () =>
			document
				.querySelector<HTMLButtonElement>("[data-fl-handle-tour-scrim]")
				?.click(),
		);
		expect(overlay()).toBeNull();
		expect(sheet()).toBeNull();

		await act(async () => root.unmount());
		root = createRoot(container);
		await show(<PhoneAppHandle appId="helpdesk" />);
		await waitForTour();
		expect(overlay()).toBeNull();
	});

	it("counts finding the handle alone as seen", async () => {
		await show(<PhoneAppHandle appId="helpdesk" />);
		await act(async () => handle()?.click());
		await waitForTour();
		expect(overlay()).toBeNull();
		expect(tip()).toBeNull();
		expect(localStorage.getItem(TOUR_KEY)).toBe("done");
	});
});

describe("PhoneAppFullScreen", () => {
	function Bar() {
		const controls = useMobileHeaderControls();
		return <div data-bar>{controls?.handle ? "handle" : "bar"}</div>;
	}

	it("swaps the bar for the handle only while its page is on screen", async () => {
		const render = (active: boolean) =>
			show(
				<MobileHeaderProvider>
					<Bar />
					<PhoneAppFullScreen active={active} appId="helpdesk" />
				</MobileHeaderProvider>,
			);
		await render(true);
		expect(container.querySelector("[data-bar]")?.textContent).toBe("handle");
		await render(false);
		expect(container.querySelector("[data-bar]")?.textContent).toBe("bar");
	});
});
