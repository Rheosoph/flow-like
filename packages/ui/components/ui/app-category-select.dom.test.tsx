import { afterAll, afterEach, describe, expect, test } from "bun:test";
import { useState } from "react";
import { IAppCategory } from "../../lib/schema/app/app-search-query";
import {
	allByRole,
	byRole,
	click,
	installDom,
	keyDown,
	queryByRole,
	typeInto,
} from "../settings/devices/testing/dom-harness";

const dom = installDom();
const { AppCategorySelect } = await import("./app-category-select");

afterEach(dom.cleanup);
afterAll(dom.restore);

function CategoryField({
	initialValue,
	changes,
	allowNone = false,
}: {
	initialValue: IAppCategory | null;
	changes: (IAppCategory | null)[];
	allowNone?: boolean;
}) {
	const [value, setValue] = useState(initialValue);
	return (
		<AppCategorySelect
			label={allowNone ? "Secondary category" : "Primary category"}
			value={value}
			allowNone={allowNone}
			onValueChange={(next) => {
				changes.push(next);
				setValue(next);
			}}
		/>
	);
}

describe("app category selection", () => {
	test("finds Learning & University by university and saves its stable value", async () => {
		const changes: (IAppCategory | null)[] = [];
		await dom.render(
			<CategoryField initialValue={IAppCategory.Other} changes={changes} />,
		);

		await click(byRole("button", "Primary category: Other"));
		await typeInto(byRole("combobox", "Search categories..."), "university");
		expect(allByRole("option").map((option) => option.textContent)).toEqual([
			"Learning & University",
		]);
		await click(byRole("option", "Learning & University"));

		expect(changes).toEqual([IAppCategory.LearningUniversity]);
		expect(
			byRole("button", "Primary category: Learning & University").getAttribute(
				"aria-expanded",
			),
		).toBe("false");
		expect(queryByRole("combobox", "Search categories...")).toBeNull();
	});

	test("keeps an existing Education category when the picker is dismissed", async () => {
		const changes: (IAppCategory | null)[] = [];
		await dom.render(
			<CategoryField initialValue={IAppCategory.Education} changes={changes} />,
		);

		await click(byRole("button", "Primary category: Education"));
		expect(byRole("option", "Education")).toBeDefined();
		expect(queryByRole("option", "None")).toBeNull();
		await keyDown(byRole("combobox", "Search categories..."), "Escape");

		expect(changes).toEqual([]);
		expect(
			byRole("button", "Primary category: Education").getAttribute(
				"aria-expanded",
			),
		).toBe("false");
	});

	test("clears an optional secondary category", async () => {
		const changes: (IAppCategory | null)[] = [];
		await dom.render(
			<CategoryField
				initialValue={IAppCategory.LearningUniversity}
				changes={changes}
				allowNone
			/>,
		);

		await click(byRole("button", "Secondary category: Learning & University"));
		await click(byRole("option", "None"));

		expect(changes).toEqual([null]);
		expect(byRole("button", "Secondary category: None")).toBeDefined();
		expect(queryByRole("combobox", "Search categories...")).toBeNull();
	});

	test("blocks changes when disabled, including after the picker is opened", async () => {
		const changes: (IAppCategory | null)[] = [];
		const field = (disabled: boolean) => (
			<AppCategorySelect
				label="Primary category"
				value={IAppCategory.Business}
				disabled={disabled}
				onValueChange={(value) => changes.push(value)}
			/>
		);
		const rendered = await dom.render(field(true));
		const trigger = byRole("button", "Primary category: Business");
		expect((trigger as HTMLButtonElement).disabled).toBe(true);
		await click(trigger);
		expect(queryByRole("combobox", "Search categories...")).toBeNull();

		await rendered.rerender(field(false));
		await click(byRole("button", "Primary category: Business"));
		await rendered.rerender(field(true));
		await click(byRole("option", "Learning & University"));
		expect(changes).toEqual([]);
		expect(byRole("button", "Primary category: Business")).toBeDefined();
	});
});
