import { afterAll, afterEach, describe, expect, test } from "bun:test";
import { useState } from "react";
import { IAppType } from "../../lib/schema/app/app";
import {
	byRole,
	click,
	installDom,
	keyDown,
	queryByRole,
} from "../settings/devices/testing/dom-harness";

const dom = installDom();
const { AppTypeSelect } = await import("./app-type-select");

afterEach(dom.cleanup);
afterAll(dom.restore);

function TypeField({
	initialValue,
	changes,
}: {
	initialValue: IAppType | null;
	changes: (IAppType | null)[];
}) {
	const [value, setValue] = useState(initialValue);
	return (
		<AppTypeSelect
			value={value}
			onValueChange={(next) => {
				changes.push(next);
				setValue(next);
			}}
		/>
	);
}

const NEW_TYPES = [
	{
		type: IAppType.Automation,
		label: "Automation",
		icon: "lucide-workflow",
		description:
			"Runs a process on a schedule, on demand, or when an event occurs.",
	},
	{
		type: IAppType.ApiService,
		label: "API & Service",
		icon: "lucide-server-cog",
		description:
			"Exposes endpoints or tools for other apps and agents to call.",
	},
	{
		type: IAppType.KnowledgeBase,
		label: "Knowledge Base",
		icon: "lucide-book-open-text",
		description: "Organizes documents and knowledge for search and retrieval.",
	},
	{
		type: IAppType.Learning,
		label: "Learning & Courses",
		icon: "lucide-graduation-cap",
		description:
			"Teaches a subject through lessons, practice, and assessments.",
	},
] as const;

describe("app type selection", () => {
	for (const { type, label, icon, description } of NEW_TYPES) {
		test(`selects ${label} with its icon and framed option`, async () => {
			const changes: (IAppType | null)[] = [];
			await dom.render(<TypeField initialValue={null} changes={changes} />);

			await click(byRole("combobox", "Unclassified"));
			const option = byRole("option", `${label}${description}`);
			const mark = option.querySelector<HTMLElement>(`[title="${label}"]`);
			expect(mark?.querySelector(`svg.${icon}`)).not.toBeNull();
			expect((mark?.firstElementChild as HTMLElement).style.clipPath).toMatch(
				/^polygon\(/,
			);
			expect(option.textContent).toContain(description);
			await click(option);

			expect(changes).toEqual([type]);
			const trigger = byRole("combobox", label);
			expect(trigger.textContent).toBe(label);
			expect(trigger.textContent).not.toContain(description);
			expect(trigger.querySelector(`svg.${icon}`)).not.toBeNull();
			expect(queryByRole("listbox")).toBeNull();
		});
	}

	test("shows a different frame for each new type", async () => {
		await dom.render(<TypeField initialValue={null} changes={[]} />);
		await click(byRole("combobox", "Unclassified"));
		const frames = NEW_TYPES.map(({ label, description }) => {
			const mark = byRole("option", `${label}${description}`).querySelector(
				`[title="${label}"]`,
			);
			return (mark?.firstElementChild as HTMLElement).style.clipPath;
		});
		expect(new Set(frames).size).toBe(NEW_TYPES.length);
	});

	test("clears a classification through Unclassified", async () => {
		const changes: (IAppType | null)[] = [];
		await dom.render(
			<TypeField initialValue={IAppType.Learning} changes={changes} />,
		);
		await click(byRole("combobox", "Learning & Courses"));
		await click(byRole("option", "Unclassified"));

		expect(changes).toEqual([null]);
		expect(byRole("combobox", "Unclassified").textContent).toBe("Unclassified");
	});

	test("renders an existing DataFocus value as Data App without rewriting it", async () => {
		const changes: (IAppType | null)[] = [];
		await dom.render(
			<TypeField initialValue={IAppType.DataFocus} changes={changes} />,
		);
		await click(byRole("combobox", "Data App"));
		const option = byRole(
			"option",
			"Data AppModels, curates, and serves structured datasets.",
		);
		expect(option.getAttribute("aria-selected")).toBe("true");
		await keyDown(option, "Escape");

		expect(changes).toEqual([]);
		expect(byRole("combobox", "Data App").textContent).toBe("Data App");
	});

	test("does not open or change a disabled classification", async () => {
		const changes: (IAppType | null)[] = [];
		await dom.render(
			<AppTypeSelect
				value={IAppType.DataFocus}
				disabled
				onValueChange={(value) => changes.push(value)}
			/>,
		);
		const trigger = byRole("combobox", "Data App");
		expect((trigger as HTMLButtonElement).disabled).toBe(true);
		await click(trigger);
		expect(queryByRole("listbox")).toBeNull();
		expect(changes).toEqual([]);
	});
});
