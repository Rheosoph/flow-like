import { describe, expect, test } from "bun:test";
import {
	MICRO_WIDGET_PARKED_ANSWERS as ANSWERS,
	MICRO_WIDGET_PARKED_FOLLOW_UP_MS as FOLLOW_UP,
	createMicroWidgetParking,
} from "./micro-widget-parking";

/** Long enough after parking that only what the host sent can open the window. */
const LATER = 10 * FOLLOW_UP;

describe("micro widget parking", () => {
	test("a page on screen admits every event", () => {
		const parking = createMicroWidgetParking(true, 0);
		for (let at = 0; at < 20; at++)
			expect(parking.admit(at * 60_000)).toBe(true);
	});

	test("a parked page admits events only shortly after it was parked", () => {
		const parking = createMicroWidgetParking(true, 0);
		parking.setActive(false, 1_000);
		expect(parking.admit(1_000 + FOLLOW_UP - 1)).toBe(true);
		expect(parking.admit(1_000 + FOLLOW_UP)).toBe(false);
		expect(parking.admit(1_000 + 30 * 60_000)).toBe(false);
	});

	test("parking again while parked keeps the first moment", () => {
		const parking = createMicroWidgetParking(true, 0);
		parking.setActive(false, 1_000);
		parking.setActive(false, 1_000 + FOLLOW_UP);
		expect(parking.admit(1_000 + FOLLOW_UP)).toBe(false);
	});

	test("a reloaded frame starting up and a finished upload open the window as often as they come", () => {
		for (const type of ["init", "file:result"] as const) {
			const parking = createMicroWidgetParking(false, 0);
			expect(parking.admit(LATER)).toBe(false);
			parking.posted(type, LATER);
			for (let event = 0; event < 3 * ANSWERS; event++)
				expect(parking.admit(LATER + FOLLOW_UP - 1)).toBe(true);
			expect(parking.admit(LATER + FOLLOW_UP)).toBe(false);
		}
	});

	test("a run's answer lets a few events through, then a polling widget goes quiet", () => {
		for (const type of ["query", "props:update"] as const) {
			const parking = createMicroWidgetParking(false, 0);
			let at = LATER;
			let admitted = 0;
			for (let poll = 0; poll < 100; poll++) {
				parking.posted(type, at);
				at += 2_000;
				if (parking.admit(at)) admitted += 1;
			}
			expect(admitted).toBe(ANSWERS);
		}
	});

	test("an answer's window closes after the follow-up time", () => {
		const parking = createMicroWidgetParking(false, 0);
		parking.posted("query", LATER);
		expect(parking.admit(LATER + FOLLOW_UP)).toBe(false);
		expect(parking.admit(LATER + FOLLOW_UP - 1)).toBe(true);
	});

	test("answers to the widget's own requests and host changes do not open it", () => {
		const parking = createMicroWidgetParking(false, 0);
		for (const type of [
			"storage:result",
			"resource:result",
			"microphone:result",
			"motion:state",
			"motion:sample",
			"location:result",
			"camera:result",
			"device:result",
			"device:state",
			"media:result",
			"media:state",
			"theme:change",
			"capabilities:update",
		] as const) {
			parking.posted(type, LATER);
		}
		expect(parking.admit(LATER)).toBe(false);
	});

	test("a page mounted parked gets the window from its mount", () => {
		const parking = createMicroWidgetParking(false, 500);
		expect(parking.admit(500 + FOLLOW_UP - 1)).toBe(true);
		expect(parking.admit(500 + FOLLOW_UP)).toBe(false);
	});

	test("shown again, it admits everything and the next parking starts afresh", () => {
		const parking = createMicroWidgetParking(true, 0);
		parking.setActive(false, 0);
		for (let event = 0; event < ANSWERS; event++) {
			parking.posted("query", LATER);
			expect(parking.admit(LATER)).toBe(true);
		}
		parking.posted("query", LATER);
		expect(parking.admit(LATER)).toBe(false);
		expect(parking.dropped()).toBe(true);
		expect(parking.dropped()).toBe(false);

		parking.setActive(true, 2 * LATER);
		expect(parking.admit(2 * LATER)).toBe(true);

		parking.setActive(false, 3 * LATER);
		expect(parking.admit(3 * LATER + FOLLOW_UP)).toBe(false);
		expect(parking.dropped()).toBe(true);
		parking.posted("query", 4 * LATER);
		expect(parking.admit(4 * LATER)).toBe(true);
	});
});
