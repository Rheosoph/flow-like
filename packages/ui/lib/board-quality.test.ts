import { describe, expect, test } from "bun:test";
import type { IAssessmentFinding, IBoardAssessment } from "./board-assessment";
import {
	COMPLEXITY_LIMITS,
	type IQualityFinding,
	type QualityTranslate,
	analyzeBoardQuality,
	combineQualityMarks,
	describeQualityFinding,
	governanceQuality,
	governanceSeverity,
	looksLikeSecretName,
	matchSecretValue,
} from "./board-quality";
import {
	type IBoard,
	type ILayer,
	ILayerType,
	ILogLevel,
	type INode,
	type IPin,
	IPinType,
	IValueType,
	type IVariable,
	IVariableType,
} from "./schema/flow/board";
import { convertJsonToUint8Array } from "./uint8";

interface PinSpec {
	id: string;
	name: string;
	type?: IVariableType;
	direction: IPinType;
	value?: unknown;
	sensitive?: boolean;
}

function pin(spec: PinSpec): IPin {
	return {
		id: spec.id,
		name: spec.name,
		friendly_name: spec.name,
		description: "",
		pin_type: spec.direction,
		data_type: spec.type ?? IVariableType.String,
		value_type: IValueType.Normal,
		default_value:
			spec.value === undefined ? null : convertJsonToUint8Array(spec.value),
		depends_on: [],
		connected_to: [],
		index: 0,
		options: spec.sensitive ? { sensitive: true } : null,
		schema: null,
	};
}

const execIn = (id: string): PinSpec => ({
	id,
	name: "exec_in",
	type: IVariableType.Execution,
	direction: IPinType.Input,
});
const execOut = (id: string, name = "exec_out"): PinSpec => ({
	id,
	name,
	type: IVariableType.Execution,
	direction: IPinType.Output,
});

function node(
	id: string,
	pins: PinSpec[],
	overrides: Partial<INode> = {},
): INode {
	return {
		id,
		name: overrides.name ?? "some_node",
		friendly_name: overrides.friendly_name ?? id,
		description: "",
		category: "test",
		pins: Object.fromEntries(pins.map((spec) => [spec.id, pin(spec)])),
		...overrides,
	} as INode;
}

function layer(
	id: string,
	type: ILayerType,
	pins: PinSpec[],
	overrides: Partial<ILayer> = {},
): ILayer {
	return {
		id,
		name: overrides.name ?? id,
		type,
		coordinates: [0, 0, 0],
		nodes: {},
		pins: Object.fromEntries(pins.map((spec) => [spec.id, pin(spec)])),
		variables: {},
		comments: {},
		parent_id: null,
		...overrides,
	} as ILayer;
}

function board(
	nodes: INode[],
	layers: ILayer[] = [],
	variables: IVariable[] = [],
): IBoard {
	return {
		id: "board",
		name: "Board",
		description: "",
		nodes: Object.fromEntries(nodes.map((entry) => [entry.id, entry])),
		layers: Object.fromEntries(layers.map((entry) => [entry.id, entry])),
		variables: Object.fromEntries(variables.map((entry) => [entry.id, entry])),
		comments: {},
		refs: {},
		version: [0, 0, 1],
		viewport: [0, 0, 1],
		page_ids: [],
	} as unknown as IBoard;
}

/** Wires `from` → `to` on both ends, the way the backend stores an edge. */
function connect(
	owners: Array<INode | ILayer>,
	from: string,
	to: string,
): void {
	const find = (id: string): IPin => {
		for (const owner of owners) {
			const found = owner.pins[id];
			if (found) return found;
		}
		throw new Error(`no pin ${id}`);
	};
	find(from).connected_to.push(to);
	find(to).depends_on.push(from);
}

function ofRule(report: { findings: IQualityFinding[] }, rule: string) {
	return report.findings.filter((finding) => finding.rule === rule);
}

