import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const browser = resolve(root, "packages/device-crypto/web");
const read = (path: string) =>
	Bun.TOML.parse(readFileSync(path, "utf8")) as any;
const workspace = read(resolve(root, "Cargo.toml"));
const native = read(resolve(root, "packages/device-crypto/Cargo.toml"));
const web = read(resolve(browser, "Cargo.toml"));

function normalized(value: any, directory: string) {
	const result = typeof value === "string" ? { version: value } : { ...value };
	if (result.path) result.path = resolve(directory, result.path);
	if (result.features) result.features = [...new Set(result.features)].sort();
	return result;
}

function inherited(name: string, value: any) {
	if (!value.workspace)
		return normalized(value, resolve(root, "packages/device-crypto"));
	const base = normalized(workspace.workspace.dependencies[name], root);
	const { workspace: _workspace, features, ...overrides } = value;
	return normalized(
		{
			...base,
			...overrides,
			...(features || base.features
				? { features: [...(base.features ?? []), ...(features ?? [])] }
				: {}),
		},
		root,
	);
}

describe("device-crypto browser workspace", () => {
	test("uses the native source, features and dependency declarations", () => {
		expect(web.workspace).toEqual({ resolver: "2" });
		expect(web.package).toEqual({ ...native.package, publish: false });
		expect(web.lib).toEqual({ ...native.lib, path: "../src/lib.rs" });
		expect(web.features).toEqual(native.features);
		for (const section of ["dependencies", "dev-dependencies"]) {
			expect(Object.keys(web[section]).sort()).toEqual(
				Object.keys(native[section]).sort(),
			);
			for (const [name, value] of Object.entries(native[section])) {
				expect(normalized(web[section][name], browser)).toEqual(
					inherited(name, value),
				);
			}
		}
	});

	test("retains root lockfile versions and checksums without server or Git packages", () => {
		const key = (pkg: any) =>
			`${pkg.name}\n${pkg.version}\n${pkg.source ?? ""}`;
		const original = new Map(
			read(resolve(root, "Cargo.lock")).package.map((pkg: any) => [
				key(pkg),
				pkg,
			]),
		);
		const selected = read(resolve(browser, "Cargo.lock")).package;
		const local = [];
		for (const pkg of selected) {
			expect(original.has(key(pkg))).toBe(true);
			expect(pkg.checksum).toBe((original.get(key(pkg)) as any).checksum);
			if (pkg.source) {
				expect(pkg.source).toBe(
					"registry+https://github.com/rust-lang/crates.io-index",
				);
			} else {
				local.push(pkg.name);
			}
		}
		expect(local.sort()).toEqual([
			"flow-like-device-crypto",
			"flow-like-device-protocol",
			"flow-like-types-contracts",
		]);
		expect(
			selected.find((pkg: any) => pkg.name === "wasm-bindgen"),
		).toBeDefined();
	});
});
