import { describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	aliasesDefinedIn,
	aliasesVisibleIn,
	inlineTranslatorAliases,
	translatorAliases,
} from "./translator-aliases";

describe("translator alias definitions", () => {
	test("reads both alias forms that name a namespace", () => {
		const table = aliasesDefinedIn(`
			export type DevicesT = TFunction<"devices">;
			type BotsT = ReturnType<typeof useTranslation<"bots">>["t"];
		`);
		expect([...table]).toEqual([
			["DevicesT", "devices"],
			["BotsT", "bots"],
		]);
	});

	test("skips aliases without a namespace", () => {
		const table = aliasesDefinedIn(`
			type AnyT = ReturnType<typeof useTranslation>["t"];
			type TaskTranslate = FallbackTranslate;
			type Loose = TFunction;
		`);
		expect(table.size).toBe(0);
	});
});

describe("inlining aliases into parameter types", () => {
	const table = new Map([["FlowT", "flow"]]);

	test("rewrites annotated parameters and optional ones", () => {
		const code = "function a(t: FlowT, u?: FlowT) {}";
		expect(inlineTranslatorAliases(code, table)).toBe(
			'function a(t: TFunction<"flow">, u?: TFunction<"flow">) {}',
		);
	});

	test("leaves the definition and generic or indexed uses alone", () => {
		const code = [
			'type FlowT = TFunction<"flow">;',
			"const x: FlowT<string> = y;",
			'const z: FlowT["x"] = y;',
			"const label: FlowTitle = y;",
		].join("\n");
		expect(inlineTranslatorAliases(code, table)).toBe(code);
	});
});

describe("aliases imported from relative modules", () => {
	test("follows type imports and renames", () => {
		const dir = mkdtempSync(join(tmpdir(), "translator-aliases-"));
		try {
			writeFileSync(
				join(dir, "labels.ts"),
				'export type StoreT = ReturnType<typeof useTranslation<"store">>["t"];',
			);
			const code = `import { type StoreT as Labels, other } from "./labels";
				function label(t: Labels) {}`;
			const table = aliasesVisibleIn(code, join(dir, "use.ts"), (path) =>
				aliasesDefinedIn(readFileSync(path, "utf8")),
			);
			expect([...table]).toEqual([["Labels", "store"]]);
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	});

	test("the plugin leaves files without aliases untouched", () => {
		const plugin = translatorAliases();
		expect(plugin.onLoad("const t = useT();", "/nowhere/file.ts")).toBe(
			undefined,
		);
	});
});