function startNode(id: string, out = `${id}.out`): INode {
	return node(id, [execOut(out)], { name: "events_simple", start: true });
}

describe("dead code", () => {
	test("reports impure nodes no entry point reaches and leaves reached ones alone", () => {
		const start = startNode("start");
		const reached = node("reached", [
			execIn("reached.in"),
			execOut("reached.out"),
		]);
		const orphan = node("orphan", [execIn("orphan.in"), execOut("orphan.out")]);
		connect([start, reached], "start.out", "reached.in");

		const findings = ofRule(
			analyzeBoardQuality(board([start, reached, orphan])),
			"dead-code",
		);
		expect(findings.map((finding) => finding.target.id)).toEqual(["orphan"]);
		expect(findings[0].severity).toBe("warning");
	});

	test("reports only the tail of an unused pure chain", () => {
		const producer = node("producer", [
			{ id: "producer.out", name: "value", direction: IPinType.Output },
		]);
		const tail = node("tail", [
			{ id: "tail.in", name: "value", direction: IPinType.Input },
			{ id: "tail.out", name: "value", direction: IPinType.Output },
		]);
		connect([producer, tail], "producer.out", "tail.in");

		const findings = ofRule(
			analyzeBoardQuality(board([producer, tail])),
			"dead-code",
		);
		expect(findings.map((finding) => finding.target.id)).toEqual(["tail"]);
		expect(findings[0].detail.kind).toBe("unused-result");
	});

	test("a pure node read by a reachable node is live", () => {
		const start = startNode("start");
		const sink = node("sink", [
			execIn("sink.in"),
			{ id: "sink.value", name: "value", direction: IPinType.Input },
		]);
		const producer = node("producer", [
			{ id: "producer.out", name: "value", direction: IPinType.Output },
		]);
		connect([start, sink, producer], "start.out", "sink.in");
		connect([start, sink, producer], "producer.out", "sink.value");

		expect(
			ofRule(analyzeBoardQuality(board([start, sink, producer])), "dead-code"),
		).toHaveLength(0);
	});

	test("execution relays through a collapsed layer boundary", () => {
		const collapsed = layer("collapsed", ILayerType.Collapsed, [
			execIn("collapsed.in"),
		]);
		const start = startNode("start");
		const inner = node("inner", [execIn("inner.in")], { layer: "collapsed" });
		connect([start, collapsed, inner], "start.out", "collapsed.in");
		connect([start, collapsed, inner], "collapsed.in", "inner.in");

		expect(
			ofRule(
				analyzeBoardQuality(board([start, inner], [collapsed])),
				"dead-code",
			),
		).toHaveLength(0);
	});

	test("reports a function nothing calls", () => {
		const fn = layer("fn", ILayerType.Function, [execIn("fn.in")], {
			name: "Helper",
		});
		const body = node("body", [execIn("body.in")], { layer: "fn" });
		connect([fn, body], "fn.in", "body.in");

		const findings = ofRule(
			analyzeBoardQuality(board([body], [fn])),
			"dead-code",
		);
		expect(findings).toHaveLength(1);
		expect(findings[0].target).toMatchObject({ kind: "layer", id: "fn" });
		expect(findings[0].detail.kind).toBe("uncalled-function");
	});
});

