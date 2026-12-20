import type {
	IAcceptanceKind,
	IAssessmentCounts,
	IAssessmentDimension,
	IAssessmentGrade,
	IAssessmentPolicy,
	IAssessmentSeverity,
	IBoardAssessment,
} from "../../../../lib/board-assessment";

export type GovSeverity = "blocking" | "action" | "upcoming";

export type GovRisk =
	| "prohibited"
	| "high"
	| "limited"
	| "minimal"
	| "not_assessed"
	| "no_ai";

export type GovAssessmentStatus =
	| "draft"
	| "submitted"
	| "approved"
	| "rejected"
	| "blocked";

export type ModelApproval =
	| "approved"
	| "restricted"
	| "blocked"
	| "needs_review";

export type DataClass = "public" | "internal" | "personal" | "sensitive";

export const DATA_CLASSES: readonly DataClass[] = [
	"public",
	"internal",
	"personal",
	"sensitive",
];

export type GovIssueKind =
	| "prohibited_practice"
	| "high_risk_not_approved"
	| "model_blocked"
	| "model_data_not_allowed"
	| "assessment_missing"
	| "assessment_sent_back"
	| "model_needs_review"
	| "model_changed"
	| "oversight_missing"
	| "transparency_open"
	| "board_findings"
	| "over_budget"
	| "near_budget"
	| "rereview_due";

/**
 * `params` per kind:
 * - model_*: `model`, `provider`
 * - board_findings: `board`, `boardId`, `rule` (an assessment rule id), `count` (open findings)
 * - over_budget / near_budget: `percent`, `usedMicros`, `limitMicros`
 * - assessment_sent_back: `note`
 * - rereview_due / high_risk_not_approved: none beyond `dueAt` on the issue
 */
export interface GovIssue {
	id: string;
	kind: GovIssueKind;
	severity: GovSeverity;
	appId: string;
	appName: string;
	since: string | null;
	dueAt: string | null;
	params: Record<string, string | number>;
}

export interface GovKpis {
	blocking: number;
	action: number;
	waitingForReview: number;
	oldestReviewAt: string | null;
	highRisk: number;
	highRiskOpen: number;
	aiSpend30dMicros: number;
	spendingProjects: number;
}

export type GovRiskCounts = Record<GovRisk, number>;

export interface GovOverview {
	checkedAt: string;
	projectCount: number;
	aiActEnabled: boolean;
	kpis: GovKpis;
	issues: GovIssue[];
	reviews: GovReviewItem[];
	riskCounts: GovRiskCounts;
	badges: GovBadges;
}

/** Counts shown on the Governance tabs. */
export interface GovBadges {
	models: number;
	reviews: number;
	compliance: number;
}

export type GovProjectView =
	| "all"
	| "needs_action"
	| "high_risk"
	| "not_assessed";

export interface GovProjectRow {
	appId: string;
	name: string;
	icon: string | null;
	ownerName: string | null;
	visibility: string;
	risk: GovRisk;
	assessmentStatus: GovAssessmentStatus | null;
	blocking: number;
	actions: number;
	inReview: boolean;
	models: string[];
	modelCount: number;
	dynamicModel: boolean;
	people: number;
	spend30dMicros: number;
	monthSpendMicros: number;
	budgetMicros: number | null;
	lastReviewAt: string | null;
}

export interface GovProjectList {
	items: GovProjectRow[];
	total: number;
	page: number;
	pageSize: number;
	counts: Record<GovProjectView, number>;
}

export interface GovProjectModel {
	provider: string | null;
	modelId: string;
	approval: ModelApproval;
	allowedData: DataClass[] | null;
	dynamicSelector: boolean;
	driftFlagged: boolean;
	source: string | null;
	firstSeenAt: string | null;
	lastSeenAt: string | null;
	calls30d: number;
	spend30dMicros: number;
}

/** A board's grade and finding counts; the findings live in `GovProjectFindings`. */
export interface GovBoard {
	boardId: string;
	name: string | null;
	grade: IAssessmentGrade;
	counts: IAssessmentCounts;
}

export interface GovFindingBoard {
	boardId: string;
	name: string | null;
	assessment: IBoardAssessment;
}

/** An active risk acceptance or false-positive mark; it takes its finding out of the grade. */
export interface GovFindingAcceptance {
	id: string;
	boardId: string;
	fingerprint: string;
	rule: string;
	kind: IAcceptanceKind;
	reason: string;
	acceptedBy: string;
	acceptedByName: string | null;
	createdAt: string;
	expiresAt: string | null;
}

