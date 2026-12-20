import { afterEach, describe, expect, mock, test } from "bun:test";
import { type ReactNode, act } from "react";
import type {
	IBotMail,
	IBotMailThread,
} from "../../state/backend-state/bot-state";
import { backendWith, mountWithBackend } from "./testing/mount-with-backend";

const { offersEmail } = await import("./bot-mail");
const { botPanelTabs } = await import("./bot-panel-tabs");
const { ThreadRow } = await import("./mail/bot-mail-pane");
const { MailMessage } = await import("./mail/mail-message");
const { botMailView } = await import("./mail/mail-model");

const OWN = "scout@flow-like.me";

const thread: IBotMailThread = {
	id: "t1",
	subject: "Invoice 42",
	participants: ["ann@example.com", OWN],
	last_message_at: new Date().toISOString(),
	last_snippet: "**Please** find attached",
	message_count: 2,
	unread: 2,
	created_at: new Date().toISOString(),
};

const received: IBotMail = {
	id: "m1",
	direction: "in",
	at: new Date().toISOString(),
	from: [{ name: "Ann Lee", email: "ann@example.com" }],
	to: [{ email: OWN }],
	cc: [{ name: "Ben", email: "ben@example.com" }],
	subject: "Invoice 42",
	text: "Please find attached.\n\nOn Mon, 1 Dec 2026, Ben wrote:\n> Where is it?",
	authenticated: false,
	attachments: [
		{
			name: "invoice.pdf",
			content_type: "application/pdf",
			size: 2048,
			handle: {
				app_id: "app1",
				path: "bot/inbox/abc/invoice.pdf",
				bytes: 2048,
				sha256: "x",
				mime: "application/pdf",
			},
		},
		{
			name: "huge.zip",
			content_type: "application/zip",
			size: 52_428_800,
			skipped: "too large",
		},
	],
};

const tagged: IBotMail = {
	...received,
	recipient: "scout+ERP-ABC123@flow-like.me",
	recipient_tag: "ERP-ABC123",
};

const owner = { name: "Scout", appearance: { kind: "mochi" }, address: OWN };

let mounted: Awaited<ReturnType<typeof mountWithBackend>> | undefined;
afterEach(async () => {
	await mounted?.unmount();
	mounted = undefined;
});

async function show(node: ReactNode) {
	mounted = await mountWithBackend(node, backendWith([], undefined) as never);
	return mounted.container;
}

function message(mail: IBotMail) {
	return <MailMessage mail={botMailView(mail)} owner={owner as never} />;
}

async function click(element: Element | null | undefined) {
	await act(async () => (element as HTMLElement | null)?.click());
}

function button(container: HTMLElement, name: string) {
	return [...container.querySelectorAll("button")].find(
		(item) => item.getAttribute("aria-label") === name,
	);
}

function details(container: HTMLElement) {
	return container.querySelector("dl")?.textContent ?? "";
}

describe("the Mail place", () => {
	test("only an account bot with the email ability offers mail", () => {
		const account = (capabilities: string[], local = false) =>
			({ id: "bot_a", system: null, local, capabilities }) as never;
		expect(offersEmail(account(["email"]))).toBe(true);
		expect(offersEmail(account(["internet"]))).toBe(false);
		expect(offersEmail(account(["email"], true))).toBe(false);
		expect(botPanelTabs({ botId: "bot_a", bot: account(["email"]) })).toContain(
			"mail",
		);
		expect(
			botPanelTabs({ botId: "bot_a", bot: account(["internet"]) }),
		).not.toContain("mail");
	});

	test("a thread row names the others on it, its subject, plain snippet, size and unread state", async () => {
		const open = mock(() => {});
		const container = await show(
			<ul>
				<ThreadRow thread={thread} own={OWN} onOpen={open} />
			</ul>,
		);
		const row = container.querySelector("[data-slot='bot-mail-thread']");
		expect(row?.textContent).toContain("ann@example.com");
		expect(row?.textContent).not.toContain(OWN);
		expect(row?.textContent).toContain("Invoice 42");
		expect(row?.textContent).toContain("Please find attached");
		expect(row?.textContent).not.toContain("**");
		expect(row?.textContent).toContain("2");
		expect(row?.querySelector("[aria-label='2 unread']")).not.toBeNull();
		await click(row);
		expect(open).toHaveBeenCalledTimes(1);
	});
});