describe("missing input", () => {
	test("flags a live node input with neither a connection nor a default", () => {
		const start = startNode("start");
		const sink = node("sink", [
			execIn("sink.in"),
			{ id: "sink.url", name: "url", direction: IPinType.Input },
			{
				id: "sink.method",
				name: "method",
				direction: IPinType.Input,
				value: "GET",
			},
		]);
		connect([start, sink], "start.out", "sink.in");

		const findings = ofRule(
			analyzeBoardQuality(board([start, sink])),
			"missing-input",
		);
		expect(findings).toHaveLength(1);
		expect(findings[0].detail).toEqual({ kind: "missing-input", pin: "url" });
	});

	test("a function parameter satisfies an input inside the function", () => {
		const fn = layer("fn", ILayerType.Function, [
			execIn("fn.in"),
			{ id: "fn.param", name: "param", direction: IPinType.Input },
		]);
		const body = node(
			"body",
			[
				execIn("body.in"),
				{ id: "body.value", name: "value", direction: IPinType.Input },
			],
			{ layer: "fn" },
		);
		connect([fn, body], "fn.in", "body.in");
		connect([fn, body], "fn.param", "body.value");

		expect(
			ofRule(analyzeBoardQuality(board([body], [fn])), "missing-input"),
		).toHaveLength(0);
	});

	test("dead nodes are not double-reported", () => {
		const orphan = node("orphan", [
			execIn("orphan.in"),
			{ id: "orphan.url", name: "url", direction: IPinType.Input },
		]);
		expect(
			ofRule(analyzeBoardQuality(board([orphan])), "missing-input"),
		).toHaveLength(0);
	});
});

describe("function without return", () => {
	test("reports an unwired entry and unassigned output on a called empty function", () => {
		const fn = layer("fn", ILayerType.Function, [
			execIn("fn.in"),
			execOut("fn.out"),
			{ id: "fn.result", name: "result", direction: IPinType.Output },
		]);
		const call = node(
			"call",
			[
				{
					id: "call.function",
					name: "function_layer_id",
					direction: IPinType.Input,
					value: fn.id,
				},
			],
			{ name: "control_call_function" },
		);
		const findings = ofRule(
			analyzeBoardQuality(board([call], [fn])),
			"no-return",
		);
		expect(findings.map((finding) => finding.detail.kind)).toEqual([
			"entry-unwired",
			"output-unassigned",
		]);
		expect(findings[0].severity).toBe("error");
	});

	test.each(["absent", "stale"] as const)(
		"keeps empty-function errors for a dynamic call with a default that is %s",
		(defaultKind) => {
			const fn = layer("fn", ILayerType.Function, [execIn("fn.in")]);
			const source = node("source", [
				{
					id: "source.out",
					name: "value",
					direction: IPinType.Output,
					value: fn.id,
				},
			]);
			const call = node(
				"call",
				[
					{
						id: "call.function",
						name: "function_layer_id",
						direction: IPinType.Input,
						value: defaultKind === "stale" ? "another-function" : undefined,
					},
				],
				{ name: "control_call_function" },
			);
			connect([source, call], "source.out", "call.function");

			expect(
				ofRule(analyzeBoardQuality(board([source, call], [fn])), "no-return"),
			).toMatchObject([
				{
					severity: "error",
					target: { id: fn.id },
					detail: { kind: "entry-unwired" },
				},
			]);
		},
	);

	test("unused shells do not inflate the error and warning count on a large board", () => {
		const shells = Array.from({ length: 150 }, (_, index) =>
			layer(`shell${index}`, ILayerType.Function, [
				execIn(`shell${index}.in`),
				execOut(`shell${index}.out`),
				{
					id: `shell${index}.result`,
					name: "result",
					direction: IPinType.Output,
				},
			]),
		);
		const start = startNode("start");
		const sink = node("sink", [
			execIn("sink.in"),
			{ id: "sink.url", name: "url", direction: IPinType.Input },
		]);
		connect([start, sink], "start.out", "sink.in");
		const report = analyzeBoardQuality(board([start, sink], shells));

		expect(report.counts).toEqual({ error: 0, warning: 1, info: 150 });
		expect(ofRule(report, "no-return")).toHaveLength(0);
		expect(ofRule(report, "missing-input")[0].target.id).toBe("sink");
		expect(report.marks.shell0.severity).toBe("info");
	});

	test("empty child groups do not turn an unused shell into a broken function", () => {
		const fn = layer("fn", ILayerType.Function, [execIn("fn.in")]);
		const group = layer("group", ILayerType.Collapsed, [], {
			parent_id: fn.id,
		});
		const report = analyzeBoardQuality(board([], [fn, group]));

		expect(report.counts).toEqual({ error: 0, warning: 0, info: 1 });
		expect(ofRule(report, "no-return")).toHaveLength(0);
	});

	test.each(["direct", "nested", "inline"] as const)(
		"keeps unwired-entry errors for an unused function with %s body storage",
		(placement) => {
			const fn = layer("fn", ILayerType.Function, [execIn("fn.in")]);
			const group = layer("group", ILayerType.Collapsed, [], {
				parent_id: fn.id,
			});
			const body = node("body", [execIn("body.in")], {
				layer: placement === "nested" ? group.id : fn.id,
			});
			if (placement === "inline") fn.nodes[body.id] = body;
			const report = analyzeBoardQuality(
				board(placement === "inline" ? [] : [body], [fn, group]),
			);

			expect(ofRule(report, "no-return")).toMatchObject([
				{
					severity: "error",
					target: { id: fn.id },
					detail: { kind: "entry-unwired" },
				},
			]);
		},
	);

	test("an unwired execution output does not prevent a function from returning", () => {
		const fn = layer("fn", ILayerType.Function, [
			execIn("fn.in"),
			execOut("fn.out"),
		]);
		const body = node("body", [execIn("body.in")], { layer: fn.id });
		connect([fn, body], "fn.in", "body.in");

		expect(
			ofRule(analyzeBoardQuality(board([body], [fn])), "no-return"),
		).toHaveLength(0);
	});

	test("an unused boundary-only function still reports an invalid execution entry", () => {
		const fn = layer("fn", ILayerType.Function, [
			execIn("fn.in"),
			execOut("fn.out"),
		]);
		connect([fn], "fn.in", "fn.out");

		expect(
			ofRule(analyzeBoardQuality(board([], [fn])), "no-return"),
		).toMatchObject([
			{
				severity: "error",
				target: { id: fn.id },
				detail: { kind: "entry-unwired" },
			},
		]);
	});

	test("a fully wired function is clean", () => {
		const fn = layer("fn", ILayerType.Function, [
			execIn("fn.in"),
			execOut("fn.out"),
			{ id: "fn.result", name: "result", direction: IPinType.Output },
		]);
		const body = node(
			"body",
			[
				execIn("body.in"),
				execOut("body.out"),
				{ id: "body.value", name: "value", direction: IPinType.Output },
			],
			{ layer: "fn" },
		);
		connect([fn, body], "fn.in", "body.in");
		connect([fn, body], "body.out", "fn.out");
		connect([fn, body], "body.value", "fn.result");

		expect(
			ofRule(analyzeBoardQuality(board([body], [fn])), "no-return"),
		).toHaveLength(0);
	});
});

