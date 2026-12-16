import type {
	IAcceptanceKind,
	IAssessmentFinding,
} from "../../../../lib/board-assessment";
import type { GovAcceptanceBody } from "./types";

export interface AcceptanceDraft {
	reason: string;
	/** `YYYY-MM-DD` from a date input, or empty for no end date. */
	expiresOn: string;
}

export type AcceptanceProblem = "reason" | "expiry";

export interface AcceptanceCheck {
	problems: AcceptanceProblem[];
	reason: string;
	/** End of the chosen day in local time, as ISO. */
	expiresAt?: string;
}

const DAY = /^(\d{4})-(\d{2})-(\d{2})$/;

function pad(value: number) {
	return String(value).padStart(2, "0");
}

/** Local calendar day as `YYYY-MM-DD`, the format of `<input type="date">`. */
export function localDay(date: Date) {
	return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** The first day an acceptance may end on: tomorrow. */
export function earliestExpiry(today: Date) {
	const next = new Date(today);
	next.setDate(next.getDate() + 1);
	return localDay(next);
}

function endOfDay(day: string) {
	const match = DAY.exec(day);
	if (!match) return null;
	const [year, month, date] = match.slice(1).map(Number);
	const end = new Date(year, month - 1, date, 23, 59, 59, 999);
	return localDay(end) === day ? end : null;
}

/** A reason is required; an end date is optional but has to be a real day after today. */
export function checkAcceptance(
	draft: AcceptanceDraft,
	today: Date,
): AcceptanceCheck {
	const reason = draft.reason.trim();
	const problems: AcceptanceProblem[] = reason ? [] : ["reason"];
	const day = draft.expiresOn.trim();
	if (!day) return { problems, reason };
	const end = endOfDay(day);
	if (!end || day < earliestExpiry(today)) {
		return { problems: [...problems, "expiry"], reason };
	}
	return { problems, reason, expiresAt: end.toISOString() };
}

export function acceptanceBody(
	boardId: string,
	finding: Pick<IAssessmentFinding, "fingerprint" | "rule">,
	kind: IAcceptanceKind,
	check: AcceptanceCheck,
): GovAcceptanceBody {
	return {
		boardId,
		fingerprint: finding.fingerprint,
		rule: finding.rule,
		kind,
		reason: check.reason,
		...(check.expiresAt ? { expiresAt: check.expiresAt } : {}),
	};
}
