import { describe, expect, test } from "bun:test";
import type { IBotMail } from "../../../state/backend-state/bot-state";
import {
	botMailView,
	mailAttachments,
	mailPeople,
	personInitials,
	plainSnippet,
	splitQuoted,
	triggerMailView,
} from "./mail-model";

const mail: IBotMail = {
	id: "m1",
	direction: "in",
	at: "2026-12-01T09:00:00.000Z",
	from: [{ name: "Anna Berg", email: "anna@example.com" }],
	to: [{ email: "bot@flow-like.me" }],
	cc: [{ name: "Ben", email: "ben@example.com" }],
	subject: "Numbers",
	text: "Here they are.",
	authenticated: true,
	attachments: [],
};

describe("mail people", () => {
	test("reads objects, plain strings and named strings, dropping what has no address", () => {
		expect(
			mailPeople([
				{ name: "Anna", email: "anna@example.com" },
				{ name: "", email: "bot@example.com" },
				{ name: "x" },
				"ben@example.com",
				'"Ott, Carl" <carl@example.com>',
				"  ",
			]),
		).toEqual([
			{ name: "Anna", email: "anna@example.com" },
			{ email: "bot@example.com" },
			{ email: "ben@example.com" },
			{ name: "Ott, Carl", email: "carl@example.com" },
		]);
		expect(mailPeople("bot@example.com")).toEqual([
			{ email: "bot@example.com" },
		]);
		expect(mailPeople(undefined)).toEqual([]);
	});

	test("a name that only repeats the address is no name", () => {
		expect(
			mailPeople([{ name: "ANNA@example.com", email: "anna@example.com" }]),
		).toEqual([{ email: "anna@example.com" }]);
	});

	test("initials come from the name, else from the address", () => {
		expect(personInitials({ name: "Anna Berg", email: "a@x" })).toBe("AB");
		expect(personInitials({ email: "jan.ott@example.com" })).toBe("JO");
		expect(personInitials({ email: "@example.com" })).toBe("?");
	});
});

describe("a stored mail", () => {
	test("keeps its kept files, the reason for skipped ones and inline pictures", () => {
		const files = mailAttachments([
			{
				name: "logo.png",
				content_type: "image/png",
				size: 4,
				embedded: true,
				content_id: "<logo@x>",
				handle: {
					app_id: "app1",
					path: "bot/inbox/f/logo.png",
					bytes: 4,
					sha256: "s",
					mime: "image/png",
				},
			},
			{ name: "big.zip", skipped: "too large" },
			{ size: 3 },
		]);
		expect(files).toEqual([
			{
				name: "logo.png",
				contentType: "image/png",
				size: 4,
				file: {
					app_id: "app1",
					path: "bot/inbox/f/logo.png",
					bytes: 4,
					sha256: "s",
					mime: "image/png",
				},
				embedded: true,
				contentId: "<logo@x>",
			},
			{
				name: "big.zip",
				contentType: "application/octet-stream",
				skipped: "too large",
				embedded: false,
			},
		]);
	});

	test("carries its HTML and full text files", () => {
		const file = {
			app_id: "app1",
			path: "bot/inbox/f/body.html",
			bytes: 9,
			sha256: "h",
			mime: "text/html",
		};
		const view = botMailView({ ...mail, html_file: file, text_file: null });
		expect(view.htmlFile).toEqual(file);
		expect(view.textFile).toBeUndefined();
	});

	test("a sent mail counts as verified and has its bare address as sender", () => {
		const view = botMailView({
			...mail,
			direction: "out",
			authenticated: false,
			from: "bot@flow-like.me",
			to: ["anna@example.com"],
		});
		expect(view.authenticated).toBe(true);
		expect(view.from).toEqual([{ email: "bot@flow-like.me" }]);
		expect(view.to).toEqual([{ email: "anna@example.com" }]);
	});
});

describe("delivered to", () => {
	const tagged: IBotMail = {
		...mail,
		recipient: "bot+ERP-A7@flow-like.me",
		recipient_tag: "ERP-A7",
	};

	test("shows a tagged address no header names exactly", () => {
		expect(botMailView({ ...tagged, to: [] }).deliveredTo).toBe(
			"bot+ERP-A7@flow-like.me",
		);
		expect(
			botMailView({ ...tagged, to: ["bot+erp-a7@flow-like.me"] }).deliveredTo,
		).toBe("bot+ERP-A7@flow-like.me");
	});

	test("stays out when To or Cc already names it, or the mail isn't tagged or is sent", () => {
		expect(
			botMailView({ ...tagged, cc: [{ email: "bot+ERP-A7@flow-like.me" }] })
				.deliveredTo,
		).toBeUndefined();
		expect(
			botMailView({ ...tagged, recipient_tag: null }).deliveredTo,
		).toBeUndefined();
		expect(
			botMailView({ ...tagged, direction: "out", to: [] }).deliveredTo,
		).toBeUndefined();
	});
});

describe("a trigger's mail", () => {
	test("takes the trigger's title when the payload has no subject", () => {
		const view = triggerMailView(
			"t1",
			"2026-12-01T09:00:00.000Z",
			{ from: [{ email: "anna@example.com" }], text: "Hi" },
			"Mail from Anna",
		);
		expect(view.subject).toBe("Mail from Anna");
		expect(view.direction).toBe("in");
		expect(view.authenticated).toBe(false);
		expect(view.text).toBe("Hi");
	});
});

describe("quoted mail", () => {
	test("an attribution line starts the quote, in English and German, also over two lines", () => {
		expect(
			splitQuoted("Thanks!\n\nOn Mon, 1 Dec 2026 at 09:00, Anna wrote:\n> old"),
		).toEqual({
			body: "Thanks!",
			quoted: "On Mon, 1 Dec 2026 at 09:00, Anna wrote:\n> old",
		});
		expect(
			splitQuoted(
				"Danke\nAm 1. Dez. 2026 um 09:00 schrieb Anna\n<anna@x>:\n> alt",
			).body,
		).toBe("Danke");
	});

	test("a separator line or a closing block of > lines is the quote", () => {
		expect(
			splitQuoted("Yes.\n-----Original Message-----\nFrom: Anna").quoted,
		).toBe("-----Original Message-----\nFrom: Anna");
		expect(splitQuoted("Yes.\n> a\n>\n> b")).toEqual({
			body: "Yes.",
			quoted: "> a\n>\n> b",
		});
	});

	test("> lines with own words after them stay in the body", () => {
		const text = "> question one\nanswer one\n> question two\nanswer two";
		expect(splitQuoted(text)).toEqual({ body: text, quoted: "" });
	});

	test("a mail that is all quote keeps it as its body", () => {
		const text = "-----Original Message-----\nFrom: Anna\nHello";
		expect(splitQuoted(text)).toEqual({ body: text, quoted: "" });
	});
});

test("a snippet loses the Markdown a bot wrote it in", () => {
	expect(plainSnippet("**Total:** `42`\n| a | b |\n|---|---|\n# Done")).toBe(
		"Total: 42 a b Done",
	);
});
