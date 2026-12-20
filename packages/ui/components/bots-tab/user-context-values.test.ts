import { describe, expect, test } from "vitest";
import {
	accuracyCircle,
	countdownLabel,
	locationMapUrl,
	ringBounds,
	sharedLocation,
	timeOfDay,
} from "./user-context-values";

describe("shared user context values", () => {
	test("reads a device fix and a typed place, and rejects anything else", () => {
		expect(
			sharedLocation({
				latitude: 52.52,
				longitude: 13.41,
				accuracy_m: 1_500,
				precision: "approximate",
			}),
		).toEqual({
			kind: "point",
			latitude: 52.52,
			longitude: 13.41,
			accuracy: 1_500,
			precise: false,
		});
		expect(
			sharedLocation({ place: "  Hamburg ", precision: "approximate" }),
		).toEqual({ kind: "place", place: "Hamburg" });
		expect(sharedLocation({ latitude: 91, longitude: 0 })).toBeUndefined();
		expect(sharedLocation({ latitude: "52", longitude: 13 })).toBeUndefined();
		expect(sharedLocation({ place: " " })).toBeUndefined();
		expect(sharedLocation(null)).toBeUndefined();
	});

	test("a fix opens at a zoom that fits its accuracy", () => {
		const point = (accuracy: number) =>
			locationMapUrl({
				kind: "point",
				latitude: 52.52,
				longitude: 13.41,
				accuracy,
				precise: accuracy < 100,
			});
		expect(point(1_500)).toContain("#map=13/");
		expect(point(300)).toContain("#map=15/");
		expect(point(10)).toContain("#map=17/");
	});

	test("the accuracy circle is closed and spans its radius", () => {
		const circle = accuracyCircle(52.52, 13.41, 1_500);
		const ring = circle.coordinates[0];
		expect(ring).toHaveLength(65);
		expect(ring[0]).toEqual(ring[64]);
		const [[west, south], [east, north]] = ringBounds(circle);
		const metresPerDegree = 111_195;
		expect((north - south) * metresPerDegree).toBeCloseTo(3_000, -1);
		expect(
			(east - west) * metresPerDegree * Math.cos((52.52 * Math.PI) / 180),
		).toBeCloseTo(3_000, -1);
	});

	test("an unknown time zone yields no time instead of throwing", () => {
		expect(timeOfDay(0, "en", "Nowhere/Invalid")).toBeUndefined();
		expect(timeOfDay(0, "en", "UTC")).toMatch(/12:00|00:00/);
	});

	test("the countdown never goes below zero", () => {
		expect(countdownLabel(65_000, 0)).toBe("1:05");
		expect(countdownLabel(0, 5_000)).toBe("0:00");
	});
});