describe("cycles", () => {
	test("an execution loop with no exit is an error, with a branch inside a warning", () => {
		const start = startNode("start");
		const a = node("a", [execIn("a.in"), execOut("a.out")]);
		const b = node("b", [execIn("b.in"), execOut("b.out")]);
		connect([start, a, b], "start.out", "a.in");
		connect([start, a, b], "a.out", "b.in");
		connect([start, a, b], "b.out", "a.in");

		const closed = ofRule(analyzeBoardQuality(board([start, a, b])), "cycle");
		expect(closed).toHaveLength(1);
		expect(closed[0].severity).toBe("error");
		expect(closed[0].detail).toMatchObject({ kind: "exec-cycle", exit: false });

		const branch = node("b", [execIn("b.in"), execOut("b.out")], {
			name: "control_branch",
		});
		connect([start, a, branch], "start.out", "a.in");
		connect([start, a, branch], "a.out", "b.in");
		connect([start, a, branch], "b.out", "a.in");
		const guarded = ofRule(
			analyzeBoardQuality(board([start, a, branch])),
			"cycle",
		);
		expect(guarded[0].severity).toBe("warning");
	});

	test("a structured loop body that does not wire back is not a cycle", () => {
		const start = startNode("start");
		const loop = node(
			"loop",
			[
				execIn("loop.in"),
				execOut("loop.body", "body"),
				execOut("loop.done", "done"),
			],
			{ name: "control_for_each" },
		);
		const body = node("body", [execIn("body.in")]);
		const after = node("after", [execIn("after.in")]);
		connect([start, loop, body, after], "start.out", "loop.in");
		connect([start, loop, body, after], "loop.body", "body.in");
		connect([start, loop, body, after], "loop.done", "after.in");

		expect(
			ofRule(analyzeBoardQuality(board([start, loop, body, after])), "cycle"),
		).toHaveLength(0);
	});

	test("circular data dependencies between pure nodes are errors", () => {
		const a = node("a", [
			{ id: "a.in", name: "in", direction: IPinType.Input },
			{ id: "a.out", name: "out", direction: IPinType.Output },
		]);
		const b = node("b", [
			{ id: "b.in", name: "in", direction: IPinType.Input },
			{ id: "b.out", name: "out", direction: IPinType.Output },
		]);
		connect([a, b], "a.out", "b.in");
		connect([a, b], "b.out", "a.in");

		const findings = ofRule(analyzeBoardQuality(board([a, b])), "cycle");
		expect(findings).toHaveLength(1);
		expect(findings[0].detail.kind).toBe("data-cycle");
	});

	test("a function calling itself is flagged as recursion", () => {
		const fn = layer("fn", ILayerType.Function, [execIn("fn.in")], {
			name: "Recurse",
		});
		const call = node(
			"call",
			[
				execIn("call.in"),
				{
					id: "call.fn",
					name: "function_layer_id",
					direction: IPinType.Input,
					value: "fn",
				},
			],
			{ name: "control_call_function", layer: "fn" },
		);
		connect([fn, call], "fn.in", "call.in");

		const findings = ofRule(analyzeBoardQuality(board([call], [fn])), "cycle");
		expect(findings.map((finding) => finding.detail.kind)).toEqual([
			"recursion",
		]);
	});
});

