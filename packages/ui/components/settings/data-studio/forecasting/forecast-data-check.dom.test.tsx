// @vitest-environment happy-dom
import React, { act, type ComponentProps, type ReactElement } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiResponseError } from "../../../../lib/api-error";
import { type IBit, IBitTypes } from "../../../../lib/schema/bit/bit";
import type {
	ForecastResample,
	SavedStudioForecast,
	StudioForecastInspection,
	StudioForecastPayload,
	StudioForecastResult,
} from "../../../../state/backend-state/query-state";
import type { ForecastLibrary } from "./forecast-library";
import {
	ForecastWorkspace,
	type ForecastWorkspaceProps,
} from "./forecast-workspace";

type LibraryProps = ComponentProps<typeof ForecastLibrary>;
const fixture = vi.hoisted(() => ({
	query: {
		executeSql: vi.fn(),
		forecast: vi.fn(),
		inspectForecast: vi.fn(),
	},
	library: undefined as LibraryProps | undefined,
}));
vi.mock("../../../../state/backend-state", () => ({
	useBackend: () => ({ queryState: fixture.query }),
}));
vi.mock("./forecast-chart", () => ({ ForecastChart: () => null }));
vi.mock("./forecast-backtest-controls", () => ({
	ForecastBacktestControls: () => null,
}));
vi.mock("./forecast-library", () => ({
	ForecastLibrary: (props: LibraryProps) => {
		fixture.library = props;
		return null;
	},
}));
vi.mock("../../../ui/sql-editor", () => ({ SqlEditor: () => null }));
vi.mock("../../../ui/switch", () => ({ Switch: () => null }));
vi.mock("../../../ui/select", () => ({
	Select: ({
		value,
		onValueChange,
		disabled,
		children,
	}: {
		value: string;
		onValueChange: (value: string) => void;
		disabled?: boolean;
		children: React.ReactNode;
	}) => {
		const [trigger, content] = React.Children.toArray(
			children,
		) as ReactElement<{
			"aria-label"?: string;
			children?: React.ReactNode;
		}>[];
		return (
			<select
				aria-label={trigger.props["aria-label"]}
				value={value}
				disabled={disabled}
				onChange={(event) => onValueChange(event.target.value)}
			>
				{content.props.children}
			</select>
		);
	},
	SelectTrigger: () => null,
	SelectValue: () => null,
	SelectContent: () => null,
	SelectItem: (props: ComponentProps<"option">) => <option {...props} />,
}));

const model: IBit = {
	id: "model-a",
	type: IBitTypes.Forecasting,
	authors: [],
	created: "2025-01-01T00:00:00Z",
	updated: "2025-01-01T00:00:00Z",
	dependencies: [],
	dependency_tree_hash: "fixture-dependencies",
	hash: "fixture-model",
	hub: "https://hub.example",
	parameters: { model_type: "timestral" },
	meta: {
		en: {
			name: "Timestral",
			description: "Forecasting test fixture",
			created_at: { secs_since_epoch: 0, nanos_since_epoch: 0 },
			updated_at: { secs_since_epoch: 0, nanos_since_epoch: 0 },
			preview_media: [],
			tags: [],
		},
	},
};

const combine: ForecastResample = {
	every: 100,
	unit: "millisecond",
	aggregation: "sum",
	empty_intervals: "zero",
};
const irregular: StudioForecastInspection = {
	rows: 120,
	series: 1,
	points_min: 120,
	points_max: 120,
	step: null,
	findings: [
		{
			code: "irregular_spacing",
			severity: "error",
			message:
				"Rows are 3 to 41 milliseconds apart, so the spacing is not regular.",
			fixes: [
				{
					label:
						"Combine rows per 100 milliseconds (sum); empty intervals count as 0",
					mapping: { resample: combine },
				},
				{
					label: "Use a single series",
					mapping: { series_id: null },
				},
			],
		},
	],
	ready: false,
};
const ready: StudioForecastInspection = {
	rows: 120,
	series: 1,
	points_min: 103,
	points_max: 103,
	step: { every: 100, unit: "millisecond", label: "100 milliseconds" },
	first_ms: Date.UTC(2025, 0, 1),
	last_ms: Date.UTC(2025, 0, 1, 0, 0, 10),
	findings: [],
	ready: true,
};

