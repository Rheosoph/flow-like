import { isRecord } from "../../lib/response-shape";
import type { ConversationTrigger } from "./fold-entries";
import { type MailView, triggerMailView } from "./mail/mail-model";

export interface WebhookFacts {
	readonly contentType: string;
	readonly body: unknown;
}

function stringField(value: unknown): string | undefined {
	return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

/** The mail an email trigger carries; null for any other trigger. */
export function triggerMail(trigger: ConversationTrigger): MailView | null {
	if (trigger.source !== "email" || !isRecord(trigger.payload)) return null;
	return triggerMailView(
		trigger.id,
		trigger.createdAt,
		trigger.payload,
		trigger.title,
	);
}

/** The request a webhook trigger carries; null for any other trigger. */
export function webhookFacts(
	trigger: ConversationTrigger,
): WebhookFacts | null {
	if (
		trigger.source !== "webhook" ||
		!isRecord(trigger.payload) ||
		!("body" in trigger.payload)
	)
		return null;
	return {
		contentType: stringField(trigger.payload.content_type) ?? "",
		body: trigger.payload.body,
	};
}

export interface ChannelFacts {
	readonly provider: string;
	readonly sender: string;
}

/** Who wrote in which outside chat; null for any other trigger. */
export function channelFacts(
	trigger: ConversationTrigger,
): ChannelFacts | null {
	if (trigger.source !== "channel" || !isRecord(trigger.payload)) return null;
	const sender = isRecord(trigger.payload.sender)
		? stringField(trigger.payload.sender.name)
		: undefined;
	return {
		provider: stringField(trigger.payload.provider) ?? "",
		sender: sender ?? "",
	};
}

/** Strings as they are, anything else as indented JSON. */
export function payloadText(value: unknown): string {
	if (typeof value === "string") return value;
	try {
		return JSON.stringify(value, null, 2) ?? "";
	} catch {
		return String(value);
	}
}

/** What the hover card previews: the mail body, the webhook body, or the bot's instruction. */
export function triggerPreview(trigger: ConversationTrigger): string {
	const mail = triggerMail(trigger);
	const tagged =
		isRecord(trigger.payload) && stringField(trigger.payload.recipient_tag);
	if (mail && (tagged || mail.text.trim())) return mail.text;
	const hook = webhookFacts(trigger);
	if (hook) return payloadText(hook.body);
	return trigger.text;
}

/** The text the model reads for a trigger, the same the hosts render. */
export function triggerModelText(trigger: ConversationTrigger): string {
	let text = trigger.text.trim() ? trigger.text : trigger.title;
	if (trigger.payload !== undefined) {
		text += `\n\nPayload (${trigger.source}): ${JSON.stringify(trigger.payload)}`;
	}
	if (trigger.payloadFile) {
		text += `\n\nPayload (${trigger.source}) saved as file: ${trigger.payloadFile.path}`;
	}
	return text;
}