describe("a received mail", () => {
	test("puts the sender on top and names the bot among the recipients", async () => {
		const container = await show(message(received));
		const header = container.querySelector("header")?.textContent ?? "";
		expect(header).toContain("Ann Lee");
		expect(header).toContain("to Scout · cc Ben");
		expect(header).not.toContain(OWN);
	});

	test("lists every address, the date and the failed check behind the recipients", async () => {
		const container = await show(message(received));
		expect(container.querySelector("dl")).toBeNull();
		await click(button(container, "Show details"));
		const shown = details(container);
		expect(shown).toContain("Ann Lee <ann@example.com>");
		expect(shown).toContain(OWN);
		expect(shown).toContain("Ben <ben@example.com>");
		expect(shown).toContain("Date");
		expect(shown).toContain("not verified");
		await click(button(container, "Hide details"));
		expect(container.querySelector("dl")).toBeNull();
	});

	test("warns that an unverified sender may be spoofed", async () => {
		const container = await show(message(received));
		expect(container.textContent).toContain("could not be verified");
		const verified = await show(message({ ...received, authenticated: true }));
		expect(verified.textContent).not.toContain("could not be verified");
	});

	test("folds the mail it quotes away until asked", async () => {
		const container = await show(message(received));
		expect(container.textContent).toContain("Please find attached.");
		expect(container.textContent).not.toContain("Where is it?");
		await click(button(container, "Show the quoted mail"));
		expect(container.textContent).toContain("Where is it?");
	});

	test("shows its files with their kind and size, linked to Files, and why one wasn't kept", async () => {
		const container = await show(message(received));
		const tiles = [
			...container.querySelectorAll("[data-slot='mail-attachment']"),
		];
		expect(tiles).toHaveLength(2);
		expect(tiles[0]?.textContent).toContain("invoice.pdf");
		expect(tiles[0]?.textContent).toContain("PDF · 2.0 KiB");
		const link = tiles[0]?.querySelector("a");
		expect(link?.getAttribute("href")).toContain("/library/config/storage");
		expect(link?.getAttribute("href")).toContain("id=app1");
		expect(
			tiles[0]?.querySelector("[aria-label='Download invoice.pdf']"),
		).not.toBeNull();
		expect(tiles[1]?.textContent).toContain("not kept: too large");
		expect(tiles[1]?.querySelector("a, button")).toBeNull();
	});

	test("shows its text where the HTML can't be cleaned, as in this test DOM", async () => {
		const container = await show(
			message({
				...received,
				html_file: {
					app_id: "app1",
					path: "bot/inbox/abc/body.html",
					bytes: 10,
					sha256: "h",
					mime: "text/html",
				},
			}),
		);
		expect(container.querySelector("iframe")).toBeNull();
		expect(container.textContent).toContain("Please find attached.");
	});
});

describe("delivered to", () => {
	test("a forwarded mail shows the exact delivery tag beside the original To header", async () => {
		const container = await show(
			message({ ...tagged, to: ["scout+erp-abc123@flow-like.me"] }),
		);
		await click(button(container, "Show details"));
		const shown = details(container);
		expect(shown).toContain("scout+erp-abc123@flow-like.me");
		expect(shown).toContain("Delivered toscout+ERP-ABC123@flow-like.me");
	});

	test("a Bcc delivery names the tagged address as recipient without a To header", async () => {
		const container = await show(message({ ...tagged, to: [], cc: [] }));
		const header = container.querySelector("header")?.textContent ?? "";
		expect(header).toContain("to scout+ERP-ABC123@flow-like.me");
		await click(button(container, "Show details"));
		expect(details(container)).toContain(
			"Delivered toscout+ERP-ABC123@flow-like.me",
		);
		expect(details(container)).not.toContain("To");
	});

	test("a tagged address already in To appears once", async () => {
		const container = await show(
			message({
				...tagged,
				to: [{ name: "Accounts", email: tagged.recipient ?? "" }],
			}),
		);
		await click(button(container, "Show details"));
		expect(details(container)).toContain(
			"Accounts <scout+ERP-ABC123@flow-like.me>",
		);
		expect(details(container)).not.toContain("Delivered to");
	});
});

describe("a sent mail", () => {
	test("is signed by the bot, never flagged and shows no delivery tag", async () => {
		const container = await show(
			message({
				...tagged,
				direction: "out",
				authenticated: false,
				from: OWN,
				to: ["ann@example.com"],
				cc: [],
				text: "**Paid** today.",
				attachments: [],
			}),
		);
		const header = container.querySelector("header")?.textContent ?? "";
		expect(header).toContain("Scout");
		expect(header).toContain("to ann@example.com");
		expect(container.textContent).not.toContain("could not be verified");
		await click(button(container, "Show details"));
		const shown = details(container);
		expect(shown).toContain(`Scout <${OWN}>`);
		expect(shown).not.toContain("Delivered to");
		expect(shown).not.toContain("ERP-ABC123");
		expect(shown).not.toContain("Sender");
	});
});

describe("a folded mail", () => {
	test("is one line of who and what, and unfolds on a click", async () => {
		const unfold = mock(() => {});
		const container = await show(
			<MailMessage
				mail={botMailView(received)}
				owner={owner as never}
				folded
				onUnfold={unfold}
			/>,
		);
		const row = container.querySelector("[data-slot='mail-folded']");
		expect(row?.textContent).toContain("Ann Lee");
		expect(row?.textContent).toContain("Please find attached.");
		expect(container.querySelector("[data-slot='mail-attachment']")).toBeNull();
		await click(row);
		expect(unfold).toHaveBeenCalledTimes(1);
	});
});