let root: Root;
let container: HTMLDivElement;
function required<T>(value: T | null | undefined): T {
	if (value === null || value === undefined)
		throw new Error("Expected test value");
	return value;
}
function button(text: string) {
	const found = [...container.querySelectorAll("button")].findLast((item) =>
		item.textContent?.includes(text),
	);
	if (!found) throw new Error(`Missing button: ${text}`);
	return found;
}
async function click(text: string) {
	await act(async () => button(text).click());
}
async function settle() {
	await act(async () => {
		await vi.advanceTimersByTimeAsync(500);
	});
}
async function change(selector: string, value: string) {
	const element = required(
		container.querySelector<HTMLInputElement | HTMLSelectElement>(selector),
	);
	const prototype =
		element instanceof HTMLSelectElement
			? HTMLSelectElement.prototype
			: HTMLInputElement.prototype;
	await act(async () => {
		required(Object.getOwnPropertyDescriptor(prototype, "value")?.set).call(
			element,
			value,
		);
		element.dispatchEvent(
			new Event(element instanceof HTMLSelectElement ? "change" : "input", {
				bubbles: true,
			}),
		);
	});
}
const card = () => container.querySelector('section[aria-label="Data check"]');
const controls = () => container.querySelector('[aria-label="Combine rows"]');
const lastInspect = () =>
	required(fixture.query.inspectForecast.mock.calls.at(-1))[1];
async function mount(props: Partial<ForecastWorkspaceProps> = {}) {
	await act(async () =>
		root.render(
			<ForecastWorkspace
				appId="app-a"
				profileId="profile-a"
				projectTables={["history"]}
				userTables={[]}
				userScoped={false}
				onScopeChange={() => {}}
				models={[model]}
				canWrite
				{...props}
			/>,
		),
	);
}
async function openColumns() {
	await mount();
	await click("Next: Columns");
	await settle();
}
const emptyResult = {
	run_id: "run",
	model: {
		bit_id: "model-a",
		family: "timestral",
		repository: null,
		revision: null,
	},
	capabilities: {
		family: "timestral",
		max_context: 128,
		max_horizon: 64,
		native_horizon: 8,
		quantile_levels: [],
		joint_multivariate: true,
		past_covariates: true,
		known_covariates: true,
	},
	input_rows: 0,
	horizon: 2,
	quantile_levels: [],
	point_statistic: "median",
	history: [],
	forecasts: [],
	covariates: [],
	backtest: null,
} as unknown as StudioForecastResult;
const respondByResample = (
	withResample: StudioForecastInspection,
	without: StudioForecastInspection,
) =>
	fixture.query.inspectForecast.mockImplementation(
		async (_app: string, payload: StudioForecastPayload) =>
			payload.mapping.resample ? withResample : without,
	);

beforeEach(() => {
	vi.useFakeTimers();
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true, React });
	fixture.query.executeSql.mockReset().mockResolvedValue({
		columns: [
			{ name: "time", type_name: "Int64", position: 0 },
			{ name: "name", type_name: "Utf8", position: 1 },
			{ name: "sales", type_name: "Float32", position: 2 },
		],
		rows: [],
		row_count: 0,
		truncated: false,
	});
	fixture.query.forecast.mockReset().mockResolvedValue(emptyResult);
	fixture.query.inspectForecast.mockReset();
	fixture.library = undefined;
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.useRealTimers();
});

