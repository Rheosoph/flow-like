// @vitest-environment happy-dom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

const state = vi.hoisted(() => ({
	auth: {
		isAuthenticated: true,
		user: {
			access_token: "api-token",
			profile: { iss: "https://login.test", sub: "spa-sub-a" },
		},
	},
	getInfo: vi.fn(),
}));
vi.mock("react-oidc-context", async () => ({
	AuthContext: (await import("react")).createContext(state.auth),
}));
const backend = {
	profile: { hub: "https://api.test" },
	userState: { getInfo: state.getInfo },
};
vi.mock("../state/backend-state", () => ({ useBackend: () => backend }));
const { useApiAccountId } = await import("./use-api-account-id");
let current: string | undefined;
let client: QueryClient;
let root: ReturnType<typeof createRoot>;
let container: HTMLDivElement;
function Probe() {
	current = useApiAccountId();
	return null;
}
async function show() {
	await act(async () =>
		root.render(
			createElement(QueryClientProvider, { client }, createElement(Probe)),
		),
	);
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, 0));
	});
}
beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	localStorage.clear();
	state.auth.isAuthenticated = true;
	state.auth.user.profile.sub = "spa-sub-a";
	state.getInfo.mockReset().mockResolvedValue({ id: "api-sub-a" });
	client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(async () => {
	await act(async () => root.unmount());
	client.clear();
	container.remove();
});

test("uses the API account ID while preserving the OIDC session subject", async () => {
	await show();
	expect(current).toBe("api-sub-a");
	expect(state.auth.user.profile.sub).toBe("spa-sub-a");
});

test("never returns another account's ID or falls back to the ID-token subject", async () => {
	await show();
	state.auth.user.profile.sub = "spa-sub-b";
	state.getInfo.mockRejectedValue(new Error("unavailable"));
	await show();
	expect(current).toBeUndefined();
	state.auth.isAuthenticated = false;
	state.auth.user.profile.sub = "spa-sub-a";
	await show();
	expect(current).toBeUndefined();
});

test("does not accept an invalid account identifier", async () => {
	state.getInfo.mockResolvedValue({ id: 123 });
	await show();
	expect(current).toBeUndefined();
});

test("answers with the ID this session last had while /user/info loads", async () => {
	await show();
	await act(async () => root.unmount());
	client.clear();
	root = createRoot(container);
	state.getInfo.mockReturnValue(new Promise(() => {}));
	await show();
	expect(current).toBe("api-sub-a");
	state.auth.user.profile.sub = "spa-sub-b";
	await show();
	expect(current).toBeUndefined();
});
