import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

/**
 * i18next-cli binds a helper's `t` parameter to a namespace only when the type is
 * written inline (`t: TFunction<"devices">`). Named aliases such as
 * `type DevicesT = TFunction<"devices">` are deliberately not followed, so every key
 * of such a helper lands in the default namespace while runtime reads the caller's.
 *
 * This plugin rewrites parameters typed with a project alias that names one namespace
 * into the inline form, in memory, before the extractor parses the file. Aliases
 * without a namespace (`ReturnType<typeof useTranslation>["t"]`, `FallbackTranslate`)
 * stay unresolved: give them one (`useTranslation<"bots">`) or prefix their keys.
 */

const ALIAS_DEFINITION =
	/(?:export\s+)?type\s+(\w+)\s*=\s*(?:TFunction<\s*["'](\w+)["']\s*>|ReturnType<\s*typeof\s+useTranslation<\s*["'](\w+)["']\s*>\s*>\s*\[\s*["']t["']\s*\])\s*;/g;
const RELATIVE_IMPORT =
	/import\s+(?:type\s+)?\{([^}]*)\}\s+from\s+["'](\.{1,2}\/[^"']+)["']/g;
const SOURCE_EXTENSIONS = [".ts", ".tsx", "/index.ts", "/index.tsx"];

export type AliasTable = Map<string, string>;

export function aliasesDefinedIn(code: string): AliasTable {
	const table: AliasTable = new Map();
	for (const match of code.matchAll(ALIAS_DEFINITION)) {
		const namespace = match[2] ?? match[3];
		if (namespace) table.set(match[1], namespace);
	}
	return table;
}

function resolveModule(
	fromFile: string,
	specifier: string,
): string | undefined {
	const base = resolve(dirname(fromFile), specifier);
	return SOURCE_EXTENSIONS.map((suffix) => base + suffix).find((candidate) =>
		existsSync(candidate),
	);
}

export function aliasesVisibleIn(
	code: string,
	filePath: string,
	readModule: (path: string) => AliasTable,
): AliasTable {
	const table = aliasesDefinedIn(code);
	for (const match of code.matchAll(RELATIVE_IMPORT)) {
		const modulePath = resolveModule(filePath, match[2]);
		if (!modulePath) continue;
		const exported = readModule(modulePath);
		if (exported.size === 0) continue;
		for (const specifier of match[1].split(",")) {
			const [imported, local] = specifier
				.replace(/^\s*type\s+/, "")
				.split(/\s+as\s+/)
				.map((part) => part.trim());
			const namespace = imported ? exported.get(imported) : undefined;
			if (namespace) table.set(local || imported, namespace);
		}
	}
	return table;
}

export function inlineTranslatorAliases(
	code: string,
	table: AliasTable,
): string {
	if (table.size === 0) return code;
	const names = [...table.keys()].join("|");
	const annotation = new RegExp(
		`(\\b\\w+\\??\\s*:\\s*)(${names})\\b(?!\\s*[=<.[])`,
		"g",
	);
	return code.replace(
		annotation,
		(_, head: string, name: string) => `${head}TFunction<"${table.get(name)}">`,
	);
}

export function translatorAliases() {
	const cache = new Map<string, AliasTable>();
	const readModule = (path: string): AliasTable => {
		let table = cache.get(path);
		if (!table) {
			table = aliasesDefinedIn(readFileSync(path, "utf8"));
			cache.set(path, table);
		}
		return table;
	};
	return {
		name: "translator-aliases",
		onLoad(code: string, filePath: string) {
			const table = aliasesVisibleIn(code, filePath, readModule);
			return table.size > 0 ? inlineTranslatorAliases(code, table) : undefined;
		},
	};
}
