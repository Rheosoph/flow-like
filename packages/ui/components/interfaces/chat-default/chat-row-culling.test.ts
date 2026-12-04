import { describe, expect, test } from "bun:test";
import {
	cullDistantRows,
	liftCulledRows,
	liftNearRows,
} from "./chat-row-culling";

const VIEWPORT_TOP = 50;
const VIEWPORT_HEIGHT = 400;
const ROW_HEIGHT = 100;
const FAR = "data-fl-chat-row-far";

interface FakeRow {
	attributes: Set<string>;
	style: Map<string, string>;
	placeholder: boolean;
}

/** A transcript of equal rows laid out as a plain column, measured like the browser would. */
function transcript(count: number, placeholders: readonly number[] = []) {
	const rows: FakeRow[] = Array.from({ length: count }, (_, index) => ({
		attributes: new Set(["data-chat-message"]),
		style: new Map(),
		placeholder: placeholders.includes(index),
	}));
	const elements = rows.map((row, index) => ({
		hasAttribute: (name: string) => row.attributes.has(name),
		setAttribute: (name: string) => row.attributes.add(name),
		removeAttribute: (name: string) => row.attributes.delete(name),
		querySelector: () => (row.placeholder ? {} : null),
		style: {
			setProperty: (name: string, value: string) => row.style.set(name, value),
			removeProperty: (name: string) => row.style.delete(name),
		},
		getBoundingClientRect: () => {
			const top = VIEWPORT_TOP + index * ROW_HEIGHT - container.scrollTop;
			return { top, bottom: top + ROW_HEIGHT, height: ROW_HEIGHT };
		},
	}));
	const container = {
		scrollTop: 0,
		clientHeight: VIEWPORT_HEIGHT,
		getBoundingClientRect: () => ({
			top: VIEWPORT_TOP,
			bottom: VIEWPORT_TOP + VIEWPORT_HEIGHT,
		}),
		children: elements,
		querySelectorAll: () =>
			elements.filter((element) => element.hasAttribute(FAR)),
	};
	const far = () =>
		rows.flatMap((row, index) => (row.attributes.has(FAR) ? [index] : []));
	return { rows, container, el: container as unknown as HTMLElement, far };
}

const range = (from: number, to: number) =>
	Array.from({ length: to - from }, (_, index) => from + index);

describe("chat row culling", () => {
	test("rows more than two viewports away skip rendering at their measured height", () => {
		const chat = transcript(40);
		chat.container.scrollTop = 2000;
		cullDistantRows(chat.el);
		expect(chat.far()).toEqual([...range(0, 12), ...range(32, 40)]);
		expect(chat.rows[0].style.get("content-visibility")).toBe("auto");
		expect(chat.rows[0].style.get("contain-intrinsic-height")).toBe("100px");
		expect(chat.rows[20].style.size).toBe(0);
	});

	test("placeholders are never culled", () => {
		const chat = transcript(40, [0, 1, 39]);
		chat.container.scrollTop = 2000;
		cullDistantRows(chat.el);
		expect(chat.far()).toEqual([...range(2, 12), ...range(32, 39)]);
	});

	test("scrolling lifts the rows coming near and culls nothing new", () => {
		const chat = transcript(40);
		chat.container.scrollTop = 2000;
		cullDistantRows(chat.el);
		chat.container.scrollTop = 600;
		liftNearRows(chat.el);
		expect(chat.far()).toEqual(range(32, 40));
		expect(chat.rows[5].style.size).toBe(0);
	});

	test("a settled scroll culls what it left and lifts what it reached", () => {
		const chat = transcript(40);
		chat.container.scrollTop = 2000;
		cullDistantRows(chat.el);
		chat.container.scrollTop = 3600;
		cullDistantRows(chat.el);
		expect(chat.far()).toEqual(range(0, 28));
	});

	test("every row renders again after a width change", () => {
		const chat = transcript(40);
		chat.container.scrollTop = 2000;
		cullDistantRows(chat.el);
		liftCulledRows(chat.el);
		expect(chat.far()).toEqual([]);
		expect(chat.rows.every((row) => row.style.size === 0)).toBe(true);
	});

	test("a hidden transcript is left alone", () => {
		const chat = transcript(40);
		chat.container.clientHeight = 0;
		cullDistantRows(chat.el);
		expect(chat.far()).toEqual([]);
	});
});
