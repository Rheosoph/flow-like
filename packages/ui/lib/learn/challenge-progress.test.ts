import { describe, expect, it } from "vitest";
import {
	latestChallengeAttempt,
	remainingLessonChallenges,
	savedAttemptResult,
} from "./challenge-progress";
import type { ChallengeAttempt } from "./types";

const attempt = (
	id: string,
	correct: boolean,
	at: string,
	challengeId = "one",
): ChallengeAttempt => ({
	id,
	challenge_id: challengeId,
	is_correct: correct,
	attempted_at: at,
	points_awarded: correct ? 10 : 0,
	submission: { selected: [correct ? "yes" : "no"] },
});

describe("lesson challenge progress", () => {
	it("requires a successful attempt for every current challenge", () => {
		const challenges = [{ id: "one" }, { id: "two" }];
		expect(remainingLessonChallenges(challenges, [])).toBe(2);
		expect(
			remainingLessonChallenges(challenges, [
				attempt("a", false, "2026-01-01"),
			]),
		).toBe(2);
		expect(
			remainingLessonChallenges(challenges, [
				attempt("a", true, "2026-01-01"),
				attempt("b", true, "2026-01-02", "unrelated"),
			]),
		).toBe(1);
	});
	it("keeps passed credit after another incorrect attempt and ignores duplicates", () => {
		const passed = attempt("a", true, "2026-01-01");
		expect(
			remainingLessonChallenges(
				[{ id: "one" }],
				[passed, passed, attempt("b", false, "2026-01-02")],
			),
		).toBe(0);
		expect(remainingLessonChallenges([], [])).toBe(0);
	});
	it("restores the latest feedback independently of response order without awarding points again", () => {
		const older = attempt("a", false, "2026-01-01");
		const newer = attempt("b", true, "2026-01-02");
		expect(latestChallengeAttempt([older, newer])).toBe(newer);
		expect(latestChallengeAttempt([newer, older])).toBe(newer);
		expect(
			savedAttemptResult(newer, "The execution wire starts the node."),
		).toEqual({
			attempt_id: "b",
			is_correct: true,
			points_awarded: 0,
			explanation: "The execution wire starts the node.",
		});
		expect(savedAttemptResult(null, null)).toBeNull();
	});
});