describe("forecast data check", () => {
	it("shows findings with fixes and applies the primary fix to the next check and run", async () => {
		respondByResample(ready, irregular);
		await openColumns();
		expect(card()?.textContent).toContain("not regular");
		expect(button("Combine rows per 100 milliseconds").className).toContain(
			"bg-primary",
		);
		expect(button("Use a single series")).toBeTruthy();
		expect(fixture.query.inspectForecast).toHaveBeenCalledTimes(1);
		expect(lastInspect().mapping.resample).toBeUndefined();

		await click("Combine rows per 100 milliseconds");
		await settle();
		expect(fixture.query.inspectForecast).toHaveBeenCalledTimes(2);
		expect(lastInspect().mapping.resample).toEqual(combine);
		expect(card()?.textContent).toContain(
			"103 points, one every 100 milliseconds",
		);
		expect(card()?.textContent).toContain("Ready to forecast.");

		await click("Next: Model");
		await click("Next: Review");
		expect(container.textContent).toContain(
			"Combined per 100 milliseconds (sum); empty intervals count as 0",
		);
		await click("Run forecast");
		expect(fixture.query.forecast.mock.calls[0]?.[1].mapping.resample).toEqual(
			combine,
		);
	});

	it("never shows the previous findings while a new mapping is being checked", async () => {
		respondByResample(ready, irregular);
		await openColumns();
		await click("Combine rows per 100 milliseconds");
		expect(card()?.textContent).toContain("Checking");
		expect(card()?.textContent).not.toContain("not regular");
		expect(card()?.textContent).not.toContain("Ready to forecast");
		await settle();
		expect(card()?.textContent).toContain("Ready to forecast");
	});

	it("blocks the run with the first error while the check says not ready", async () => {
		respondByResample(ready, irregular);
		await openColumns();
		await click("Next: Model");
		await click("Next: Review");
		expect(button("Run forecast").disabled).toBe(true);
		expect(container.textContent).toContain("not regular");
		await click("Back");
		await click("Back");
		await click("Combine rows per 100 milliseconds");
		await click("Next: Model");
		await click("Next: Review");
		await settle();
		expect(button("Run forecast").disabled).toBe(false);
	});

	it("does not block on a stale result while a new check is pending", async () => {
		respondByResample(ready, irregular);
		await openColumns();
		await click("Combine rows per 100 milliseconds");
		await click("Next: Model");
		await click("Next: Review");
		expect(button("Run forecast").disabled).toBe(false);
	});

	it("hides the card and does not block when the check is unavailable", async () => {
		fixture.query.inspectForecast.mockRejectedValue(new Error("404"));
		await openColumns();
		expect(fixture.query.inspectForecast).toHaveBeenCalled();
		expect(card()).toBeNull();
		await click("Next: Model");
		await click("Next: Review");
		expect(button("Run forecast").disabled).toBe(false);
		await click("Run forecast");
		expect(fixture.query.forecast).toHaveBeenCalledTimes(1);
	});

	it("shows quiet notes for info findings next to the ready line", async () => {
		fixture.query.inspectForecast.mockResolvedValue({
			...ready,
			findings: [
				{
					code: "calendar_spacing",
					severity: "info",
					message:
						"Rows are one month apart; months keep their calendar length.",
				},
			],
		});
		await openColumns();
		expect(card()?.textContent).toContain("Ready to forecast.");
		expect(card()?.textContent).toContain("one month apart");
	});

	it("shows the findings with fixes next to a run that failed with a bad request", async () => {
		const sparse: StudioForecastInspection = {
			...ready,
			findings: [
				{
					code: "sparse_intervals",
					severity: "warning",
					message: "40% of the 100 millisecond intervals are empty.",
					fixes: [
						{
							label: "Combine rows per 1 second (sum)",
							mapping: { resample: { ...combine, every: 1, unit: "second" } },
						},
					],
				},
			],
		};
		fixture.query.inspectForecast.mockResolvedValue(sparse);
		fixture.query.forecast.mockRejectedValue(
			new ApiResponseError({
				status: 400,
				code: "BAD_REQUEST",
				message: "Series 'series' contains duplicate timestamps",
			}),
		);
		await openColumns();
		await click("Next: Model");
		await click("Next: Review");
		await click("Run forecast");
		await settle();
		const alert = required(container.querySelector('[role="alert"]'));
		expect(alert.textContent).toContain("duplicate timestamps");
		expect(alert.textContent).toContain("40% of the 100 millisecond");
		await act(async () =>
			required(
				[...alert.querySelectorAll("button")].find((item) =>
					item.textContent?.includes("Combine rows per 1 second"),
				),
			).click(),
		);
		await settle();
		expect(lastInspect().mapping.resample).toMatchObject({
			every: 1,
			unit: "second",
		});
		expect(container.querySelector('[role="alert"]')).toBeNull();
	});

	it("does not offer run-error fixes for other failures", async () => {
		fixture.query.inspectForecast.mockResolvedValue({
			...ready,
			findings: [
				{
					code: "short_history",
					severity: "warning",
					message: "Short history",
				},
			],
		});
		fixture.query.forecast.mockRejectedValue(new Error("Model crashed"));
		await openColumns();
		await click("Next: Model");
		await click("Next: Review");
		await click("Run forecast");
		const alert = required(container.querySelector('[role="alert"]'));
		expect(alert.textContent).toContain("Model crashed");
		expect(alert.textContent).not.toContain("Short history");
	});

	it("edits and removes the combine rows settings", async () => {
		respondByResample(ready, irregular);
		await openColumns();
		await click("Combine rows per 100 milliseconds");
		await settle();
		expect(controls()).not.toBeNull();

		await change('select[aria-label="Combine with"]', "mean");
		await settle();
		expect(lastInspect().mapping.resample).toEqual({
			...combine,
			aggregation: "mean",
		});
		await change('select[aria-label="Empty intervals"]', "missing");
		await change("#forecast-resample-every", "250");
		await change('select[aria-label="Interval unit"]', "second");
		await settle();
		expect(lastInspect().mapping.resample).toEqual({
			every: 250,
			unit: "second",
			aggregation: "mean",
			empty_intervals: "missing",
		});

		await click("Remove");
		await settle();
		expect(lastInspect().mapping.resample).toBeUndefined();
		expect(controls()).toBeNull();
	});

	it("sends the interval override as milliseconds from every and unit", async () => {
		fixture.query.inspectForecast.mockResolvedValue(ready);
		await openColumns();
		await change('select[aria-label="Override unit"]', "minute");
		await change("#forecast-frequency", "5");
		await settle();
		expect(lastInspect().mapping.frequency_ms).toBe(300_000);
		expect(
			container.querySelector<HTMLInputElement>("#forecast-frequency")?.value,
		).toBe("5");
	});

	it("restores the combine settings of a saved forecast", async () => {
		fixture.query.inspectForecast.mockResolvedValue(ready);
		await mount();
		const saved: SavedStudioForecast = {
			id: "saved-a",
			app_id: "app-a",
			name: "Saved",
			created_at: "2025-01-11T00:00:00Z",
			created_by: "author",
			request: {
				model_bit_id: "model-a",
				sql: 'SELECT time, name, sales FROM "history"',
				mapping: {
					timestamp: "time",
					timestamp_format: "auto",
					targets: ["sales"],
					resample: { ...combine, origin_ms: 40 },
				},
				horizon: 2,
			},
			result: emptyResult,
		};
		await act(async () => required(fixture.library).onOpen(saved));
		await click("Edit setup");
		await click("Next: Columns");
		await settle();
		expect(
			container.querySelector<HTMLInputElement>("#forecast-resample-every")
				?.value,
		).toBe("100");
		expect(
			container.querySelector<HTMLSelectElement>(
				'select[aria-label="Combine with"]',
			)?.value,
		).toBe("sum");
		expect(lastInspect().mapping.resample).toEqual({
			...combine,
			origin_ms: 40,
		});
	});
});
