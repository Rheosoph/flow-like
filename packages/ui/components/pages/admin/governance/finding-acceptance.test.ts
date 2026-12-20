import { describe, expect, test } from "bun:test";
import {
	acceptanceBody,
	checkAcceptance,
	earliestExpiry,
	localDay,
} from "./finding-acceptance";

const today = new Date(2026, 11, 15, 10, 30);

describe("checkAcceptance", () => {
	test("a reason is required, blank space doesn't count", () => {
		expect(
			checkAcceptance({ reason: "", expiresOn: "" }, today).problems,
		).toEqual(["reason"]);
		expect(
			checkAcceptance({ reason: "  \n ", expiresOn: "" }, today).problems,
		).toEqual(["reason"]);
	});

	test("without an end date the reason is trimmed and nothing expires", () => {
		const check = checkAcceptance(
			{ reason: "  Masked upstream by the PII node. ", expiresOn: "" },
			today,
		);
		expect(check).toEqual({
			problems: [],
			reason: "Masked upstream by the PII node.",
		});
	});

	test("the end date must be a real day after today", () => {
		const problems = (expiresOn: string) =>
			checkAcceptance({ reason: "ok", expiresOn }, today).problems;
		expect(problems("2026-12-15")).toEqual(["expiry"]);
		expect(problems("2026-12-01")).toEqual(["expiry"]);
		expect(problems("2027-02-30")).toEqual(["expiry"]);
		expect(problems("next week")).toEqual(["expiry"]);
		expect(problems("2026-12-16")).toEqual([]);
	});

	test("both problems are reported together", () => {
		expect(
			checkAcceptance({ reason: "", expiresOn: "2020-01-01" }, today).problems,
		).toEqual(["reason", "expiry"]);
	});

	test("a valid end date expires at the end of that local day", () => {
		const check = checkAcceptance(
			{ reason: "Pilot only", expiresOn: "2027-03-01" },
			today,
		);
		expect(check.problems).toEqual([]);
		const end = new Date(check.expiresAt ?? "");
		expect(localDay(end)).toBe("2027-03-01");
		expect(end.getHours()).toBe(23);
		expect(end.getMinutes()).toBe(59);
	});
});

test("the earliest end date is tomorrow, across month and year ends", () => {
	expect(earliestExpiry(today)).toBe("2026-12-16");
	expect(earliestExpiry(new Date(2026, 11, 31, 23, 0))).toBe("2027-01-01");
});

test("the request body carries the finding's key and only a set expiry", () => {
	const finding = { fingerprint: "f1", rule: "personal_data_egress" };
	expect(
		acceptanceBody("board-1", finding, "false_positive", {
			problems: [],
			reason: "Sends to our own SMTP relay",
		}),
	).toEqual({
		boardId: "board-1",
		fingerprint: "f1",
		rule: "personal_data_egress",
		kind: "false_positive",
		reason: "Sends to our own SMTP relay",
	});
	expect(
		acceptanceBody("board-1", finding, "accepted_risk", {
			problems: [],
			reason: "Pilot",
			expiresAt: "2027-03-01T22:59:59.999Z",
		}).expiresAt,
	).toBe("2027-03-01T22:59:59.999Z");
});
