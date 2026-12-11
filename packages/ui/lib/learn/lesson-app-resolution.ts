import type { UserCourseEnrollment } from "./types";

interface ResolveLessonAppOptions {
	appId?: string | null;
	alias?: string;
	enrollment?: UserCourseEnrollment;
	openApp: (alias: string) => Promise<{ app_id: string }>;
	refreshEnrollment: () => Promise<UserCourseEnrollment | undefined>;
}

export async function resolveLessonApp({
	appId,
	alias,
	enrollment,
	openApp,
	refreshEnrollment,
}: ResolveLessonAppOptions) {
	if (alias) {
		let linkedId = enrollment?.linked_app_ids[alias];
		if (!linkedId) {
			const opened = await openApp(alias);
			// The fork creates new board and node IDs. Read those before navigating.
			enrollment = await refreshEnrollment();
			linkedId = enrollment?.linked_app_ids[alias];
			if (linkedId !== opened.app_id) {
				throw new Error(
					"The practice app is not ready yet. Try opening it again.",
				);
			}
		}
		return { appId: linkedId, alias, enrollment };
	}
	if (!appId) return null;
	return {
		appId,
		alias: Object.entries(enrollment?.linked_app_ids ?? {}).find(
			([, linkedId]) => linkedId === appId,
		)?.[0],
		enrollment,
	};
}
