import Dexie, { type EntityTable, type Table, cmp } from "dexie";

/** Data package widgets keep in this browser, one scope per user, app and package. */
export const WIDGET_STORAGE_DB = "flow-like-widget-storage";

export const WIDGET_STORAGE_SCOPE_QUOTA = 4 * 1024 ** 3;
export const MAX_WIDGET_STORAGE_KEY_LENGTH = 512;
export const MAX_WIDGET_STORAGE_LIST = 1000;

export type WidgetStorageValue = ArrayBuffer | string;

export interface WidgetStorageScope {
	readonly userId: string;
	readonly appId: string;
	readonly packageId: string;
}

export interface WidgetStorageScopeSummary extends WidgetStorageScope {
	readonly id: string;
	readonly bytes: number;
	readonly entries: number;
	readonly createdAt: number;
	readonly updatedAt: number;
}

export type WidgetStorageOp =
	| {
			readonly op: "set";
			readonly key: string;
			readonly value: WidgetStorageValue;
	  }
	| { readonly op: "delete"; readonly key: string };

export interface WidgetStorageUsage {
	readonly bytes: number;
	readonly entries: number;
	readonly quota: number;
}

export class WidgetStorageQuotaError extends Error {
	constructor(
		readonly needed: number,
		readonly quota: number,
	) {
		super(`Widget storage needs ${needed} bytes but its quota is ${quota}`);
		this.name = "WidgetStorageQuotaError";
	}
}

interface EntryRecord {
	scope: string;
	key: string;
	value: WidgetStorageValue;
	size: number;
	updatedAt: number;
}

type ScopeRecord = WidgetStorageScopeSummary;

type WidgetStorageDexie = Dexie & {
	entries: Table<EntryRecord, [string, string]>;
	scopes: EntityTable<ScopeRecord, "id">;
};

let database: WidgetStorageDexie | null = null;

export function widgetStorageDb(): WidgetStorageDexie {
	if (!database) {
		const created = new Dexie(WIDGET_STORAGE_DB) as WidgetStorageDexie;
		created.version(1).stores({
			entries: "[scope+key], scope",
			scopes: "id, appId, userId",
		});
		database = created;
	}
	return database;
}

export function widgetStorageScopeId(scope: WidgetStorageScope): string {
	return [scope.userId, scope.appId, scope.packageId]
		.map(encodeURIComponent)
		.join("/");
}

export function widgetStorageValueBytes(value: WidgetStorageValue): number {
	return typeof value === "string" ? value.length * 2 : value.byteLength;
}

/** Keys are 1–512 characters without control characters. */
export function isValidWidgetStorageKey(key: unknown): key is string {
	return (
		typeof key === "string" &&
		key.length > 0 &&
		key.length <= MAX_WIDGET_STORAGE_KEY_LENGTH &&
		// biome-ignore lint/suspicious/noControlCharactersInRegex: control characters are what this rejects
		!/[\u0000-\u001f\u007f]/.test(key)
	);
}

function keyRange(scope: string, prefix = ""): [unknown[], unknown[]] {
	return prefix
		? [
				[scope, prefix],
				[scope, `${prefix}￿`],
			]
		: [
				[scope, Dexie.minKey],
				[scope, Dexie.maxKey],
			];
}

export async function getWidgetStorageValues(
	scope: WidgetStorageScope,
	keys: readonly string[],
): Promise<(WidgetStorageValue | undefined)[]> {
	const id = widgetStorageScopeId(scope);
	const records = await widgetStorageDb().entries.bulkGet(
		keys.map((key) => [id, key]),
	);
	return records.map((record) => record?.value);
}

