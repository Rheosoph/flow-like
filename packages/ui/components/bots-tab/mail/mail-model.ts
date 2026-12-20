import { isRecord } from "../../../lib/response-shape";
import type {
	IBotMail,
	IBotMailFile,
} from "../../../state/backend-state/bot-state";

export interface MailPerson {
	readonly name?: string;
	readonly email: string;
}

export interface MailAttachmentView {
	readonly name: string;
	readonly contentType: string;
	readonly size?: number;
	/** The kept file in the bot's workspace. */
	readonly file?: IBotMailFile;
	/** Why the file wasn't kept, e.g. "too large". */
	readonly skipped?: string;
	readonly embedded: boolean;
	readonly contentId?: string;
}

/** One mail as the reader shows it, from a thread or from the trigger that delivered it. */
export interface MailView {
	readonly id: string;
	readonly direction: "in" | "out";
	readonly at: string;
	readonly from: readonly MailPerson[];
	readonly to: readonly MailPerson[];
	readonly cc: readonly MailPerson[];
	/** The exact address a tagged mail was delivered to, when no To or Cc header names it. */
	readonly deliveredTo?: string;
	readonly subject: string;
	readonly text: string;
	readonly textFile?: IBotMailFile;
	readonly htmlFile?: IBotMailFile;
	/** The sender's domain passed SPF/DKIM; anything else may be spoofed. Sent mail always is. */
	readonly authenticated: boolean;
	readonly attachments: readonly MailAttachmentView[];
}

function text(value: unknown): string | undefined {
	return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

const NAMED_ADDRESS = /^\s*"?([^"<]*?)"?\s*<([^>]+)>\s*$/;

function person(value: unknown): MailPerson | undefined {
	if (typeof value === "string") {
		const named = NAMED_ADDRESS.exec(value);
		if (named) {
			const email = text(named[2]);
			const name = text(named[1]);
			if (!email) return undefined;
			return name ? { name, email } : { email };
		}
		const email = text(value);
		return email ? { email } : undefined;
	}
	if (!isRecord(value)) return undefined;
	const email = text(value.email);
	if (!email) return undefined;
	const name = text(value.name);
	return name && name.toLowerCase() !== email.toLowerCase()
		? { name, email }
		: { email };
}

/** Addresses as the hub stores them: objects, plain strings, "Name <email>" or one string. */
export function mailPeople(value: unknown): MailPerson[] {
	const list = Array.isArray(value) ? value : [value];
	return list.flatMap((item) => {
		const found = person(item);
		return found ? [found] : [];
	});
}

export function mailFile(value: unknown): IBotMailFile | undefined {
	if (!isRecord(value)) return undefined;
	const appId = text(value.app_id);
	const path = text(value.path);
	if (!appId || !path) return undefined;
	return {
		app_id: appId,
		path,
		bytes: typeof value.bytes === "number" ? value.bytes : 0,
		sha256: text(value.sha256) ?? "",
		mime: text(value.mime) ?? "application/octet-stream",
	};
}

export function mailAttachments(value: unknown): MailAttachmentView[] {
	if (!Array.isArray(value)) return [];
	return value.flatMap((item) => {
		if (!isRecord(item)) return [];
		const name = text(item.name);
		if (!name) return [];
		const file = mailFile(item.handle);
		const skipped = text(item.skipped);
		const contentId = text(item.content_id);
		return [
			{
				name,
				contentType:
					text(item.content_type) ?? file?.mime ?? "application/octet-stream",
				...(typeof item.size === "number" ? { size: item.size } : {}),
				...(file ? { file } : {}),
				...(skipped ? { skipped } : {}),
				embedded: item.embedded === true,
				...(contentId ? { contentId } : {}),
			},
		];
	});
}

/** "Anna <anna@example.com>", or the address alone. */
export function personAddress(person: MailPerson): string {
	return person.name ? `${person.name} <${person.email}>` : person.email;
}

export function personName(person: MailPerson): string {
	return person.name ?? person.email;
}

export function personInitials(person: MailPerson): string {
	const words = (person.name ?? person.email.split("@")[0] ?? "")
		.split(/[\s._-]+/)
		.filter(Boolean);
	const initials = words
		.slice(0, 2)
		.map((word) => word[0]?.toUpperCase() ?? "")
		.join("");
	return initials || "?";
}

