export const PHONE_HOME_ROUTE = "/";
export const PHONE_LIBRARY_ROUTE = "/library";

/** Home and My Apps, the pages that keep the phone's bottom tabs; neither needs a New chat. */
export function isPhoneTabRoute(pathname: string | null | undefined): boolean {
	return pathname === PHONE_HOME_ROUTE || pathname === PHONE_LIBRARY_ROUTE;
}