/** Applies every operation or none, and keeps the scope's usage current. */
export async function applyWidgetStorageBatch(
	scope: WidgetStorageScope,
	ops: readonly WidgetStorageOp[],
	quota = WIDGET_STORAGE_SCOPE_QUOTA,
): Promise<WidgetStorageUsage> {
	const db = widgetStorageDb();
	const id = widgetStorageScopeId(scope);
	const now = Date.now();
	const final = new Map<string, WidgetStorageValue | undefined>();
	for (const op of ops)
		final.set(op.key, op.op === "set" ? op.value : undefined);
	const keys = [...final.keys()];
	return db.transaction("rw", db.entries, db.scopes, async () => {
		const existing = await db.entries.bulkGet(keys.map((key) => [id, key]));
		const current = await db.scopes.get(id);
		let bytes = current?.bytes ?? 0;
		let entries = current?.entries ?? 0;
		const puts: EntryRecord[] = [];
		const deletes: [string, string][] = [];
		keys.forEach((key, index) => {
			const before = existing[index];
			const value = final.get(key);
			if (before) {
				bytes -= before.size;
				entries -= 1;
			}
			if (value === undefined) {
				if (before) deletes.push([id, key]);
				return;
			}
			const size = widgetStorageValueBytes(value);
			bytes += size;
			entries += 1;
			puts.push({ scope: id, key, value, size, updatedAt: now });
		});
		if (puts.length > 0 && bytes > quota) {
			throw new WidgetStorageQuotaError(bytes, quota);
		}
		if (puts.length > 0) await db.entries.bulkPut(puts);
		if (deletes.length > 0) await db.entries.bulkDelete(deletes);
		if (entries > 0) {
			await db.scopes.put({
				...scope,
				id,
				bytes,
				entries,
				createdAt: current?.createdAt ?? now,
				updatedAt: now,
			});
		} else if (current) {
			await db.scopes.delete(id);
		}
		return { bytes: Math.max(0, bytes), entries: Math.max(0, entries), quota };
	});
}

export async function listWidgetStorageKeys(
	scope: WidgetStorageScope,
	options: { prefix?: string; after?: string; limit?: number } = {},
): Promise<{ keys: string[]; next?: string }> {
	const id = widgetStorageScopeId(scope);
	const limit = Math.min(
		Math.max(1, options.limit ?? MAX_WIDGET_STORAGE_LIST),
		MAX_WIDGET_STORAGE_LIST,
	);
	const [lower, upper] = keyRange(id, options.prefix);
	const from =
		options.after && options.after >= (options.prefix ?? "")
			? [id, options.after]
			: lower;
	if (cmp(from, upper) >= 0) return { keys: [] };
	const primaryKeys = await widgetStorageDb()
		.entries.where("[scope+key]")
		.between(from, upper, from === lower, true)
		.limit(limit + 1)
		.primaryKeys();
	const keys = primaryKeys.map((pair) => (pair as [string, string])[1]);
	if (keys.length <= limit) return { keys };
	const page = keys.slice(0, limit);
	return { keys: page, next: page[page.length - 1] };
}

/** Removes the scope's keys under `prefix`, or the whole scope without one. */
export async function clearWidgetStorageKeys(
	scope: WidgetStorageScope,
	prefix?: string,
): Promise<WidgetStorageUsage> {
	const db = widgetStorageDb();
	const id = widgetStorageScopeId(scope);
	return db.transaction("rw", db.entries, db.scopes, async () => {
		const current = await db.scopes.get(id);
		if (!prefix) {
			await db.entries.where("scope").equals(id).delete();
			if (current) await db.scopes.delete(id);
			return { bytes: 0, entries: 0, quota: WIDGET_STORAGE_SCOPE_QUOTA };
		}
		const [lower, upper] = keyRange(id, prefix);
		let freed = 0;
		let removed = 0;
		await db.entries
			.where("[scope+key]")
			.between(lower, upper, true, true)
			.each((record) => {
				freed += record.size;
				removed += 1;
			});
		await db.entries
			.where("[scope+key]")
			.between(lower, upper, true, true)
			.delete();
		const bytes = Math.max(0, (current?.bytes ?? 0) - freed);
		const entries = Math.max(0, (current?.entries ?? 0) - removed);
		if (current && entries > 0) {
			await db.scopes.put({
				...current,
				bytes,
				entries,
				updatedAt: Date.now(),
			});
		} else if (current) {
			await db.scopes.delete(id);
		}
		return { bytes, entries, quota: WIDGET_STORAGE_SCOPE_QUOTA };
	});
}

export async function widgetStorageUsage(
	scope: WidgetStorageScope,
): Promise<WidgetStorageUsage> {
	const current = await widgetStorageDb().scopes.get(
		widgetStorageScopeId(scope),
	);
	return {
		bytes: current?.bytes ?? 0,
		entries: current?.entries ?? 0,
		quota: WIDGET_STORAGE_SCOPE_QUOTA,
	};
}

