import type { AuthContextProps } from "react-oidc-context";
import { getApiOrigin } from "./api-url";

const backendIds = new WeakMap<object, number>();
let nextBackendId = 0;

/** OIDC subjects partition sessions; the API supplies the account ID separately. */
export function accountQueryDeps(
	userState: object,
	auth: Pick<AuthContextProps, "user" | "isAuthenticated">,
	hub = getApiOrigin(),
) {
	let backendId = backendIds.get(userState);
	if (backendId === undefined) {
		backendId = ++nextBackendId;
		backendIds.set(userState, backendId);
	}
	return [
		{
			account: {
				backendId,
				hub,
				issuer: auth.user?.profile.iss ?? null,
				subject: auth.user?.profile.sub ?? null,
				authenticated: auth.isAuthenticated,
			},
		},
	];
}