describe("hard-coded secrets", () => {
	test("a literal on a sensitive pin is an error", () => {
		const start = startNode("start");
		const llm = node("llm", [
			execIn("llm.in"),
			{
				id: "llm.key",
				name: "api_key",
				direction: IPinType.Input,
				value: "hunter2hunter2",
				sensitive: true,
			},
		]);
		connect([start, llm], "start.out", "llm.in");

		const findings = ofRule(
			analyzeBoardQuality(board([start, llm])),
			"hardcoded-secret",
		);
		expect(findings).toHaveLength(1);
		expect(findings[0].severity).toBe("error");
		expect(findings[0].detail).toMatchObject({
			kind: "sensitive-literal",
			connected: false,
		});
	});

	test("an empty sensitive default is fine", () => {
		const llm = node("llm", [
			{
				id: "llm.key",
				name: "api_key",
				direction: IPinType.Input,
				value: "",
				sensitive: true,
			},
		]);
		expect(
			ofRule(analyzeBoardQuality(board([llm])), "hardcoded-secret"),
		).toHaveLength(0);
	});

	test("recognizes token shapes anywhere in a literal", () => {
		const http = node("http", [
			{
				id: "http.header",
				name: "headers",
				direction: IPinType.Input,
				value: "Authorization: Bearer sk-abcdefghijklmnopqrstuvwxyz0123",
			},
		]);
		const findings = ofRule(
			analyzeBoardQuality(board([http])),
			"hardcoded-secret",
		);
		expect(findings[0].detail).toMatchObject({ kind: "secret-pattern" });
	});

	test("secret-looking names with a plausible literal warn, placeholders do not", () => {
		const real = node("real", [
			{
				id: "real.pw",
				name: "password",
				direction: IPinType.Input,
				value: "correcthorse",
			},
		]);
		const placeholder = node("placeholder", [
			{
				id: "ph.pw",
				name: "password",
				direction: IPinType.Input,
				value: "<your password>",
			},
		]);
		const counter = node("counter", [
			{
				id: "c.max",
				name: "max_tokens",
				direction: IPinType.Input,
				value: "4096tokens",
			},
		]);
		const findings = ofRule(
			analyzeBoardQuality(board([real, placeholder, counter])),
			"hardcoded-secret",
		);
		expect(findings.map((finding) => finding.target.id)).toEqual(["real"]);
		expect(findings[0].severity).toBe("warning");
	});

	test("a non-secret variable that looks like a credential is reported", () => {
		const variable = {
			id: "var",
			name: "openai_api_key",
			data_type: IVariableType.String,
			value_type: IValueType.Normal,
			default_value: convertJsonToUint8Array(
				"sk-abcdefghijklmnopqrstuvwxyz0123",
			),
			secret: false,
			editable: true,
			exposed: false,
		} as IVariable;
		const findings = ofRule(
			analyzeBoardQuality(board([], [], [variable])),
			"hardcoded-secret",
		);
		expect(findings).toHaveLength(1);
		expect(findings[0].target.kind).toBe("variable");
		expect(findings[0].severity).toBe("error");

		const marked = { ...variable, secret: true };
		expect(
			ofRule(analyzeBoardQuality(board([], [], [marked])), "hardcoded-secret"),
		).toHaveLength(0);
	});

	test("name and value heuristics", () => {
		expect(looksLikeSecretName("apiKey")).toBe(true);
		expect(looksLikeSecretName("client_secret")).toBe(true);
		expect(looksLikeSecretName("access_token")).toBe(true);
		expect(looksLikeSecretName("max_tokens")).toBe(false);
		expect(looksLikeSecretName("author")).toBe(false);
		expect(looksLikeSecretName("tokenizer")).toBe(false);
		expect(matchSecretValue("AKIAIOSFODNN7EXAMPLE")).toBe("aws");
		expect(matchSecretValue("ghp_abcdefghijklmnopqrstuvwxyz")).toBe("github");
		expect(matchSecretValue("postgres://admin:pw@db.internal/app")).toBe(
			"url-credentials",
		);
		expect(matchSecretValue("https://example.com/path")).toBeUndefined();
		expect(matchSecretValue("task-abcdefghijklmnopqrstuvwxyz")).toBeUndefined();
	});
});