export interface GovProjectFindings {
	boards: GovFindingBoard[];
	acceptances: GovFindingAcceptance[];
}

export interface GovAcceptanceBody {
	boardId: string;
	fingerprint: string;
	rule: string;
	kind: IAcceptanceKind;
	reason: string;
	expiresAt?: string;
}

/** A board check with its platform-wide finding counts. */
export interface GovAssessmentRuleStats {
	id: string;
	dimension: IAssessmentDimension;
	defaultSeverity: IAssessmentSeverity;
	open: number;
	accepted: number;
	falsePositives: number;
}

export interface GovAssessmentPolicy {
	policy: IAssessmentPolicy;
	rules: GovAssessmentRuleStats[];
	updatedAt: string | null;
	updatedBy: string | null;
}

export interface GovDataSource {
	id: string;
	name: string;
	driver: string;
	lastCheckStatus: string | null;
	lastCheckedAt: string | null;
}

export interface GovPackage {
	packageId: string;
	name: string | null;
	version: string;
	autoUpdate: boolean;
	stale: boolean;
}

export interface GovCapabilities {
	chatbot: boolean;
	genai: boolean;
	emotionBiometric: boolean;
	biometricId: boolean;
	webScraping: boolean;
	externalNetwork: boolean;
	externalStorageWrite: boolean;
}

export interface GovUses {
	models: GovProjectModel[];
	boards: GovBoard[];
	dataSources: GovDataSource[];
	packages: GovPackage[];
	capabilities: GovCapabilities | null;
	personalData: boolean | null;
}

export interface GovMember {
	userId: string;
	name: string | null;
	username: string | null;
	avatar: string | null;
	role: string;
	isOwner: boolean;
	lastSeenAt: string | null;
}

export interface GovTechnicalUser {
	id: string;
	name: string;
	role: string | null;
	validUntil: string | null;
	createdAt: string;
}

export interface GovPeople {
	members: GovMember[];
	technicalUsers: GovTechnicalUser[];
}

export interface GovSpendRow {
	id: string;
	name: string | null;
	calls: number;
	tokens: number;
	micros: number;
}

export interface GovCost {
	aiSpend30dMicros: number;
	runs30d: number;
	failedRuns30d: number;
	daily: { day: string; micros: number }[];
	byPerson: GovSpendRow[];
	byModel: GovSpendRow[];
	budget: {
		limitMicros: number | null;
		usedMicros: number;
		periodEnd: string;
	};
}

export type GovDutyStatus =
	| "todo"
	| "done"
	| "platform"
	| "not_needed"
	| "untracked";

/**
 * Duty ids: ai_literacy, risk_management, data_governance,
 * technical_documentation, logging, instructions, human_oversight, accuracy,
 * conformity_registration, fria, disclose_ai_interaction,
 * label_generated_content, disclose_emotion_biometric.
 */
export interface GovDuty {
	id: string;
	article: string;
	status: GovDutyStatus;
	/** The questionnaire answer key the owner fills to close it, if any. */
	answerKey: string | null;
}

export interface GovAssessmentSummary {
	id: string;
	status: GovAssessmentStatus;
	risk: GovRisk;
	conformityScore: number | null;
	conformityBand: string | null;
	submittedAt: string | null;
	reviewedAt: string | null;
	reviewNote: string | null;
	responsibleName: string | null;
	updatedAt: string;
	rationale: string[];
}

export interface GovHistoryEntry {
	at: string;
	kind: "publication" | "assessment";
	action: string;
	actorName: string | null;
	message: string | null;
}

export interface GovCompliance {
	enabled: boolean;
	assessment: GovAssessmentSummary | null;
	duties: GovDuty[];
	history: GovHistoryEntry[];
}

export interface GovProjectDetail {
	project: GovProjectRow;
	interfaceApproved: boolean;
	description: string | null;
	version: string | null;
	createdAt: string;
	updatedAt: string;
	issues: GovIssue[];
	uses: GovUses;
	people: GovPeople;
	cost: GovCost;
	compliance: GovCompliance;
	openReviews: GovReviewItem[];
}

export type GovReviewKind = "publication" | "suite" | "assessment" | "model";

export interface GovReviewItem {
	/** `<kind>:<subjectId>`; model subjects are `<provider>/<modelId>`. */
	id: string;
	kind: GovReviewKind;
	subjectId: string;
	appId: string | null;
	groupId: string | null;
	title: string;
	targetVisibility: string | null;
	status: string;
	requestedBy: { id: string; name: string | null } | null;
	requestedAt: string;
	risk: GovRisk | null;
	assessmentStatus: GovAssessmentStatus | null;
	appCount: number | null;
	usedBy: number | null;
}

