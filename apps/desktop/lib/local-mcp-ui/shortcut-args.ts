import type { IProfileShortcut } from "@flow-like/flow-like-ui";

type Args = Readonly<Record<string, unknown>>;

const MAX_LABEL = 100;
const MAX_PATH = 2048;
const MAX_ICON = 2048;
const MAX_ID = 128;

export type ShortcutRequest =
	| { readonly action: "list" }
	| {
			readonly action: "add";
			readonly label: string;
			readonly path: string;
			readonly appId?: string;
			readonly icon?: string;
	  }
	| {
			readonly action: "update";
			readonly shortcutId: string;
			readonly label?: string;
			readonly path?: string;
			readonly appId?: string | null;
			readonly icon?: string | null;
	  }
	| { readonly action: "remove"; readonly shortcutId: string }
	| { readonly action: "reorder"; readonly order: readonly string[] };

function text(args: Args, key: string, max: number): string | undefined {
	const value = args[key];
	if (value === undefined) return undefined;
	if (typeof value !== "string") throw new Error(`${key} must be a string.`);
	const trimmed = value.trim();
	if (trimmed.length === 0 || trimmed.length > max)
		throw new Error(`${key} must be 1 to ${max} characters.`);
	return trimmed;
}

function required(value: string | undefined, key: string): string {
	if (value === undefined) throw new Error(`${key} is required.`);
	return value;
}

function nullableText(
	args: Args,
	key: string,
	max: number,
): string | null | undefined {
	return args[key] === null ? null : text(args, key, max);
}

export function shortcutPath(path: string): string {
	if (!path.startsWith("/") || path.startsWith("//"))
		throw new Error(
			"path must be an in-app route starting with a single '/', for example /library/config?id=<app_id>.",
		);
	if (
		[...path].some((char) => char === "\\" || char < " " || char === "\u007f")
	)
		throw new Error("path must not contain control characters or backslashes.");
	return path;
}

function optionalPath(args: Args): string | undefined {
	const path = text(args, "path", MAX_PATH);
	return path === undefined ? undefined : shortcutPath(path);
}

function shortcutId(args: Args): string {
	return required(text(args, "shortcut_id", MAX_ID), "shortcut_id");
}

function reorderIds(args: Args): readonly string[] {
	const order = args.shortcut_ids;
	if (
		!Array.isArray(order) ||
		order.length === 0 ||
		!order.every((id) => typeof id === "string")
	)
		throw new Error("shortcut_ids must be a non-empty array of shortcut ids.");
	if (new Set(order).size !== order.length)
		throw new Error("shortcut_ids must not repeat a shortcut id.");
	return order;
}

export function parseShortcutRequest(args: Args): ShortcutRequest {
	switch (args.action) {
		case "list":
			return { action: "list" };
		case "add":
			return {
				action: "add",
				label: required(text(args, "label", MAX_LABEL), "label"),
				path: shortcutPath(required(text(args, "path", MAX_PATH), "path")),
				appId: text(args, "app_id", MAX_ID),
				icon: text(args, "icon", MAX_ICON),
			};
		case "update": {
			const request = {
				action: "update" as const,
				shortcutId: shortcutId(args),
				label: text(args, "label", MAX_LABEL),
				path: optionalPath(args),
				appId: nullableText(args, "app_id", MAX_ID),
				icon: nullableText(args, "icon", MAX_ICON),
			};
			if (
				request.label === undefined &&
				request.path === undefined &&
				request.appId === undefined &&
				request.icon === undefined
			)
				throw new Error(
					"Nothing to update. Pass at least one of: label, path, app_id, icon.",
				);
			return request;
		}
		case "remove":
			return { action: "remove", shortcutId: shortcutId(args) };
		case "reorder":
			return { action: "reorder", order: reorderIds(args) };
		default:
			throw new Error(
				"action must be one of: list, add, update, remove, reorder.",
			);
	}
}

export function sortedShortcuts(
	shortcuts: readonly IProfileShortcut[],
): IProfileShortcut[] {
	return [...shortcuts].sort((a, b) => a.order - b.order);
}

function renumbered(
	shortcuts: readonly IProfileShortcut[],
): IProfileShortcut[] {
	return shortcuts.map((shortcut, order) => ({ ...shortcut, order }));
}

function existing(
	shortcuts: readonly IProfileShortcut[],
	id: string,
): IProfileShortcut {
	const found = shortcuts.find((shortcut) => shortcut.id === id);
	if (!found)
		throw new Error(`No shortcut with id '${id}'; use list_shortcuts.`);
	return found;
}

export interface ShortcutContext {
	readonly profileId: string;
	readonly newId: () => string;
	readonly now: () => string;
}

export function applyShortcutRequest(
	current: readonly IProfileShortcut[],
	request: Exclude<ShortcutRequest, { action: "list" }>,
	context: ShortcutContext,
): IProfileShortcut[] {
	const shortcuts = sortedShortcuts(current);
	switch (request.action) {
		case "add":
			return renumbered([
				...shortcuts,
				{
					id: context.newId(),
					profileId: context.profileId,
					label: request.label,
					path: request.path,
					appId: request.appId,
					icon: request.icon,
					order: shortcuts.length,
					createdAt: context.now(),
				},
			]);
		case "update": {
			existing(shortcuts, request.shortcutId);
			return shortcuts.map((shortcut) =>
				shortcut.id === request.shortcutId
					? {
							...shortcut,
							label: request.label ?? shortcut.label,
							path: request.path ?? shortcut.path,
							appId:
								request.appId === undefined
									? shortcut.appId
									: (request.appId ?? undefined),
							icon:
								request.icon === undefined
									? shortcut.icon
									: (request.icon ?? undefined),
						}
					: shortcut,
			);
		}
		case "remove":
			existing(shortcuts, request.shortcutId);
			return renumbered(
				shortcuts.filter((shortcut) => shortcut.id !== request.shortcutId),
			);
		case "reorder": {
			const known = new Set(shortcuts.map((shortcut) => shortcut.id));
			if (
				request.order.length !== shortcuts.length ||
				!request.order.every((id) => known.has(id))
			)
				throw new Error(
					"shortcut_ids must list every existing shortcut id exactly once; use list_shortcuts.",
				);
			return renumbered(request.order.map((id) => existing(shortcuts, id)));
		}
	}
}
