import Dexie, { type EntityTable } from "dexie";

/** One person's section chrome for one app, on this device. */
export interface IConfigNavApp {
	appId: string;
	/** Absent until the person pins or unpins something: the role defaults apply. */
	pins?: string[];
	/** Section routes, newest first. */
	recent: string[];
	updatedAt: number;
}

/** How often a person opened `to` right after `from`, across apps. */
export interface IConfigNavHabit {
	id: string;
	from: string;
	to: string;
	count: number;
	updatedAt: number;
}

export const CONFIG_NAV_DB = "Config-Nav-DB";

const RECENT_LIMIT = 8;
const MAX_APPS = 200;
const MAX_HABITS = 400;

const configNavDb = new Dexie(CONFIG_NAV_DB) as Dexie & {
	apps: EntityTable<IConfigNavApp, "appId">;
	habits: EntityTable<IConfigNavHabit, "id">;
};

configNavDb.version(1).stores({
	apps: "&appId, updatedAt",
	habits: "&id, from, updatedAt",
});

export { configNavDb };

function habitId(from: string, to: string): string {
	return `${from}>${to}`;
}

async function pruneOldest(
	table: typeof configNavDb.apps | typeof configNavDb.habits,
	keep: number,
): Promise<void> {
	const excess = (await table.count()) - keep;
	if (excess <= 0) return;
	const stale = await table.orderBy("updatedAt").limit(excess).primaryKeys();
	await table.bulkDelete(stale as never[]);
}

export async function saveConfigPins(
	appId: string,
	pins: readonly string[],
): Promise<void> {
	await configNavDb.transaction("rw", configNavDb.apps, async () => {
		const row = await configNavDb.apps.get(appId);
		await configNavDb.apps.put({
			appId,
			recent: row?.recent ?? [],
			pins: [...pins],
			updatedAt: Date.now(),
		});
	});
}

/** Records an opened section, and the step from the previous one as a habit. */
export async function recordConfigVisit(
	appId: string,
	from: string | null,
	to: string,
): Promise<void> {
	const now = Date.now();
	await configNavDb.transaction(
		"rw",
		configNavDb.apps,
		configNavDb.habits,
		async () => {
			const row = await configNavDb.apps.get(appId);
			const recent = [to, ...(row?.recent ?? []).filter((href) => href !== to)];
			await configNavDb.apps.put({
				appId,
				pins: row?.pins,
				recent: recent.slice(0, RECENT_LIMIT),
				updatedAt: now,
			});
			if (!from || from === to) return;
			const id = habitId(from, to);
			const habit = await configNavDb.habits.get(id);
			await configNavDb.habits.put({
				id,
				from,
				to,
				count: (habit?.count ?? 0) + 1,
				updatedAt: now,
			});
		},
	);
	await pruneOldest(configNavDb.apps, MAX_APPS);
	await pruneOldest(configNavDb.habits, MAX_HABITS);
}

export async function readConfigHabits(
	from: string,
): Promise<IConfigNavHabit[]> {
	return configNavDb.habits.where("from").equals(from).toArray();
}
