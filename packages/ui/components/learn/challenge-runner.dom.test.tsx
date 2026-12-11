import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Challenge, ChallengeAttempt } from "../../lib/learn/types";
import { ChallengeRunner } from "./challenge-runner";

const challenge: Challenge = {
	id: "question",
	lesson_id: "lesson",
	position: 0,
	kind: "SINGLE_CHOICE",
	prompt: "Which wire starts the node?",
	explanation: "The execution wire starts the node.",
	points: 10,
	payload: {
		options: [
			{ id: "execution", label: "Execution" },
			{ id: "data", label: "Data" },
		],
		correct: ["execution"],
	},
};
const attempts: ChallengeAttempt[] = [
	{
		id: "old",
		challenge_id: "question",
		submission: { selected: ["data"] },
		is_correct: false,
		points_awarded: 0,
		attempted_at: "2026-01-01T00:00:00Z",
	},
	{
		id: "new",
		challenge_id: "question",
		submission: { selected: ["execution"] },
		is_correct: true,
		points_awarded: 10,
		attempted_at: "2026-01-02T00:00:00Z",
	},
];
let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

it("restores the latest saved selection and success without implying new points", async () => {
	const submit = vi.fn();
	await act(async () =>
		root.render(
			<ChallengeRunner
				challenge={challenge}
				attempts={attempts}
				onSubmit={submit}
			/>,
		),
	);
	expect(container.querySelector('[aria-pressed="true"]')?.textContent).toBe(
		"Execution",
	);
	expect(container.querySelector("output")?.textContent).toContain(
		"Correct. Already scored.",
	);
	expect(container.textContent).toContain(
		"The execution wire starts the node.",
	);
	expect(container.textContent).not.toContain("+10");
	expect(submit).not.toHaveBeenCalled();
});

it("restores unsuccessful feedback and lets the learner retry", async () => {
	const submit = vi.fn().mockResolvedValue({
		attempt_id: "retry",
		is_correct: true,
		points_awarded: 10,
		explanation: "The execution wire starts the node.",
	});
	await act(async () =>
		root.render(
			<ChallengeRunner
				challenge={challenge}
				attempts={[attempts[0]]}
				onSubmit={submit}
			/>,
		),
	);
	expect(container.querySelector("output")?.textContent).toContain(
		"Not quite.",
	);
	const options = container.querySelectorAll<HTMLButtonElement>(
		"button[aria-pressed]",
	);
	await act(async () => options[0].click());
	const submitButton = [
		...container.querySelectorAll<HTMLButtonElement>("button"),
	].find((b) => b.textContent === "Submit");
	if (!submitButton) throw new Error("Missing submit button");
	await act(async () => submitButton.click());
	expect(submit).toHaveBeenCalledWith({ selected: ["execution"] });
	expect(container.querySelector("output")?.textContent).toContain(
		"Correct! +10 pts.",
	);
});
