import { afterAll, afterEach, describe, expect, test } from "bun:test";
import type { IBackendState } from "../../../state/backend-state";
import {
	byRole,
	click,
	installDom,
	queryByRole,
	settle,
	typeInto,
} from "../devices/testing/dom-harness";

const dom = installDom();
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { BackendContext } = await import("../../../state/backend-state");
const { AppRealtimeSettings } = await import("./app-realtime-settings");
afterEach(dom.cleanup);
afterAll(dom.restore);

const shared = { packageId: "acme.tracker", packageVersion: "1.2.0" };
const room = {
	kind: "room",
	name: "shared",
	audience: { type: "members" },
	publisherEvents: [],
	widgets: [{ ...shared, widgetId: "canvas", publish: false }],
};

async function render(initial: unknown = { revision: "", resources: [] }) {
	const received: unknown[] = [];
	const server = { policy: initial };
	const backend = {
		appState: {
			async listPackages() {
				return { "acme.tracker": "1.2.0" };
			},
		},
		eventState: {
			async getEvents() {
				return [{ id: "event-1", name: "Order saved" }];
			},
		},
		roleState: {
			async getRoles() {
				return [null, [{ id: "role-1", name: "Staff" }]];
			},
		},
		registryState: {
			async getAppRealtimePolicy(app: string) {
				expect(app).toBe("project");
				return server.policy;
			},
			async putAppRealtimePolicy(app: string, policy: unknown) {
				expect(app).toBe("project");
				received.push(policy);
				server.policy = { ...(policy as object), revision: "after" };
				return server.policy;
			},
			async getPackage() {
				return {
					version: "1.2.0",
					manifest: {
						widgets: [
							{
								id: "orders",
								name: "Orders",
								contract: {
									capabilities: { realtime: true, realtimePublish: true },
								},
							},
							{
								id: "canvas",
								name: "Canvas",
								contract: { capabilities: { realtimePeers: true } },
							},
						],
					},
				};
			},
		},
	} as unknown as IBackendState;
	await dom.render(
		<QueryClientProvider client={new QueryClient()}>
			<BackendContext.Provider value={backend}>
				<AppRealtimeSettings appId="project" accountId="member" />
			</BackendContext.Provider>
		</QueryClientProvider>,
	);
	await settle();
	return { received, server };
}

async function press(name: string) {
	await click(byRole("button", name));
	await settle();
}

describe("project realtime access", () => {
	test("adds only the selected publisher and exact widget version, preserving other bindings", async () => {
		const { received } = await render({
			revision: "before",
			resources: [room],
		});
		await press("Add channel");
		expect(queryByRole("checkbox", /canvas/)).toBeNull();
		await typeInto(byRole("textbox", "Name"), "orders");
		await click(byRole("checkbox", "acme.tracker@1.2.0 / orders"));
		await click(byRole("checkbox", /Allow .* to publish/));
		await click(byRole("checkbox", "Order saved"));
		expect(received).toEqual([]);
		await press("Save changes");
		expect(received).toEqual([
			{
				revision: "before",
				resources: [
					room,
					{
						kind: "channel",
						name: "orders",
						audience: { type: "personal" },
						widgets: [{ ...shared, widgetId: "orders", publish: true }],
						publisherEvents: ["event-1"],
					},
				],
			},
		]);
	});
	test("validates the room audience and never offers channel publishing in a room", async () => {
		const { received } = await render();
		await press("Add room");
		expect(queryByRole("checkbox", /orders/)).toBeNull();
		expect(queryByRole("checkbox", "Order saved")).toBeNull();
		await click(byRole("checkbox", "acme.tracker@1.2.0 / canvas"));
		await typeInto(byRole("textbox", "Name"), "demo");
		await typeInto(byRole("combobox"), "session");
		const members = byRole("textbox", /Member IDs/);
		await typeInto(members, "person\nperson");
		expect(
			byRole("button", "Save changes").hasAttribute("disabled"),
		).toBeTrue();
		await typeInto(members, "person\nteammate");
		await press("Save changes");
		expect(received).toEqual([
			{
				revision: "",
				resources: [
					{
						...room,
						name: "demo",
						audience: { type: "session", members: ["person", "teammate"] },
					},
				],
			},
		]);
	});
	test("scopes a room by role and uses the returned revision when removing it", async () => {
		const { received } = await render();
		await press("Add room");
		await typeInto(byRole("textbox", "Name"), "shared");
		await click(byRole("checkbox", "acme.tracker@1.2.0 / canvas"));
		await typeInto(byRole("combobox"), "role");
		await settle();
		expect(
			byRole("button", "Save changes").hasAttribute("disabled"),
		).toBeTrue();
		await typeInto(byRole("combobox", /^Role/), "role-1");
		await press("Save changes");
		await press("Edit");
		await press("Remove");
		expect(received).toHaveLength(1);
		await press("Remove");
		expect(received).toEqual([
			{
				revision: "",
				resources: [{ ...room, audience: { type: "role", id: "role-1" } }],
			},
			{ revision: "after", resources: [] },
		]);
	});
	test("cancel and concurrent changes leave the server policy alone", async () => {
		const { received, server } = await render({
			revision: "before",
			resources: [room],
		});
		await press("Edit");
		await press("Remove");
		await press("Cancel");
		await press("Edit");
		await press("Remove");
		server.policy = { revision: "new", resources: [] };
		await press("Remove");
		expect(byRole("alert").textContent).toContain("Another admin");
		expect(received).toEqual([]);
	});
	test("an unknown policy shape cannot be replaced with an empty policy", async () => {
		await render({ revision: "", resources: [], futureField: true });
		expect(queryByRole("button", "Add channel")).toBeNull();
		expect(byRole("alert").textContent).toContain("Could not load");
	});
});