/** Every scope with data, for the storage settings. Reads no values. */
export async function summarizeWidgetStorage(): Promise<
	WidgetStorageScopeSummary[]
> {
	return widgetStorageDb().scopes.toArray();
}

/** The operations a widget's storage requests run against. */
export interface WidgetStorageBackend {
	get(
		scope: WidgetStorageScope,
		keys: readonly string[],
	): Promise<(WidgetStorageValue | undefined)[]>;
	batch(
		scope: WidgetStorageScope,
		ops: readonly WidgetStorageOp[],
	): Promise<WidgetStorageUsage>;
	list(
		scope: WidgetStorageScope,
		options: { prefix?: string; after?: string; limit?: number },
	): Promise<{ keys: string[]; next?: string }>;
	clear(
		scope: WidgetStorageScope,
		prefix?: string,
	): Promise<WidgetStorageUsage>;
	usage(scope: WidgetStorageScope): Promise<WidgetStorageUsage>;
}

export const indexedDbWidgetStorage: WidgetStorageBackend = {
	get: getWidgetStorageValues,
	batch: (scope, ops) => applyWidgetStorageBatch(scope, ops),
	list: listWidgetStorageKeys,
	clear: clearWidgetStorageKeys,
	usage: widgetStorageUsage,
};

export interface WidgetPackageUsage {
	readonly packageId: string;
	readonly bytes: number;
	readonly entries: number;
}

export interface WidgetAppUsage {
	readonly appId: string;
	readonly bytes: number;
	readonly entries: number;
	readonly updatedAt: number;
	readonly packages: readonly WidgetPackageUsage[];
}

/** One row per app with its packages, merged across users, largest first. */
export function groupWidgetStorageByApp(
	scopes: readonly WidgetStorageScopeSummary[],
): WidgetAppUsage[] {
	const apps = new Map<
		string,
		{
			bytes: number;
			entries: number;
			updatedAt: number;
			packages: Map<string, WidgetPackageUsage>;
		}
	>();
	for (const scope of scopes) {
		const app = apps.get(scope.appId) ?? {
			bytes: 0,
			entries: 0,
			updatedAt: 0,
			packages: new Map<string, WidgetPackageUsage>(),
		};
		app.bytes += scope.bytes;
		app.entries += scope.entries;
		app.updatedAt = Math.max(app.updatedAt, scope.updatedAt);
		const pkg = app.packages.get(scope.packageId);
		app.packages.set(scope.packageId, {
			packageId: scope.packageId,
			bytes: (pkg?.bytes ?? 0) + scope.bytes,
			entries: (pkg?.entries ?? 0) + scope.entries,
		});
		apps.set(scope.appId, app);
	}
	return [...apps]
		.map(([appId, app]) => ({
			appId,
			bytes: app.bytes,
			entries: app.entries,
			updatedAt: app.updatedAt,
			packages: [...app.packages.values()].sort((a, b) => b.bytes - a.bytes),
		}))
		.sort((a, b) => b.bytes - a.bytes);
}

/** Deletes the data of one app, optionally narrowed to one package or user. */
export async function clearWidgetStorage(filter: {
	readonly appId: string;
	readonly packageId?: string;
	readonly userId?: string;
}): Promise<{ bytes: number; entries: number }> {
	const db = widgetStorageDb();
	return db.transaction("rw", db.entries, db.scopes, async () => {
		const scopes = (
			await db.scopes.where("appId").equals(filter.appId).toArray()
		).filter(
			(scope) =>
				(filter.packageId === undefined ||
					scope.packageId === filter.packageId) &&
				(filter.userId === undefined || scope.userId === filter.userId),
		);
		for (const scope of scopes) {
			await db.entries.where("scope").equals(scope.id).delete();
			await db.scopes.delete(scope.id);
		}
		return scopes.reduce(
			(total, scope) => ({
				bytes: total.bytes + scope.bytes,
				entries: total.entries + scope.entries,
			}),
			{ bytes: 0, entries: 0 },
		);
	});
}