function assessmentFinding(
	overrides: Partial<IAssessmentFinding>,
): IAssessmentFinding {
	return {
		rule: "personal_data_egress",
		dimension: "privacy",
		severity: "high",
		fingerprint: "fp",
		...overrides,
	};
}

function assessment(findings: IAssessmentFinding[]): IBoardAssessment {
	return {
		grade: "D",
		grades: {
			security: "A",
			privacy: "D",
			governance: "A",
			reliability: "A",
			performance: "A",
			cost: "A",
		},
		findings,
		counts: { blocking: 0, high: 0, medium: 0, low: 0, accepted: 0 },
		profile: {
			usesAi: false,
			externalModels: false,
			personalData: true,
			untrustedInput: false,
			actsAutonomously: false,
			effects: [],
		},
		knownNodes: 0,
		nodeCount: 0,
	};
}

const nodeRef = (nodeId: string) => ({
	nodeId,
	nodeName: "http_request",
	friendlyName: nodeId,
});

describe("governance findings", () => {
	test("the structural linter no longer reports insecure nodes", () => {
		const start = startNode("start");
		const wasm = node("wasm", [execIn("wasm.in")], {
			wasm: {
				package_id: "pkg",
				permissions: ["NetworkHttp"] as never,
			},
		});
		connect([start, wasm], "start.out", "wasm.in");
		const report = analyzeBoardQuality(board([start, wasm]));
		expect(report.findings).toHaveLength(0);
	});

	test("an open finding marks the node it sits on and every source node", () => {
		const sink = node("sink", []);
		const reader = node("reader", []);
		const finding = assessmentFinding({
			node: nodeRef("sink"),
			sources: [
				{ nodeId: "reader", source: { kind: "table", name: "customers" } },
			],
		});

		const quality = governanceQuality(
			board([sink, reader]),
			assessment([finding]),
		);

		expect(quality.counts).toEqual({ error: 1, warning: 0, info: 0 });
		expect(quality.marks.sink?.severity).toBe("error");
		expect(quality.marks.sink?.findings[0].detail).toEqual({
			kind: "governance",
			finding,
			role: "node",
		});
		expect(quality.marks.reader?.findings[0].detail).toMatchObject({
			role: "source",
		});
	});

	test("accepted findings and nodes deleted since the assessment are skipped", () => {
		const sink = node("sink", []);
		const quality = governanceQuality(
			board([sink]),
			assessment([
				assessmentFinding({
					fingerprint: "gone",
					node: nodeRef("deleted"),
				}),
				assessmentFinding({
					fingerprint: "accepted",
					node: nodeRef("sink"),
					accepted: "accepted_risk",
				}),
			]),
		);

		expect(quality.counts).toEqual({ error: 1, warning: 0, info: 0 });
		expect(Object.keys(quality.marks)).toHaveLength(0);
	});

	test("severities map onto the panel's three levels", () => {
		expect(governanceSeverity("blocking")).toBe("error");
		expect(governanceSeverity("high")).toBe("error");
		expect(governanceSeverity("medium")).toBe("warning");
		expect(governanceSeverity("low")).toBe("info");
	});

	test("a finding inside a collapsed layer is counted on its ancestors", () => {
		const outer = layer("outer", ILayerType.Collapsed, []);
		const inner = layer("inner", ILayerType.Collapsed, [], {
			parent_id: "outer",
		});
		const sink = node("sink", [], { layer: "inner" });
		const quality = governanceQuality(
			board([sink], [outer, inner]),
			assessment([
				assessmentFinding({ severity: "medium", node: nodeRef("sink") }),
			]),
		);

		expect(quality.marks.sink?.severity).toBe("warning");
		expect(quality.marks.inner?.nested).toBe(1);
		expect(quality.marks.outer?.nested).toBe(1);
	});

	test("lint and governance marks on one node add up", () => {
		const orphan = node("orphan", [execIn("orphan.in")]);
		const lint = analyzeBoardQuality(board([orphan])).marks;
		const governance = governanceQuality(
			board([orphan]),
			assessment([assessmentFinding({ node: nodeRef("orphan") })]),
		).marks;

		const combined = combineQualityMarks(lint, governance);
		expect(combined.orphan?.counts).toEqual({ error: 1, warning: 1, info: 0 });
		expect(combined.orphan?.severity).toBe("error");
		expect(combined.orphan?.findings).toHaveLength(2);
		expect(combineQualityMarks(lint, {})).toBe(lint);
		expect(combineQualityMarks({}, governance)).toBe(governance);
	});

	test("the description explains a node finding and names the role of a source", () => {
		const t = ((_key: string, fallback: string, options?: object) =>
			Object.entries(options ?? {}).reduce(
				(text, [name, value]) => text.replaceAll(`{{${name}}}`, String(value)),
				fallback,
			)) as unknown as QualityTranslate;
		const finding = assessmentFinding({
			rule: "oversight_missing",
			dimension: "governance",
			node: nodeRef("sink"),
		});
		const base = {
			id: "x",
			rule: "governance" as const,
			severity: "error" as const,
			target: {
				kind: "node" as const,
				id: "sink",
				name: "sink",
				layerId: null,
			},
		};

		expect(
			describeQualityFinding(
				{ ...base, detail: { kind: "governance", finding, role: "node" } },
				t,
			),
		).toStartWith("No human oversight: ");
		expect(
			describeQualityFinding(
				{ ...base, detail: { kind: "governance", finding, role: "source" } },
				t,
			),
		).toBe("No human oversight: data from this node is involved.");
	});
});

