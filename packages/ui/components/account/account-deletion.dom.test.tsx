// @vitest-environment happy-dom
import type * as React from "react";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { AuthContext } from "react-oidc-context";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { IAccountDeletionStatus } from "../../state/backend-state/user-state";

const mockState = vi.hoisted(() => ({
	status: {
		scheduled: false,
		scheduled_for: null,
		requested_at: null,
		restorable: false,
	} as IAccountDeletionStatus,
	getAccountDeletion: vi.fn(),
	requestAccountDeletion: vi.fn(),
	restoreAccount: vi.fn(),
	toastSuccess: vi.fn(),
	toastError: vi.fn(),
}));

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string, vars?: Record<string, string>) => {
			if (!vars) return fallback;
			return Object.entries(vars).reduce(
				(text, [k, v]) => text.replace(`{{${k}}}`, v),
				fallback,
			);
		},
	}),
}));

vi.mock("sonner", () => ({
	toast: {
		success: mockState.toastSuccess,
		error: mockState.toastError,
	},
}));

vi.mock("../ui/alert", () => ({
	Alert: ({ children }: { children: React.ReactNode }) =>
		createElement("div", { role: "alert" }, children),
	AlertDescription: ({ children }: { children: React.ReactNode }) =>
		createElement("div", null, children),
}));

vi.mock("../../state/backend-state", () => ({
	useBackend: () => ({
		userState: {
			getAccountDeletion: mockState.getAccountDeletion,
			requestAccountDeletion: mockState.requestAccountDeletion,
			restoreAccount: mockState.restoreAccount,
		},
	}),
}));

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AccountDeletionBanner } from "./account-deletion-banner";
import { AccountDeletionCard } from "./account-deletion-card";

function renderWithProviders(
	element: React.ReactElement,
	authenticated = true,
) {
	const container = document.createElement("div");
	document.body.appendChild(container);
	const root = createRoot(container);
	const queryClient = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	const authValue = {
		isAuthenticated: authenticated,
	} as React.ComponentProps<typeof AuthContext.Provider>["value"];
	act(() => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(AuthContext.Provider, { value: authValue }, element),
			),
		);
	});
	return {
		container,
		cleanup: () => {
			act(() => root.unmount());
			container.remove();
		},
	};
}

async function flush() {
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, 10));
	});
}

beforeEach(() => {
	mockState.status = {
		scheduled: false,
		scheduled_for: null,
		requested_at: null,
		restorable: false,
	};
	mockState.getAccountDeletion.mockImplementation(async () => mockState.status);
	mockState.requestAccountDeletion.mockReset();
	mockState.restoreAccount.mockReset();
	mockState.toastSuccess.mockReset();
	mockState.toastError.mockReset();
});

afterEach(() => {
	document.body.innerHTML = "";
});

test("banner stays hidden when deletion is not scheduled", async () => {
	const view = renderWithProviders(createElement(AccountDeletionBanner));
	await flush();
	expect(view.container.textContent).toBe("");
	view.cleanup();
});

test("banner shows scheduled date and restores account", async () => {
	mockState.status = {
		scheduled: true,
		scheduled_for: "2027-01-09T00:00:00Z",
		requested_at: "2026-12-10T00:00:00Z",
		restorable: true,
	};
	const restored: IAccountDeletionStatus = {
		scheduled: false,
		scheduled_for: null,
		requested_at: null,
		restorable: false,
	};
	mockState.restoreAccount.mockImplementation(async () => {
		mockState.status = restored;
		return restored;
	});

	const view = renderWithProviders(createElement(AccountDeletionBanner));
	await flush();
	expect(view.container.textContent).toContain(
		"Your account will be deleted on",
	);
	const restoreBtn = Array.from(view.container.querySelectorAll("button")).find(
		(btn) => btn.textContent?.includes("Restore account"),
	);
	expect(restoreBtn).toBeTruthy();

	await act(async () => {
		restoreBtn?.click();
	});
	await flush();
	expect(mockState.restoreAccount).toHaveBeenCalledTimes(1);
	expect(mockState.toastSuccess).toHaveBeenCalledTimes(1);
	view.cleanup();
});

test("card renders Delete account button when active and Restore when scheduled", async () => {
	const view = renderWithProviders(createElement(AccountDeletionCard));
	await flush();
	expect(view.container.textContent).toContain("Delete account");
	view.cleanup();

	mockState.status = {
		scheduled: true,
		scheduled_for: "2027-01-09T00:00:00Z",
		requested_at: "2026-12-10T00:00:00Z",
		restorable: true,
	};
	const scheduledView = renderWithProviders(createElement(AccountDeletionCard));
	await flush();
	expect(scheduledView.container.textContent).toContain("Restore account");
	expect(scheduledView.container.textContent).toContain(
		"turning Events back on manually",
	);
	scheduledView.cleanup();
});
