import { toast } from "sonner";
import { redactApiPathSecrets } from "../api-error";

const SIGN_IN_REQUIRED_TEXT = [
	/Authentication token required/,
	/\bmust be (?:logged|signed) in\b/i,
	/^Sign in to continue\b/i,
	/\[(?:UNAUTHORIZED|HTTP_401)[\];]/,
];

const PROMPTED_TOAST_ID = "sign-in-required";

/** A hub request that needs the user's token was about to go out without one. */
export class SignInRequiredError extends Error {
	constructor(path: string) {
		super(
			`Authentication token required for app request: ${redactApiPathSecrets(path)}`,
		);
		this.name = "SignInRequiredError";
	}
}

/** True for feedback text whose only remedy is signing in, including a hub 401. */
export function isSignInRequiredText(text: unknown): boolean {
	return (
		typeof text === "string" &&
		SIGN_IN_REQUIRED_TEXT.some((pattern) => pattern.test(text))
	);
}

/**
 * Hands error toasts that only say "sign in" to `prompt` instead of showing
 * them; `prompt` returns false to let the toast through. Every caller reports
 * failures with `toast.error(error.message)`, so this one seam covers them all.
 * Returns the function that restores plain error toasts.
 */
export function routeSignInRequiredToasts(prompt: () => boolean): () => void {
	const showError = toast.error;
	const routed: typeof toast.error = (message, data) => {
		if (
			(isSignInRequiredText(message) ||
				isSignInRequiredText(data?.description)) &&
			prompt()
		) {
			// The error usually replaces a loading toast with the same id.
			if (data?.id !== undefined) toast.dismiss(data.id);
			return data?.id ?? PROMPTED_TOAST_ID;
		}
		return showError(message, data);
	};
	toast.error = routed;
	return () => {
		if (toast.error === routed) toast.error = showError;
	};
}
