import type { AttemptResult, Challenge, ChallengeAttempt } from "./types";

export function remainingLessonChallenges(
	challenges: ReadonlyArray<Pick<Challenge, "id">>,
	attempts: ReadonlyArray<ChallengeAttempt>,
): number {
	// Completion follows the API: any successful attempt satisfies a challenge.
	const passed = new Set(
		attempts
			.filter((attempt) => attempt.is_correct)
			.map((attempt) => attempt.challenge_id),
	);
	return challenges.filter((challenge) => !passed.has(challenge.id)).length;
}

export function latestChallengeAttempt(
	attempts: ReadonlyArray<ChallengeAttempt>,
): ChallengeAttempt | null {
	return attempts.reduce<ChallengeAttempt | null>(
		(latest, attempt) =>
			!latest ||
			Date.parse(attempt.attempted_at) > Date.parse(latest.attempted_at)
				? attempt
				: latest,
		null,
	);
}

export function savedAttemptResult(
	attempt: ChallengeAttempt | null,
	explanation: string | null,
): AttemptResult | null {
	return attempt
		? {
				attempt_id: attempt.id,
				is_correct: attempt.is_correct,
				points_awarded: 0,
				explanation,
			}
		: null;
}