describe("complexity", () => {
	test("a long event chain over the limit is flagged on its entry node", () => {
		const start = startNode("start");
		const chain: INode[] = [start];
		let previous = "start.out";
		for (let index = 0; index < COMPLEXITY_LIMITS.nodes + 2; index += 1) {
			const step = node(`n${index}`, [
				execIn(`n${index}.in`),
				execOut(`n${index}.out`),
			]);
			connect([...chain, step], previous, `n${index}.in`);
			chain.push(step);
			previous = `n${index}.out`;
		}
		const findings = ofRule(analyzeBoardQuality(board(chain)), "complexity");
		expect(findings).toHaveLength(1);
		expect(findings[0].target.id).toBe("start");
		expect(findings[0].detail).toMatchObject({
			kind: "complex",
			depth: COMPLEXITY_LIMITS.nodes + 3,
		});
	});
});

describe("marks", () => {
	test("aggregates nested findings onto every ancestor layer", () => {
		const outer = layer("outer", ILayerType.Collapsed, []);
		const inner = layer("inner", ILayerType.Collapsed, [], {
			parent_id: "outer",
		});
		const orphan = node("orphan", [execIn("orphan.in")], { layer: "inner" });

		const report = analyzeBoardQuality(board([orphan], [outer, inner]));
		expect(report.marks.orphan?.counts.warning).toBe(1);
		expect(report.marks.inner?.nested).toBe(1);
		expect(report.marks.outer?.nested).toBe(1);
		expect(report.marks.outer?.findings).toHaveLength(0);
		expect(report.marks.outer?.severity).toBe("warning");
	});

	test("a clean board has no findings and no marks", () => {
		const start = startNode("start");
		const sink = node("sink", [execIn("sink.in")]);
		connect([start, sink], "start.out", "sink.in");
		const report = analyzeBoardQuality(board([start, sink]));
		expect(report.findings).toHaveLength(0);
		expect(Object.keys(report.marks)).toHaveLength(0);
	});
});