export interface GovReviewList {
	items: GovReviewItem[];
	counts: Record<GovReviewKind | "all", number>;
}

export type GovCheckId =
	| "assessment_ready"
	| "models_approved"
	| "data_allowed"
	| "no_blocking_issues"
	| "board_checks_ok";

export interface GovCheck {
	id: GovCheckId;
	passed: boolean;
	params: Record<string, string | number>;
}

export type GovChangeKind =
	| "visibility"
	| "unreviewed_model"
	| "runtime_model"
	| "personal_data"
	| "suite_apps"
	| "assessment_risk";

export interface GovChange {
	kind: GovChangeKind;
	severity: GovSeverity | "info";
	params: Record<string, string | number>;
}

export interface GovThreadEntry {
	at: string;
	authorName: string | null;
	message: string | null;
	status: string | null;
}

export interface GovReviewDetail {
	item: GovReviewItem;
	checks: GovCheck[];
	changes: GovChange[];
	issues: GovIssue[];
	boards: { boardId: string; name: string | null }[];
	pages: { pageId: string; name: string | null; boardId: string | null }[];
	thread: GovThreadEntry[];
	assessment: GovAssessmentSummary | null;
	model: GovModel | null;
	/** Apps in the suite, for suite reviews. */
	apps: {
		appId: string;
		name: string;
		risk: GovRisk;
		assessmentStatus: GovAssessmentStatus | null;
	}[];
}

export type GovOutcome = "approve" | "send_back" | "reject" | "hold";

export const GOV_REASONS = [
	"model_choice",
	"personal_data",
	"human_oversight",
	"ai_notice",
	"documents",
	"store_listing",
] as const;

export type GovReason = (typeof GOV_REASONS)[number];

export interface GovDecisionBody {
	outcome: GovOutcome;
	reasons: GovReason[];
	message: string | null;
}

export interface GovDecisionResponse {
	id: string;
	status: string;
}

export interface GovModelProject {
	appId: string;
	name: string;
	spend30dMicros: number;
}

export interface GovModel {
	key: string;
	provider: string;
	modelId: string;
	approval: ModelApproval;
	allowedData: DataClass[] | null;
	posture: string;
	hosted: boolean;
	openLicence: boolean;
	systemicRisk: boolean;
	note: string | null;
	inRegistry: boolean;
	projects: GovModelProject[];
	calls30d: number;
	spend30dMicros: number;
	lastSeenAt: string | null;
	updatedAt: string | null;
}

export interface GovModelList {
	items: GovModel[];
}

export interface GovModelBody {
	provider: string;
	modelId: string;
	approval: Exclude<ModelApproval, "needs_review">;
	allowedData: DataClass[];
	note: string | null;
}

export interface GovAiActSystem {
	appId: string;
	name: string;
	icon: string | null;
	risk: GovRisk;
	assessmentStatus: GovAssessmentStatus | null;
	conformityScore: number | null;
	duties: GovDuty[];
	updatedAt: string | null;
}

export interface GovAiActOverview {
	enabled: boolean;
	kpis: {
		aiProjects: number;
		highRisk: number;
		highRiskOpen: number;
		notAssessed: number;
	};
	/** Every project that uses AI or has an assessment, worst risk first. */
	systems: GovAiActSystem[];
}

export type GovRuleEnforcement = "warns" | "stops_publishing";

/**
 * Built-in rules: each groups one or more issue kinds. Ids: no_prohibited,
 * blocked_models, personal_data_models, reviewed_models, ai_assessment,
 * high_risk_review, ai_notice, rereview, board_checks, budget.
 * A project with a blocking issue can't be approved for publishing.
 */
export interface GovRule {
	id: string;
	enforcement: GovRuleEnforcement;
	issueKinds: GovIssueKind[];
	openIssues: number;
	projects: { appId: string; name: string }[];
}

export interface GovRuleList {
	items: GovRule[];
}

export interface GovActivityEntry {
	id: string;
	at: string;
	action: string;
	category: "decisions" | "models" | "assessments" | "publishing" | "other";
	actorName: string | null;
	resourceType: string;
	resourceId: string;
	appId: string | null;
	appName: string | null;
	details: Record<string, unknown> | null;
}

export interface GovActivityList {
	items: GovActivityEntry[];
	nextCursor: string | null;
}
