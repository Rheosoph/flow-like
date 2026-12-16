import { afterAll, afterEach, describe, expect, test } from "bun:test";
import { trackPageSave } from "../../../lib/pending-page-saves";
import type { IApp } from "../../../lib/schema/app/app";
import type {
	IUpstreamRequest,
	IUpstreamReview,
} from "../../../lib/schema/app/fork";
import type { IBackendState } from "../../../state/backend-state";
import {
	allByRole,
	byRole,
	byText,
	click,
	installDom,
	queryByRole,
	settle,
} from "../devices/testing/dom-harness";

const dom = installDom();
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { BackendContext } = await import("../../../state/backend-state");
const { ForkLineageCard } = await import("./fork-lineage-card");
afterEach(dom.cleanup);
afterAll(dom.restore);

const review: IUpstreamReview = {
	source_app_id: "original",
	revision: "review-a",
	has_base: true,
	items: [
		{
			key: "board:a",
			kind: "board",
			name: "Invoices",
			status: "update",
			details: ["1 node added · Description"],
		},
		{
			key: "page:b",
			kind: "page",
			name: "Receipts",
			status: "add",
			details: [],
		},
		{
			key: "widget:c",
			kind: "widget",
			name: "Amount",
			status: "conflict",
			details: ["Both projects edited the label."],
		},
		{
			key: "page:d",
			kind: "page",
			name: "Legacy",
			status: "removed",
			details: [],
		},
		{
			key: "board:e",
			kind: "board",
			name: "Unrelated",
			status: "untracked",
			details: [],
		},
	],
};

async function render(
	respond: (request: IUpstreamRequest) => IUpstreamReview = (request) => ({
		...review,
		applied: request.selected?.length,
	}),
	canEdit = true,
) {
	const requests: IUpstreamRequest[] = [];
	const backend = {
		pageState: {},
		appState: {
			async getApps() {
				return [[{ id: "original" }, { name: "Sources" }]];
			},
			async searchApps() {
				return [];
			},
			async mergeUpstream(appId: string, request: IUpstreamRequest) {
				expect(appId).toBe("fork");
				requests.push(request);
				return respond(request);
			},
		},
	} as unknown as IBackendState;
	const client = new QueryClient();
	client.setQueryData(["getBoard", "fork", "a"], {});
	client.setQueryData(["getBoard", "original", "a"], {});
	await dom.render(
		<QueryClientProvider client={client}>
			<BackendContext.Provider value={backend}>
				<ForkLineageCard
					localApp={{ id: "fork", forked_from: "original" } as IApp}
					canEdit={canEdit}
				/>
			</BackendContext.Provider>
		</QueryClientProvider>,
	);
	await settle();
	return { requests, client, pageState: backend.pageState };
}

async function press(name: string) {
	await click(byRole("button", name));
	await settle();
}

describe("upstream changes", () => {
	test("read-only members can see the source but cannot start a merge", async () => {
		const { requests } = await render(undefined, false);
		expect(byRole("link", "Sources").getAttribute("href")).toBe(
			"/library/config?id=original",
		);
		expect(queryByRole("button", "Check for updates")).toBeNull();
		expect(requests).toEqual([]);
	});

	test("only explicitly selected additions and updates can be merged", async () => {
		const { requests, client } = await render();
		expect(requests).toEqual([]);
		await press("Check for updates");
		expect(requests).toEqual([{}]);
		expect(allByRole("checkbox")).toHaveLength(2);
		expect(
			byRole("button", "Merge selected (0)").hasAttribute("disabled"),
		).toBe(true);
		expect(byText("Both projects edited the label.")).toBeTruthy();
		const update = byRole("checkbox", /Update.*Invoices/);
		expect(update.getAttribute("aria-describedby")).toBe(
			byText("1 node added · Description").id,
		);
		await click(update);
		await press("Merge selected (1)");
		expect(requests).toEqual([
			{},
			{ revision: "review-a", selected: ["board:a"] },
		]);
		expect(byText("Merged one change.")).toBeTruthy();
		expect(client.getQueryState(["getBoard", "fork", "a"])?.isInvalidated).toBe(
			true,
		);
		expect(
			client.getQueryState(["getBoard", "original", "a"])?.isInvalidated,
		).toBe(false);
	});

	test("a fork without a comparison can start tracking without replacing anything", async () => {
		const { requests } = await render((request) => ({
			...review,
			applied: request.selected?.length,
			has_base: false,
			items: [review.items[1], review.items[4]],
		}));
		await press("Check for updates");
		expect(byText(/This fork has no saved comparison/)).toBeTruthy();
		await press("Start tracking");
		expect(requests).toEqual([{}, { revision: "review-a", selected: [] }]);
		expect(byText(/Tracking started/)).toBeTruthy();
	});

	test("a stale write requires a fresh review with no carried selections", async () => {
		let stale = false;
		const { requests } = await render((request) => {
			if (request.revision) {
				stale = true;
				throw new Error("The project changed after review.");
			}
			return stale ? { ...review, revision: "review-b" } : review;
		});
		await press("Check for updates");
		await click(byRole("checkbox", /Add.*Receipts/));
		await press("Merge selected (1)");
		expect(byRole("alert").textContent).toBe(
			"The project changed after review.",
		);
		expect(queryByRole("button", /Merge selected/)).toBeNull();
		await press("Check again");
		expect(
			byRole("button", "Merge selected (0)").hasAttribute("disabled"),
		).toBe(true);
		await press("Close");
		expect(requests).toEqual([
			{},
			{ revision: "review-a", selected: ["page:b"] },
			{},
		]);
	});

	test("a different source fails closed", async () => {
		await render(() => ({ ...review, source_app_id: "different" }));
		await press("Check for updates");
		expect(byRole("alert").textContent).toContain("The original changed.");
		expect(queryByRole("button", /Merge selected/)).toBeNull();
	});

	test("an unconfirmed write does not report success or repeat the request", async () => {
		const { requests } = await render(() => review);
		await press("Check for updates");
		await click(byRole("checkbox", /Update.*Invoices/));
		await press("Merge selected (1)");
		expect(byRole("alert").textContent).toContain("did not confirm");
		expect(byText(/Check your fork before trying again/)).toBeTruthy();
		expect(requests).toHaveLength(2);
	});

	test("an unchanged fork has no write action", async () => {
		const { requests } = await render(() => ({ ...review, items: [] }));
		await press("Check for updates");
		expect(byText("No upstream changes to merge.")).toBeTruthy();
		expect(queryByRole("button", /Merge selected|Start tracking/)).toBeNull();
		await press("Close");
		expect(requests).toEqual([{}]);
	});

	test("waits for pending page saves before comparing or merging", async () => {
		const { requests, client, pageState } = await render();
		const source = Promise.withResolvers<void>();
		trackPageSave(pageState, "original", source.promise);
		await press("Check for updates");
		expect(requests).toEqual([]);
		source.resolve();
		await settle();
		await settle();
		expect(requests).toEqual([{}]);
		const fork = Promise.withResolvers<void>();
		trackPageSave(pageState, "fork", fork.promise);
		await click(byRole("checkbox", /Add.*Receipts/));
		await press("Merge selected (1)");
		expect(byRole("button", "Close").hasAttribute("disabled")).toBe(true);
		fork.reject(new Error("Page save failed."));
		await settle();
		await settle();
		expect(byRole("alert").textContent).toBe("Page save failed.");
		expect(requests).toEqual([{}]);
		expect(client.getQueryState(["getBoard", "fork", "a"])?.isInvalidated).toBe(
			false,
		);
	});
});
