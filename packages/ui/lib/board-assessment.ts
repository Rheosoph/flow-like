/**
 * Client mirror of `flow_like::flow::assessment` (packages/core/runtime/src/flow/assessment).
 * A board is graded by its open findings: what its nodes do with data, judged against the
 * context (model approvals, data classes, risk class, runs, accepted findings, policy).
 * Whether a board uses AI is part of its profile and is never graded.
 */

export const ASSESSMENT_DIMENSIONS = [
	"security",
	"privacy",
	"governance",
	"reliability",
	"performance",
	"cost",
] as const;
export type IAssessmentDimension = (typeof ASSESSMENT_DIMENSIONS)[number];

export const ASSESSMENT_SEVERITIES = [
	"low",
	"medium",
	"high",
	"blocking",
] as const;
export type IAssessmentSeverity = (typeof ASSESSMENT_SEVERITIES)[number];

export const ASSESSMENT_GRADES = ["A", "B", "C", "D", "F"] as const;
export type IAssessmentGrade = (typeof ASSESSMENT_GRADES)[number];

export const NODE_EFFECTS = [
	"model_call",
	"network_egress",
	"sends_message",
	"untrusted_input",
	"reads_data",
	"writes_data",
	"executes_code",
	"controls_system",
	"uses_credentials",
	"external_tools",
	"masks_personal_data",
	"human_approval",
] as const;
export type INodeEffect = (typeof NODE_EFFECTS)[number];

/** `rules.rs::RULES`, in the same order. */
export const ASSESSMENT_RULES = [
	"data_to_unapproved_model",
	"blocked_model",
	"personal_data_to_unreviewed_model",
	"personal_data_egress",
	"prompt_injection_exfiltration",
	"untrusted_code_execution",
	"credential_exposure",
	"untrusted_system_control",
	"oversight_missing",
	"logging_reduced",
	"model_needs_review",
	"dynamic_model",
	"unknown_effects",
	"high_failure_rate",
	"slow_interactive_runs",
	"model_call_in_loop",
] as const;
export type IAssessmentRule = (typeof ASSESSMENT_RULES)[number];

export type IAssessmentSource =
	| { kind: "table"; name: string }
	| { kind: "stored_data" }
	| { kind: "inbound" }
	| { kind: "untrusted" }
	| { kind: "secret"; variable: string }
	| { kind: "model_output" };

export interface IAssessmentNodeRef {
	nodeId: string;
	nodeName: string;
	friendlyName: string;
}

export interface IAssessmentFindingSource {
	nodeId: string;
	source: IAssessmentSource;
}

export type IAcceptanceKind = "accepted_risk" | "false_positive";

export interface IAssessmentFinding {
	/** One of `ASSESSMENT_RULES`; typed loosely so a newer server never breaks the client. */
	rule: string;
	dimension: IAssessmentDimension;
	severity: IAssessmentSeverity;
	/** Stable across edits of the board; acceptances key on it. */
	fingerprint: string;
	/** The node where the risk materialises. Absent for board-wide findings. */
	node?: IAssessmentNodeRef;
	/** Where the data that triggered the finding entered the board. */
	sources?: IAssessmentFindingSource[];
	/** Rule-specific values: `model`, `class`, `via`, `count`, `rate`, `runs`, `failures`, `p95Ms`. */
	params?: Record<string, string>;
	accepted?: IAcceptanceKind;
}

export interface IAssessmentProfile {
	usesAi: boolean;
	externalModels: boolean;
	personalData: boolean;
	untrustedInput: boolean;
	/** Model output reaches an action without a person approving it first. */
	actsAutonomously: boolean;
	effects: INodeEffect[];
}

export interface IAssessmentCounts {
	blocking: number;
	high: number;
	medium: number;
	low: number;
	accepted: number;
}

export interface IBoardAssessment {
	grade: IAssessmentGrade;
	grades: Record<IAssessmentDimension, IAssessmentGrade>;
	/** Most severe first; accepted findings last. */
	findings: IAssessmentFinding[];
	counts: IAssessmentCounts;
	profile: IAssessmentProfile;
	/** Non-reroute nodes whose effects are known. */
	knownNodes: number;
	nodeCount: number;
}

export interface IAssessmentRuleOverride {
	enabled: boolean;
	severity?: IAssessmentSeverity;
}

export interface IAssessmentPolicy {
	rules: Record<string, IAssessmentRuleOverride>;
	minRuns: number;
	failureRateMedium: number;
	failureRateHigh: number;
	interactiveP95Ms: number;
}

const GRADE_RANK: Record<IAssessmentGrade, number> = {
	A: 0,
	B: 1,
	C: 2,
	D: 3,
	F: 4,
};
const SEVERITY_RANK: Record<IAssessmentSeverity, number> = {
	low: 0,
	medium: 1,
	high: 2,
	blocking: 3,
};

export function gradeRank(grade: IAssessmentGrade): number {
	return GRADE_RANK[grade];
}

export function severityRank(severity: IAssessmentSeverity): number {
	return SEVERITY_RANK[severity];
}

export function worstGrade(
	grades: readonly IAssessmentGrade[],
): IAssessmentGrade | undefined {
	return grades.reduce<IAssessmentGrade | undefined>(
		(worst, grade) =>
			worst === undefined || GRADE_RANK[grade] > GRADE_RANK[worst]
				? grade
				: worst,
		undefined,
	);
}

export function openFindings(
	assessment: IBoardAssessment | undefined,
): IAssessmentFinding[] {
	return assessment?.findings.filter((finding) => !finding.accepted) ?? [];
}

/**
 * Open findings per node: the node a finding sits on, and every node its data came from.
 * What the editor marks on the canvas.
 */
export function findingsByNode(
	assessment: IBoardAssessment | undefined,
): Map<string, IAssessmentFinding[]> {
	const byNode = new Map<string, IAssessmentFinding[]>();
	const add = (nodeId: string, finding: IAssessmentFinding) => {
		const list = byNode.get(nodeId);
		if (!list) {
			byNode.set(nodeId, [finding]);
			return;
		}
		if (!list.includes(finding)) list.push(finding);
	};
	for (const finding of openFindings(assessment)) {
		if (finding.node) add(finding.node.nodeId, finding);
		for (const source of finding.sources ?? []) add(source.nodeId, finding);
	}
	return byNode;
}
