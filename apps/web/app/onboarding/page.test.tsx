// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { WebBackendRef } from "../../lib/web-states/api-utils";
import { WebUserState } from "../../lib/web-states/user-state";
import Onboarding from "./page";

const router = { replace: vi.fn() };
const backend = {
	userState: new WebUserState({
		auth: { isAuthenticated: true, user: { access_token: "account-token" } },
	} as WebBackendRef),
	appState: { getApps: vi.fn() },
};
const t = (_key: string, fallback: string) => fallback;

vi.mock("next/navigation", () => ({ useRouter: () => router }));
vi.mock("react-oidc-context", () => ({
	useAuth: () => ({ isAuthenticated: true, isLoading: false }),
}));
vi.mock("@flow-like/locales", () => ({ useTranslation: () => ({ t }) }));
vi.mock("@flow-like/flow-like-ui", async () => ({
	...(await import("@flow-like/flow-like-ui/components/ui/button")),
	...(await import(
		"@flow-like/flow-like-ui/components/profile-templates/profile-template-picker"
	)),
	useBackend: () => backend,
	useInvalidateInvoke: () => vi.fn(),
	useQueryClient: () => ({ invalidateQueries: vi.fn() }),
	guideWelcomeHref: () => "/welcome",
	formatImportSummaryMessage: () => "Imported",
}));

afterEach(() => {
	vi.unstubAllGlobals();
	localStorage.clear();
	router.replace.mockClear();
});

it("creates the selected hub profiles with the signed-in account and activates the first choice", async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	window.history.replaceState(null, "", "/onboarding?next=%2Flibrary");
	const templates = [
		{ id: "learn", name: "Learning" },
		{ id: "chat", name: "Chatting" },
	];
	const imports: Array<{ authorization: string | null; body: unknown }> = [];
	vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
		if (url.endsWith("/profile")) return Response.json([]);
		if (url.endsWith("/info/profiles")) return Response.json(templates);
		if (!url.endsWith("/profile/from-template")) throw new Error(url);
		const body = JSON.parse(String(init.body));
		imports.push({
			authorization: new Headers(init.headers).get("Authorization"),
			body,
		});
		return Response.json({ profile: { id: `created-${body.template_id}` } });
	});
	const container = document.createElement("div");
	const root = createRoot(container);
	try {
		await act(async () => root.render(<Onboarding />));
		const choices = container.querySelectorAll<HTMLButtonElement>(
			"button[aria-pressed]",
		);
		expect(choices).toHaveLength(2);
		await act(async () => choices[1].click());
		const proceed = Array.from(container.querySelectorAll("button")).find(
			(button) => button.textContent?.startsWith("Continue"),
		);
		expect(proceed).toBeDefined();
		await act(async () => proceed?.click());
		expect(imports).toEqual(
			templates.map(({ id }) => ({
				authorization: "Bearer account-token",
				body: { template_id: id },
			})),
		);
		expect(localStorage.getItem("flow-like-profile-id")).toBe("created-learn");
		expect(router.replace).toHaveBeenCalledWith("/library");
	} finally {
		await act(async () => root.unmount());
	}
});
