import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { toast } from "sonner";
import {
	SignInRequiredError,
	isSignInRequiredText,
	routeSignInRequiredToasts,
} from "./sign-in-required";

describe("SignInRequiredError", () => {
	test("names the request without query data", () => {
		const error = new SignInRequiredError("apps/app-1/comments?offset=10");
		expect(error.message).toBe(
			"Authentication token required for app request: apps/app-1/comments",
		);
		expect(isSignInRequiredText(error.message)).toBe(true);
	});
});

describe("isSignInRequiredText", () => {
	test.each([
		"Authentication token required for app request: apps/x/comments",
		"Error: Authentication token required for app request: apps/x/team",
		"You must be logged in to leave a review.",
		"You must be signed in to continue.",
		"Sign in to continue.",
		"[UNAUTHORIZED; ref 4f2] Missing bearer token",
		"[HTTP_401] Unauthorized",
	])("matches %p", (text) => {
		expect(isSignInRequiredText(text)).toBe(true);
	});

	test.each([
		"[FORBIDDEN] You do not have access to this app",
		"Failed to submit review",
		"Could not sign in. Please try again.",
		undefined,
		42,
	])("ignores %p", (text) => {
		expect(isSignInRequiredText(text)).toBe(false);
	});
});

describe("routeSignInRequiredToasts", () => {
	const originalError = toast.error;
	const originalDismiss = toast.dismiss;
	const shown = mock((_message: unknown, _data?: unknown) => "toast-id");
	const dismissed = mock((id?: string | number) => id ?? "");

	beforeEach(() => {
		shown.mockClear();
		dismissed.mockClear();
		toast.error = shown;
		toast.dismiss = dismissed;
	});

	afterEach(() => {
		toast.error = originalError;
		toast.dismiss = originalDismiss;
	});

	test("prompts instead of toasting a sign-in error", () => {
		const prompt = mock(() => true);
		const restore = routeSignInRequiredToasts(prompt);

		toast.error(new SignInRequiredError("apps/a/comments").message);

		expect(prompt).toHaveBeenCalledTimes(1);
		expect(shown).not.toHaveBeenCalled();
		restore();
	});

	test("reads the description and clears the toast it replaces", () => {
		const restore = routeSignInRequiredToasts(() => true);

		const id = toast.error("Failed to submit review", {
			id: "loading-1",
			description: "You must be logged in.",
		});

		expect(id).toBe("loading-1");
		expect(dismissed).toHaveBeenCalledWith("loading-1");
		expect(shown).not.toHaveBeenCalled();
		restore();
	});

	test("keeps the toast when the prompt declines", () => {
		const restore = routeSignInRequiredToasts(() => false);
		const message = "[UNAUTHORIZED] Missing bearer token";

		toast.error(message);

		expect(shown).toHaveBeenCalledWith(message, undefined);
		restore();
	});

	test("leaves other errors alone and restores plain toasts", () => {
		const prompt = mock(() => true);
		const restore = routeSignInRequiredToasts(prompt);

		toast.error("Failed to submit review");
		restore();

		expect(prompt).not.toHaveBeenCalled();
		expect(shown).toHaveBeenCalledWith("Failed to submit review", undefined);
		expect(toast.error).toBe(shown);
	});
});
