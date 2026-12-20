import { afterAll, afterEach, expect, test } from "bun:test";
import { GlobalPermission } from "../../../../lib/permission/global-permission";
import type { IBackendState } from "../../../../state/backend-state";
import {
	byRole,
	click,
	installDom,
	queryByRole,
	settle,
	settleUntil,
} from "../../../settings/devices/testing/dom-harness";

const dom = installDom();
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { BackendContext } = await import("../../../../state/backend-state");
const { useGovProject } = await import("./api");
const { ProjectInterfaceApproval } = await import(
	"./project-interface-approval"
);

afterEach(dom.cleanup);
afterAll(dom.restore);

const appId = "sales & ops";
const projectPath = "admin/governance/projects/sales%20%26%20ops";
const approve = "Approve for everyone";
const revoke = "Revoke approval";

function Project() {
	const { data } = useGovProject(appId);
	return data ? (
		<ProjectInterfaceApproval
			appId={appId}
			name="Sales"
			approved={data.interfaceApproved}
		/>
	) : null;
}

async function render(
	permission: GlobalPermission,
	save = async () => {},
	failRefresh = false,
) {
	const writes: { path: string; body: { approved: boolean } }[] = [];
	let approved = false;
	const backend = {
		userState: {
			async getProfile() {
				return { id: "profile" };
			},
			async getInfo() {
				return { permission: permission.toNumber() };
			},
		},
		apiState: {
			async get(_: unknown, path: string) {
				expect(path).toBe(projectPath);
				if (writes.length && failRefresh) throw new Error("unavailable");
				return { interfaceApproved: approved };
			},
			async put(_: unknown, path: string, body: { approved: boolean }) {
				writes.push({ path, body });
				await save();
				approved = body.approved;
				return { approved };
			},
		},
	} as unknown as IBackendState;
	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	await dom.render(
		<QueryClientProvider client={client}>
			<BackendContext.Provider value={backend}>
				<Project />
			</BackendContext.Provider>
		</QueryClientProvider>,
	);
	await settleUntil(
		() => client.getQueryState(["getInfo"])?.status === "success",
		1000,
	);
	expect(client.getQueryState(["getInfo"])?.status).toBe("success");
	await settle();
	return writes;
}

async function confirm(action: string) {
	await click(byRole("button", action));
	const dialog = byRole("alertdialog", /Sales/);
	await click(byRole("button", action, dialog));
	await settle();
}

test("publishing permissions do not grant interface approval", async () => {
	await render(
		GlobalPermission.from(
			GlobalPermission.ReadPublishing,
			GlobalPermission.WritePublishing,
		),
	);
	expect(queryByRole("region", "Interface permissions")).toBeNull();
});

test("an admin confirms approval for the selected project and can revoke it", async () => {
	const writes = await render(GlobalPermission.Admin);
	await click(byRole("button", approve));
	const dialog = byRole("alertdialog", /Sales/);
	expect(dialog.textContent).toContain("future changes");
	await click(byRole("button", "Cancel", dialog));
	expect(writes).toEqual([]);
	await confirm(approve);
	expect(writes).toEqual([
		{ path: `${projectPath}/interface-approval`, body: { approved: true } },
	]);
	await confirm(revoke);
	expect(writes.at(-1)).toEqual({
		path: `${projectPath}/interface-approval`,
		body: { approved: false },
	});
	expect(byRole("button", approve)).toBeTruthy();
});

test("an unsuccessful approval leaves prompts enabled and allows retry", async () => {
	const pending = Promise.withResolvers<void>();
	let first = true;
	const writes = await render(GlobalPermission.Admin, async () => {
		if (!first) return;
		first = false;
		await pending.promise;
	});
	await confirm(approve);
	expect(byRole("button", "Saving…").hasAttribute("disabled")).toBe(true);
	pending.reject(new Error("unavailable"));
	await settleUntil(() => Boolean(queryByRole("alert")), 1000);
	expect(byRole("alert").textContent).toContain("Try again");
	expect(byRole("button", approve).hasAttribute("disabled")).toBe(false);
	expect(writes).toHaveLength(1);
	await confirm(approve);
	expect(queryByRole("alert")).toBeNull();
	expect(byRole("button", revoke)).toBeTruthy();
});

test("the confirmed approval stays visible if refreshing the project fails", async () => {
	await render(GlobalPermission.Admin, undefined, true);
	await confirm(approve);
	expect(byRole("button", revoke)).toBeTruthy();
});
