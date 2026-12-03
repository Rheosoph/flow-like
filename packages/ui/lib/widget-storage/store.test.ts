import "fake-indexeddb/auto";
import { beforeEach, describe, expect, test } from "vitest";
import {
	WidgetStorageQuotaError,
	applyWidgetStorageBatch,
	clearWidgetStorage,
	clearWidgetStorageKeys,
	getWidgetStorageValues,
	groupWidgetStorageByApp,
	isValidWidgetStorageKey,
	listWidgetStorageKeys,
	summarizeWidgetStorage,
	widgetStorageDb,
	widgetStorageUsage,
} from "./store";

const linux = {
	userId: "user-1",
	appId: "app-a",
	packageId: "com.flow-like.linux",
};
const cad = {
	userId: "user-1",
	appId: "app-a",
	packageId: "com.flow-like.cad",
};
const otherApp = {
	userId: "user-1",
	appId: "app-b",
	packageId: "com.flow-like.linux",
};

const bytes = (...values: number[]) => new Uint8Array(values).buffer;

beforeEach(async () => {
	await widgetStorageDb().entries.clear();
	await widgetStorageDb().scopes.clear();
});

describe("widget storage", () => {
	test("stores binary and text values per scope", async () => {
		await applyWidgetStorageBatch(linux, [
			{ op: "set", key: "disk/0", value: bytes(1, 2, 3) },
			{ op: "set", key: "prefs", value: "dark" },
		]);
		await applyWidgetStorageBatch(cad, [
			{ op: "set", key: "prefs", value: "light" },
		]);
		const [disk, prefs, missing] = await getWidgetStorageValues(linux, [
			"disk/0",
			"prefs",
			"none",
		]);
		expect(new Uint8Array(disk as ArrayBuffer)).toEqual(
			new Uint8Array([1, 2, 3]),
		);
		expect(prefs).toBe("dark");
		expect(missing).toBeUndefined();
		expect((await getWidgetStorageValues(cad, ["prefs"]))[0]).toBe("light");
	});

	test("keeps usage current across overwrites and deletes", async () => {
		await applyWidgetStorageBatch(linux, [
			{ op: "set", key: "a", value: bytes(1, 2, 3, 4) },
			{ op: "set", key: "b", value: "xy" },
		]);
		expect(await widgetStorageUsage(linux)).toMatchObject({
			bytes: 8,
			entries: 2,
		});
		await applyWidgetStorageBatch(linux, [
			{ op: "set", key: "a", value: bytes(1) },
			{ op: "delete", key: "b" },
			{ op: "delete", key: "never-there" },
		]);
		expect(await widgetStorageUsage(linux)).toMatchObject({
			bytes: 1,
			entries: 1,
		});
		await applyWidgetStorageBatch(linux, [{ op: "delete", key: "a" }]);
		expect(await widgetStorageUsage(linux)).toMatchObject({
			bytes: 0,
			entries: 0,
		});
		expect(await summarizeWidgetStorage()).toEqual([]);
	});

	test("the last operation on a key within a batch wins", async () => {
		await applyWidgetStorageBatch(linux, [
			{ op: "set", key: "k", value: "first" },
			{ op: "delete", key: "k" },
			{ op: "set", key: "k", value: "last" },
		]);
		expect((await getWidgetStorageValues(linux, ["k"]))[0]).toBe("last");
		expect(await widgetStorageUsage(linux)).toMatchObject({
			bytes: 8,
			entries: 1,
		});
	});

	test("refuses a batch over the quota and keeps everything as it was", async () => {
		await applyWidgetStorageBatch(
			linux,
			[{ op: "set", key: "a", value: bytes(1, 2) }],
			4,
		);
		const over = applyWidgetStorageBatch(
			linux,
			[
				{ op: "set", key: "b", value: bytes(1, 2) },
				{ op: "set", key: "c", value: bytes(1, 2) },
			],
			4,
		);
		await expect(over).rejects.toBeInstanceOf(WidgetStorageQuotaError);
		expect(
			(await getWidgetStorageValues(linux, ["b", "c"])).every(
				(v) => v === undefined,
			),
		).toBe(true);
		expect(await widgetStorageUsage(linux)).toMatchObject({
			bytes: 2,
			entries: 1,
		});
	});

	test("lists keys by prefix in pages", async () => {
		await applyWidgetStorageBatch(
			linux,
			["disk/2", "disk/0", "disk/1", "snapshot/0", "prefs"].map((key) => ({
				op: "set" as const,
				key,
				value: "v",
			})),
		);
		expect((await listWidgetStorageKeys(linux)).keys).toEqual([
			"disk/0",
			"disk/1",
			"disk/2",
			"prefs",
			"snapshot/0",
		]);
		const first = await listWidgetStorageKeys(linux, {
			prefix: "disk/",
			limit: 2,
		});
		expect(first).toEqual({ keys: ["disk/0", "disk/1"], next: "disk/1" });
		const second = await listWidgetStorageKeys(linux, {
			prefix: "disk/",
			limit: 2,
			after: first.next,
		});
		expect(second).toEqual({ keys: ["disk/2"] });
		expect(await listWidgetStorageKeys(cad)).toEqual({ keys: [] });
	});

	test("clears a prefix or a whole scope", async () => {
		await applyWidgetStorageBatch(linux, [
			{ op: "set", key: "disk/0", value: bytes(1, 2) },
			{ op: "set", key: "disk/1", value: bytes(1, 2) },
			{ op: "set", key: "prefs", value: "x" },
		]);
		expect(await clearWidgetStorageKeys(linux, "disk/")).toMatchObject({
			bytes: 2,
			entries: 1,
		});
		expect((await listWidgetStorageKeys(linux)).keys).toEqual(["prefs"]);
		await clearWidgetStorageKeys(linux);
		expect(await widgetStorageUsage(linux)).toMatchObject({
			bytes: 0,
			entries: 0,
		});
		expect(await summarizeWidgetStorage()).toEqual([]);
	});

	test("clears one app, one package, or leaves other apps alone", async () => {
		for (const scope of [linux, cad, otherApp]) {
			await applyWidgetStorageBatch(scope, [
				{ op: "set", key: "k", value: bytes(1, 2, 3) },
			]);
		}
		expect(
			await clearWidgetStorage({
				appId: "app-a",
				packageId: "com.flow-like.cad",
			}),
		).toEqual({
			bytes: 3,
			entries: 1,
		});
		expect((await getWidgetStorageValues(cad, ["k"]))[0]).toBeUndefined();
		expect(await clearWidgetStorage({ appId: "app-a" })).toEqual({
			bytes: 3,
			entries: 1,
		});
		const left = await summarizeWidgetStorage();
		expect(left.map((scope) => scope.appId)).toEqual(["app-b"]);
		expect((await getWidgetStorageValues(otherApp, ["k"]))[0]).toBeInstanceOf(
			ArrayBuffer,
		);
	});

	test("groups usage per app with its packages, largest first", async () => {
		await applyWidgetStorageBatch(linux, [
			{ op: "set", key: "k", value: bytes(1, 2, 3) },
		]);
		await applyWidgetStorageBatch(cad, [
			{ op: "set", key: "k", value: bytes(1) },
		]);
		await applyWidgetStorageBatch({ ...linux, userId: "user-2" }, [
			{ op: "set", key: "k", value: bytes(1, 2) },
		]);
		await applyWidgetStorageBatch(otherApp, [
			{ op: "set", key: "k", value: bytes(1) },
		]);
		const apps = groupWidgetStorageByApp(await summarizeWidgetStorage());
		expect(apps.map((app) => [app.appId, app.bytes, app.entries])).toEqual([
			["app-a", 6, 3],
			["app-b", 1, 1],
		]);
		expect(apps[0]?.packages).toEqual([
			{ packageId: "com.flow-like.linux", bytes: 5, entries: 2 },
			{ packageId: "com.flow-like.cad", bytes: 1, entries: 1 },
		]);
	});

	test("validates keys", () => {
		expect(isValidWidgetStorageKey("disk/0")).toBe(true);
		expect(isValidWidgetStorageKey("")).toBe(false);
		expect(isValidWidgetStorageKey("a\u0000b")).toBe(false);
		expect(isValidWidgetStorageKey("x".repeat(513))).toBe(false);
		expect(isValidWidgetStorageKey(42)).toBe(false);
	});
});
