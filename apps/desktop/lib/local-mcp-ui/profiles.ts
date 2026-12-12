import { appsDB } from "../apps-db";
import type { LocalMcpUiHandler } from "./handlers";
import {
	applyShortcutRequest,
	parseShortcutRequest,
	sortedShortcuts,
} from "./shortcut-args";

async function profileFor(
	backend: Parameters<LocalMcpUiHandler>[1]["backend"],
	profileId: unknown,
) {
	if (profileId === undefined || profileId === null)
		return await backend.userState.getSettingsProfile();
	if (typeof profileId !== "string")
		throw new Error("profile_id must be a string.");
	const profile = (await backend.userState.getAllSettingsProfiles()).find(
		(candidate) => candidate.hub_profile.id === profileId,
	);
	if (!profile) throw new Error(`No profile with id '${profileId}'.`);
	return profile;
}

const profileShortcuts: LocalMcpUiHandler = async (args, { backend }) => {
	const request = parseShortcutRequest(args);
	const profile = await profileFor(backend, args.profile_id);
	const profileId = profile.hub_profile.id;
	if (!profileId)
		throw new Error(
			"This profile has no id yet; open it once in Flow-Like, then retry.",
		);
	const current = sortedShortcuts(
		await appsDB.shortcuts.where("profileId").equals(profileId).toArray(),
	);
	if (request.action === "list")
		return { profile_id: profileId, shortcuts: current };

	const next = applyShortcutRequest(current, request, {
		profileId,
		newId: () => crypto.randomUUID(),
		now: () => new Date().toISOString(),
	});
	await backend.userState.updateProfileShortcuts(profile, next);
	return { status: "ok", profile_id: profileId, shortcuts: next };
};

export const profileHandlers: Readonly<Record<string, LocalMcpUiHandler>> = {
	"profile.shortcuts": profileShortcuts,
};
