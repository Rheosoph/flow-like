"use client";

import { useTranslation } from "@flow-like/locales";
import { Loader2, LogIn } from "lucide-react";
import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { AuthContext } from "react-oidc-context";
import { toast } from "sonner";
import { routeSignInRequiredToasts } from "../../lib/auth/sign-in-required";
import { Button } from "../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";

function currentLocation(): string | undefined {
	if (typeof window === "undefined") return undefined;
	const { pathname, search, hash } = window.location;
	return pathname + search + hash;
}

/**
 * Offers sign-in when a signed-out person runs into something that needs an
 * account, in place of the error toast that would only say so. Signed-in
 * sessions keep their toasts: their renewal flows handle a refused token.
 */
export function GlobalSignInPrompt() {
	const { t } = useTranslation("common");
	const auth = useContext(AuthContext);
	const authRef = useRef(auth);
	const [open, setOpen] = useState(false);
	const [redirecting, setRedirecting] = useState(false);
	const signedIn = auth?.isAuthenticated ?? false;

	useEffect(() => {
		authRef.current = auth;
	});

	useEffect(
		() =>
			routeSignInRequiredToasts(() => {
				const current = authRef.current;
				if (!current || current.isLoading || current.isAuthenticated)
					return false;
				setOpen(true);
				return true;
			}),
		[],
	);

	useEffect(() => {
		if (signedIn) setOpen(false);
	}, [signedIn]);

	const signIn = useCallback(async () => {
		if (!auth) return;
		setRedirecting(true);
		try {
			// url_state brings the web app back to this page after the round trip.
			await auth.signinRedirect({ url_state: currentLocation() });
			setOpen(false);
		} catch (error) {
			console.error("Sign-in redirect failed:", error);
			toast.error(
				t("signInFailedTryAgain", "Could not sign in. Please try again."),
			);
		} finally {
			setRedirecting(false);
		}
	}, [auth, t]);

	return (
		<Dialog
			open={open}
			onOpenChange={(next) => {
				if (!next && !redirecting) setOpen(false);
			}}
		>
			<DialogContent className="sm:max-w-sm" showCloseButton={false}>
				<DialogHeader className="items-center text-center sm:text-center">
					<div className="flex size-12 items-center justify-center rounded-full bg-primary/10 text-primary">
						<LogIn className="size-5" />
					</div>
					<DialogTitle>
						{t("signInPrompt.title", "Sign in to continue")}
					</DialogTitle>
					<DialogDescription>
						{t(
							"signInPrompt.description",
							"You need to be signed in to do that. Sign in, then try again.",
						)}
					</DialogDescription>
				</DialogHeader>
				<DialogFooter className="sm:justify-center">
					<Button
						variant="outline"
						disabled={redirecting}
						onClick={() => setOpen(false)}
					>
						{t("notNow", "Not now")}
					</Button>
					<Button disabled={redirecting} onClick={signIn}>
						{redirecting ? (
							<Loader2 className="size-4 animate-spin" />
						) : (
							<LogIn className="size-4" />
						)}
						{t("signIn", "Sign in")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
