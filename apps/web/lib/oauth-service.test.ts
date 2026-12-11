import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { IOAuthProvider } from "../../../packages/ui/lib/oauth/types";

const fixture = vi.hoisted(() => ({
	openUrl: vi.fn(),
	httpPost: vi.fn(),
	setPendingAuth: vi.fn(),
}));

vi.mock("@flow-like/flow-like-ui", async () => ({
	...(await import("../../../packages/ui/lib/oauth/service")),
}));
vi.mock("./oauth-db", () => ({
	oauthTokenStore: {
		cleanupPendingAuth: vi.fn(),
		setPendingAuth: fixture.setPendingAuth,
	},
}));
vi.mock("./tauri-oauth-runtime", () => ({
	tauriOAuthRuntime: {
		openUrl: fixture.openUrl,
		httpPost: fixture.httpPost,
	},
}));
vi.mock("./public-config", () => ({
	getPublicApiUrl: () => "https://api.company.test",
}));
vi.mock("./auth-session", () => ({ reportUnauthorized: vi.fn() }));

const provider: IOAuthProvider = {
	id: "microsoft",
	name: "Microsoft",
	client_id: "graph-connector-client",
	auth_url: "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
	token_url: "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
	scopes: ["User.Read", "offline_access"],
	pkce_required: true,
	requires_secret_proxy: true,
	use_device_flow: false,
};

beforeEach(() => {
	vi.resetModules();
	vi.clearAllMocks();
	vi.stubGlobal("window", {
		location: new URL("https://workflows.company.test:8443/flow?next=ignored"),
	});
	fixture.httpPost.mockResolvedValue(
		Response.json({ access_token: "fixture-access", token_type: "Bearer" }),
	);
});
afterEach(() => vi.unstubAllGlobals());

it("can resolve browser OAuth settings during server rendering", async () => {
	vi.stubGlobal("window", undefined);
	const { webOAuthRedirectUri } = await import("./web-oauth-runtime");
	expect(webOAuthRedirectUri()).toBeUndefined();
	const { getOAuthService } = await import("./oauth-service");
	expect(() => getOAuthService()).not.toThrow();
});

it.each(["cached", "default"] as const)(
	"keeps %s web authorization and code exchange on the deployment callback",
	async (kind) => {
		const module = await import("./oauth-service");
		const service =
			kind === "cached"
				? module.getOAuthService("https://other-hub.company.test")
				: module.oauthService;
		const { authUrl } = await service.startAuthorization(provider);
		const expected = "https://workflows.company.test:8443/thirdparty/callback";
		const params = new URL(authUrl).searchParams;
		expect(params.get("redirect_uri")).toBe(expected);
		expect(params.get("response_type")).toBe("code");
		expect(params.get("code_challenge_method")).toBe("S256");
		expect(params.get("code_challenge")).toBeTruthy();
		expect(fixture.openUrl).toHaveBeenCalledWith(authUrl);
		const pending = fixture.setPendingAuth.mock.calls[0][0];
		expect(pending.redirectUri).toBe(expected);
		await service.exchangeCodeForTokens(
			provider,
			"fixture-code",
			pending.codeVerifier,
			pending.redirectUri,
		);
		const [url, body] = fixture.httpPost.mock.calls[0];
		expect(url).toBe(
			`${kind === "cached" ? "https://other-hub.company.test" : "https://api.company.test"}/api/v1/oauth/token/microsoft`,
		);
		expect(JSON.parse(body)).toMatchObject({
			redirect_uri: expected,
			code_verifier: pending.codeVerifier,
		});
	},
);