function deliveredTo(
	direction: "in" | "out",
	recipient: string | undefined,
	tagged: boolean,
	to: readonly MailPerson[],
	cc: readonly MailPerson[],
): string | undefined {
	if (direction !== "in" || !recipient || !tagged) return undefined;
	return [...to, ...cc].some((entry) => entry.email === recipient)
		? undefined
		: recipient;
}

interface MailSource {
	readonly id: string;
	readonly direction: "in" | "out";
	readonly at: string;
	readonly text: string;
	readonly payload: Record<string, unknown>;
	readonly subject?: string;
}

function mailView({
	id,
	direction,
	at,
	text: body,
	payload,
	subject,
}: MailSource): MailView {
	const to = mailPeople(payload.to);
	const cc = mailPeople(payload.cc);
	const delivered = deliveredTo(
		direction,
		text(payload.recipient),
		Boolean(text(payload.recipient_tag)),
		to,
		cc,
	);
	const textFile = mailFile(payload.text_file);
	const htmlFile = mailFile(payload.html_file);
	return {
		id,
		direction,
		at,
		from: mailPeople(payload.from),
		to,
		cc,
		...(delivered ? { deliveredTo: delivered } : {}),
		subject: text(payload.subject) ?? subject ?? "",
		text: body,
		...(textFile ? { textFile } : {}),
		...(htmlFile ? { htmlFile } : {}),
		authenticated: direction === "out" || payload.authenticated === true,
		attachments: mailAttachments(payload.attachments),
	};
}

export function botMailView(mail: IBotMail): MailView {
	return mailView({
		id: mail.id,
		direction: mail.direction,
		at: mail.at,
		text: mail.text,
		payload: mail as unknown as Record<string, unknown>,
	});
}

/** The mail an email trigger carries, as its chat note received it. */
export function triggerMailView(
	id: string,
	at: string,
	payload: Record<string, unknown>,
	fallbackSubject: string,
): MailView {
	return mailView({
		id,
		direction: "in",
		at,
		text: typeof payload.text === "string" ? payload.text : "",
		payload,
		subject: fallbackSubject,
	});
}

const MARKDOWN_NOISE = /(\*\*|__|`|^#+\s|\|[-:\s|]*\||\|)/gm;

/** A thread's last words on one line, without the Markdown a bot wrote them in. */
export function plainSnippet(snippet: string): string {
	return snippet.replace(MARKDOWN_NOISE, " ").replace(/\s+/g, " ").trim();
}

/** "On Mon, … Anna wrote:" in the languages mail clients write it in; German names the sender last. */
const ATTRIBUTION =
	/^\s*(?:On|Am|Le|El|Il|Op|W dniu)\s.+(?:(?:wrote|a écrit|escribió|ha scritto|schreef|napisał\(a\)|napisał)\s*:|\sschrieb\s.*:)\s*$/i;
const REPLY_SEPARATOR =
	/^\s*(?:-{2,}\s*(?:Original Message|Ursprüngliche Nachricht|Message d'origine|Mensaje original)\s*-{2,}|_{10,})\s*$/i;

function startsQuote(lines: readonly string[], index: number): boolean {
	const line = lines[index] ?? "";
	const next = lines[index + 1] ?? "";
	if (ATTRIBUTION.test(line) || ATTRIBUTION.test(`${line} ${next}`))
		return true;
	if (REPLY_SEPARATOR.test(line)) return true;
	return (
		line.startsWith(">") &&
		lines.slice(index).every((rest) => !rest.trim() || rest.startsWith(">"))
	);
}

/**
 * A reply's own words and the earlier mail it quotes below them. A mail that is nothing but a
 * quote (a forward, say) keeps it all as its own words.
 */
export function splitQuoted(text: string): { body: string; quoted: string } {
	const lines = text.split(/\r?\n/);
	const start = lines.findIndex((_, index) => startsQuote(lines, index));
	if (start < 0) return { body: text.trimEnd(), quoted: "" };
	const body = lines.slice(0, start).join("\n").trimEnd();
	if (!body.trim()) return { body: text.trimEnd(), quoted: "" };
	return { body, quoted: lines.slice(start).join("\n").trim() };
}
