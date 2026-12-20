import { afterAll, afterEach, expect, test } from "bun:test";
import type { IAssessmentFinding } from "../../../../lib/board-assessment";
import type { IBackendState } from "../../../../state/backend-state";
import {
	byRole,
	click,
	installDom,
	queryByRole,
	settle,
	settleUntil,
	typeInto,
} from "../../../settings/devices/testing/dom-harness";

const dom = installDom();
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { BackendContext } = await import("../../../../state/backend-state");
const { FindingAcceptanceDialog } = await import("./finding-acceptance-dialog");

afterEach(dom.cleanup);
afterAll(dom.restore);

const finding: IAssessmentFinding = {
	rule: "personal_data_egress",
	dimension: "privacy",
	severity: "high",
	fingerprint: "fp-1",
};

interface Post {
	path: string;
	body: Record<string, unknown>;
}

async function render(kind: "accepted_risk" | "false_positive") {
	const posts: Post[] = [];
	let closed = 0;
	const backend = {
		userState: {
			async getProfile() {
				return { id: "profile" };
			},
		},
		apiState: {
			async post(_: unknown, path: string, body: Record<string, unknown>) {
				posts.push({ path, body });
				return { id: "acc-1", ...body };
			},
		},
	} as unknown as IBackendState;
	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	await dom.render(
		<QueryClientProvider client={client}>
			<BackendContext.Provider value={backend}>
				<FindingAcceptanceDialog
					appId="app 1"
					target={{ boardId: "board-1", boardName: "Support", finding, kind }}
					onClose={() => {
						closed += 1;
					}}
				/>
			</BackendContext.Provider>
		</QueryClientProvider>,
	);
	await settleUntil(
		() => client.getQueryState(["getProfile"])?.status === "success",
		1000,
	);
	await settle();
	return { posts, closed: () => closed };
}

test("accepting a risk needs a reason and a future end date", async () => {
	const { posts, closed } = await render("accepted_risk");
	const dialog = byRole("dialog", /Accept this risk/);
	expect(dialog.textContent).toContain("Support");

	await click(byRole("button", "Accept risk", dialog));
	expect(byRole("alert").textContent).toContain("Write down the reason.");
	expect(posts).toEqual([]);

	await typeInto(byRole("textbox", "Reason", dialog), "  Masked upstream  ");
	expect(queryByRole("alert")).toBeNull();
	await typeInto(
		dialog.querySelector("input[type=date]") as Element,
		"2020-01-01",
	);
	await click(byRole("button", "Accept risk", dialog));
	expect(byRole("alert").textContent).toContain("Pick a day after today.");
	expect(posts).toEqual([]);

	await typeInto(dialog.querySelector("input[type=date]") as Element, "");
	await click(byRole("button", "Accept risk", dialog));
	await settle();
	expect(posts).toEqual([
		{
			path: "admin/governance/projects/app%201/findings/acceptances",
			body: {
				boardId: "board-1",
				fingerprint: "fp-1",
				rule: "personal_data_egress",
				kind: "accepted_risk",
				reason: "Masked upstream",
			},
		},
	]);
	expect(closed()).toBe(1);
});

test("a false positive is sent with its kind and end date", async () => {
	const { posts } = await render("false_positive");
	const dialog = byRole("dialog", /false positive/);
	await typeInto(byRole("textbox", "Reason", dialog), "Our own relay");
	await typeInto(
		dialog.querySelector("input[type=date]") as Element,
		"2099-06-30",
	);
	await click(byRole("button", "Mark as false positive", dialog));
	await settle();
	expect(posts).toHaveLength(1);
	expect(posts[0].body.kind).toBe("false_positive");
	expect(typeof posts[0].body.expiresAt).toBe("string");
	expect(new Date(posts[0].body.expiresAt as string).getFullYear()).toBe(2099);
});
