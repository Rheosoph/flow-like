// @vitest-environment happy-dom
import type * as React from "react";
import { act, createElement } from "react";
import { type Root, createRoot } from "react-dom/client";
import { AuthContext } from "react-oidc-context";
import { toast } from "sonner";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string) => fallback,
	}),
}));

import { GlobalSignInPrompt } from "./sign-in-prompt";

type AuthValue = React.ComponentProps<typeof AuthContext.Provider>["value"];

const TOKEN_REQUIRED =
	"Authentication token required for app request: apps/app-1/comments";
const originalError = toast.error;
const shown = vi.fn((_message: unknown, _data?: unknown) => "toast-id");
const signinRedirect = vi.fn(async (_args?: unknown) => {});

let root: Root;
let container: HTMLDivElement;

function render(authenticated: boolean) {
	const auth = {
		isAuthenticated: authenticated,
		isLoading: false,
		signinRedirect,
	} as unknown as AuthValue;
	act(() => {
		root.render(
			createElement(
				AuthContext.Provider,
				{ value: auth },
				createElement(GlobalSignInPrompt),
			),
		);
	});
}

function signInButton() {
	return [...document.body.querySelectorAll("button")].find(
		(button) => button.textContent === "Sign in",
	);
}

beforeEach(() => {
	(
		globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
	).IS_REACT_ACT_ENVIRONMENT = true;
	shown.mockClear();
	signinRedirect.mockClear();
	toast.error = shown;
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
});

afterEach(() => {
	act(() => root.unmount());
	container.remove();
	toast.error = originalError;
});

test("a signed-out sign-in error opens the prompt instead of a toast", async () => {
	render(false);

	act(() => {
		toast.error(TOKEN_REQUIRED);
	});

	expect(shown).not.toHaveBeenCalled();
	expect(document.body.textContent).toContain("Sign in to continue");

	await act(async () => {
		signInButton()?.click();
	});

	expect(signinRedirect).toHaveBeenCalledWith({ url_state: "/" });
	expect(signInButton()).toBeUndefined();
});

test("a signed-in session keeps the plain toast", () => {
	render(true);

	act(() => {
		toast.error(TOKEN_REQUIRED);
	});

	expect(shown).toHaveBeenCalledWith(TOKEN_REQUIRED, undefined);
	expect(signInButton()).toBeUndefined();
});

test("unmounting restores plain error toasts", () => {
	render(false);
	act(() => root.unmount());
	root = createRoot(container);

	expect(toast.error).toBe(shown);
});