describe("payment readiness", () => {
	test("only payment requests carry the unverified admission warning", () => {
		const payment = node("pay", [], { name: "request_payment" });
		const report = analyzeBoardQuality(board([payment, node("other", [])]));
		const findings = ofRule(report, "payment-readiness");
		expect(findings).toHaveLength(1);
		expect(findings[0].target.id).toBe("pay");
		expect(findings[0].severity).toBe("warning");
		expect(findings[0].detail).toEqual({
			kind: "payment-readiness",
			simulation: false,
		});
	});

	test("a local simulation setting is informational, not an account-ready claim", () => {
		const payment = node(
			"pay",
			[
				{
					id: "simulation",
					name: "simulation",
					direction: IPinType.Input,
					value: "paid",
				},
			],
			{ name: "request_payment" },
		);
		const finding = ofRule(
			analyzeBoardQuality(board([payment])),
			"payment-readiness",
		)[0];
		expect(finding.severity).toBe("info");
		expect(finding.detail).toEqual({
			kind: "payment-readiness",
			simulation: true,
		});
	});
});

describe("log level", () => {
	const withLevel = (level: ILogLevel): IBoard => ({
		...board([]),
		log_level: level,
	});

	test("a Debug board gets one board-targeted hint and no mark", () => {
		const report = analyzeBoardQuality(withLevel(ILogLevel.Debug));
		const findings = ofRule(report, "log-level");
		expect(findings).toHaveLength(1);
		expect(report.findings).toHaveLength(1);
		expect(findings[0].severity).toBe("info");
		expect(findings[0].target).toEqual({
			kind: "board",
			id: "board",
			name: "Board",
			layerId: null,
		});
		expect(Object.keys(report.marks)).toHaveLength(0);
	});

	test("an Info board has no log-level finding", () => {
		const report = analyzeBoardQuality(withLevel(ILogLevel.Info));
		expect(ofRule(report, "log-level")).toHaveLength(0);
	});
});
