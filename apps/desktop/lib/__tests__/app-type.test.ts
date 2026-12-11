import {
	appTypeMeta,
	detectAppType,
} from "@flow-like/flow-like-ui/lib/app-type";
import { IAppType } from "@flow-like/flow-like-ui/lib/schema/app/app";
import type { IBoardListing } from "@flow-like/flow-like-ui/lib/schema/flow/board-summary";
import type { IEvent } from "@flow-like/flow-like-ui/lib/schema/flow/event";
import { describe, expect, it } from "vitest";

function board(nodeCount: number): IBoardListing {
	return { id: "b", name: "Board", description: "", nodeCount };
}

function event(type: string, active = true): IEvent {
	return { id: `e-${type}`, event_type: type, active } as unknown as IEvent;
}

describe("detectAppType", () => {
	it("returns null for an empty project rather than guessing", () => {
		expect(detectAppType([], [], 0)).toBeNull();
		expect(detectAppType(undefined, undefined, 0)).toBeNull();
		expect(detectAppType([board(0)], [], 0)).toBeNull();
	});

	it.each(["simple_chat", "discord", "telegram"])(
		"does not infer agent autonomy from a %s trigger",
		(type) => {
			expect(detectAppType([board(3)], [event(type)], 0)).toBeNull();
		},
	);

	it("recognizes a form with its own pages", () => {
		expect(detectAppType([board(3)], [event("generic_form")], 2)).toBe(
			IAppType.Form,
		);
	});

	it("calls pages without a conversational trigger a Custom Interface", () => {
		expect(detectAppType([board(3)], [], 2)).toBe(IAppType.CustomInterface);
	});

	it.each(["cron", "geolocation", "daemon", "email"])(
		"suggests Automation for %s without assuming data processing",
		(type) => {
			expect(detectAppType([board(3)], [event(type)], 0)).toBe(
				IAppType.Automation,
			);
		},
	);

	it.each(["api", "rest", "mcp", "http"])(
		"suggests API & Service for a %s endpoint",
		(type) => {
			expect(detectAppType([board(3)], [event(type)], 0)).toBe(
				IAppType.ApiService,
			);
		},
	);

	it("allows multiple triggers that support the same purpose", () => {
		expect(detectAppType([board(3)], [event("rest"), event("mcp")], 0)).toBe(
			IAppType.ApiService,
		);
		expect(detectAppType([board(3)], [event("cron"), event("email")], 0)).toBe(
			IAppType.Automation,
		);
	});

	it.each([
		[["cron", "rest"], 0],
		[["cron", "generic_form"], 0],
		[["simple_chat", "generic_form"], 1],
		[["simple_chat", "cron"], 0],
		[["cron"], 2],
	] as const)(
		"leaves mixed app purposes to the owner (%j, %i pages)",
		(types, pages) => {
			expect(
				detectAppType(
					[board(3)],
					types.map((type) => event(type)),
					pages,
				),
			).toBeNull();
		},
	);

	it("ignores paused triggers when classifying", () => {
		// A paused chat trigger does not obscure the app's active interface.
		expect(detectAppType([board(3)], [event("simple_chat", false)], 1)).toBe(
			IAppType.CustomInterface,
		);
		expect(
			detectAppType([board(3)], [event("cron", false), event("http")], 0),
		).toBe(IAppType.ApiService);
	});

	it("falls back to Data App when only tables exist", () => {
		expect(detectAppType([], [], 0, 4)).toBe(IAppType.DataFocus);
	});

	it("returns null when logic exists but nothing indicates a shape", () => {
		expect(detectAppType([board(5)], [event("quick_action")], 0)).toBeNull();
	});
});

describe("appTypeMeta", () => {
	it("falls back to Unclassified for null and unknown values", () => {
		expect(appTypeMeta(null).label).toBe("Unclassified");
		expect(appTypeMeta(undefined).label).toBe("Unclassified");
		expect(appTypeMeta("Nonsense" as IAppType).label).toBe("Unclassified");
	});

	it("gives every type a distinct silhouette", () => {
		const shapes = Object.values(IAppType).map((type) =>
			JSON.stringify(appTypeMeta(type).shape),
		);
		expect(new Set(shapes).size).toBe(shapes.length);
	});

	it("keeps the unclassified silhouette distinct from every real type", () => {
		const unclassified = JSON.stringify(appTypeMeta(null).shape);
		for (const type of Object.values(IAppType)) {
			expect(JSON.stringify(appTypeMeta(type).shape)).not.toBe(unclassified);
		}
	});
});
