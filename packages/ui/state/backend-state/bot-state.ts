import type { BotAppearance } from "../../components/bots/types";
import type { BarcodeDetect } from "../../components/interfaces/chat-default/chatbox/barcode-frames";
import type { IDataSensitivity } from "../../lib/data-classification";
import type {
	TeamsBotAccess,
	TeamsBotConnection,
	TeamsBotPackage,
	TeamsBotSetup,
} from "../../lib/teams-bot";
import type { IBotChannelLink } from "./bot-channels-state";
import type { IInboxApproval } from "./inbox-state";

/** Wire ids, in the order the settings list them. New bots start with `memory`; the rest stays off until switched on. */
export const BOT_CAPABILITIES = [
	"internet",
	"web_requests",
	"profile_apps",
	"selected_apps",
	"code_execution",
	"computer_use",
	"browser_use",
	"email",
	"push_notifications",
	"scheduling",
	"calendar",
	"location",
	"storage",
	"data_studio",
	"memory",
	"documents",
	"barcodes",
	"data_connections",
	"knowledge",
	"connectors",
	"channels",
	"skills",
	"workflows",
	"image_generation",
	"delegation",
	"command_line",
	"encryption",
	"webhook",
	"user_context",
	"flowpilot",
] as const;
export type BotCapability = (typeof BOT_CAPABILITIES)[number];

/** Flux's complete toolset (FlowScript, building, debugging). Fixed: only Flux and its duplicates have it. */
export const FLOWPILOT_CAPABILITY: BotCapability = "flowpilot";

/** Recalls and saves what matters from the bot's chats. FlowPilot bots always remember. */
export const MEMORY_CAPABILITY: BotCapability = "memory";

/** Capabilities that work only next to another: Workflows saves its proposals as skills. */
export const BOT_CAPABILITY_REQUIRES: Readonly<
	Partial<Record<BotCapability, BotCapability>>
> = { workflows: "skills" };

/** The capability `capability` still needs among `capabilities`, or `null`. */
export function unmetBotCapabilityRequirement(
	capability: BotCapability,
	capabilities: readonly BotCapability[],
): BotCapability | null {
	const required = BOT_CAPABILITY_REQUIRES[capability];
	return required && !capabilities.includes(required) ? required : null;
}

export const BOT_LOCATIONS = ["server", "desktop", "device"] as const;
export type BotLocation = (typeof BOT_LOCATIONS)[number];
export type BotExecutionMode = "native" | "docker";

/** Need a screen or a key only the host holds, so a bot on the server can't hold them. The
 * command line is not among them: on the server it runs in a WASIX sandbox. */
export const LOCAL_ONLY_BOT_CAPABILITIES: readonly BotCapability[] = [
	"computer_use",
	"browser_use",
	"encryption",
];

/** What a managed device can't serve; it holds every capability now, encryption included. */
export const DEVICE_UNAVAILABLE_BOT_CAPABILITIES: readonly BotCapability[] = [];

export function isBotCapabilityAvailable(
	capability: BotCapability,
	location: BotLocation,
): boolean {
	if (location === "server") {
		return !LOCAL_ONLY_BOT_CAPABILITIES.includes(capability);
	}
	if (location === "device") {
		return !DEVICE_UNAVAILABLE_BOT_CAPABILITIES.includes(capability);
	}
	return true;
}

export function botCapabilityUnavailableReason(
	capability: BotCapability,
	location: BotLocation,
): "local" | "device" | null {
	if (isBotCapabilityAvailable(capability, location)) return null;
	return location === "device" ? "device" : "local";
}

export type BotSystemKey = "general" | "flux";

/** The signed-out person on a desktop: owner of its local bots and sender of its local messages. */
export const LOCAL_OWNER_ID = "local";

/** The look each built-in bot starts with; the server gives new built-in bots the same. */
export const SYSTEM_BOT_APPEARANCES: Readonly<
	Record<BotSystemKey, BotAppearance>
> = {
	general: { kind: "pip" },
	flux: { kind: "flux" },
};

/** What a built-in bot can do while it has no row of its own; the hosts give new built-in rows the same. */
export const SYSTEM_BOT_CAPABILITIES: Readonly<
	Record<BotSystemKey, readonly BotCapability[]>
> = {
	general: ["internet", MEMORY_CAPABILITY],
	flux: [FLOWPILOT_CAPABILITY],
};

/** Bit ids. Hosts that can't run the primary try the fallbacks in order. */
export interface IBotModelPolicy {
	primary: string | null;
	fallbacks: string[];
	/** System One Bit for response decisions; absent or null disables it. */
	decision?: string | null;
}

/** Turns one person other than the owner may start on a bot in a day. */
export const REQUESTER_DAILY_TURNS = 20;
/** Turns all people other than the owner may start on a bot in a day, unless the owner changed it. */
export const DEFAULT_OTHERS_DAILY_TURNS = 100;
/** The most an owner may allow other people in a day. */
export const MAX_OTHERS_DAILY_TURNS = 5000;

export interface IBot {
	/** Also the bot's sub: records of what the bot did store this id. */
	id: string;
	owner_id: string;
	system: BotSystemKey | null;
	preset_id: string | null;
	/** Null on a built-in bot the owner never renamed; show the localized default. */
	name: string | null;
	description: string | null;
	instructions: string | null;
	appearance: BotAppearance;
	/** True when the server already holds a stored avatar picture for the current `appearance`. */
	avatar_synced?: boolean;
	model: IBotModelPolicy;
	/** Bit id of the embedding model its memory uses; unset lets the host choose. */
	embedding_model?: string | null;
	/** Bit ids of the speech-to-text, text-to-speech, image generation and vision models it pins; unset lets the host choose. */
	stt_model?: string | null;
	tts_model?: string | null;
	image_model?: string | null;
	vision_model?: string | null;
	/** Bit id of the model its sub-tasks run on; unset uses the bot's own. */
	subtask_model?: string | null;
	classification: IDataSensitivity;
	capabilities: BotCapability[];
	/** The profile whose apps `profile_apps` covers. */
	profile_id: string | null;
	location: BotLocation;
	/** Omitted by older hubs, which only run bots natively. */
	execution_mode?: BotExecutionMode;
	/** Set when `location` is `device`. */
	device_id: string | null;
	/** People who share an app with the owner find the bot and can invite it; older hubs and local bots leave it out. */
	others_can_invite?: boolean;
	/** Turns all people other than the owner may start on it in a day; older hubs and local bots leave it out. */
	others_daily_turns?: number;
	created_at: string;
	updated_at: string;
	/** Lives only on this device until it moves to an account. */
	local?: boolean;
	/** Which calendar events wake the bot; older hosts leave it out. */
	calendar_wake?: ICalendarWake;
}

export interface ICreateBotRequest {
	name: string;
	preset_id?: string | null;
	description?: string | null;
	instructions?: string | null;
	appearance: BotAppearance;
	model?: IBotModelPolicy;
	embedding_model?: string | null;
	stt_model?: string | null;
	tts_model?: string | null;
	image_model?: string | null;
	vision_model?: string | null;
	/** Bit id of the model its sub-tasks run on; unset uses the bot's own. */
	subtask_model?: string | null;
	classification?: IDataSensitivity;
	capabilities?: BotCapability[];
	profile_id?: string | null;
	location?: BotLocation;
	execution_mode?: BotExecutionMode;
	device_id?: string | null;
	others_can_invite?: boolean;
	others_daily_turns?: number;
}

/** Omitted fields stay as they are; `null` clears a nullable field. */
export interface IUpdateBotRequest {
	name?: string | null;
	description?: string | null;
	instructions?: string | null;
	appearance?: BotAppearance;
	model?: IBotModelPolicy;
	embedding_model?: string | null;
	stt_model?: string | null;
	tts_model?: string | null;
	image_model?: string | null;
	vision_model?: string | null;
	/** Bit id of the model its sub-tasks run on; unset uses the bot's own. */
	subtask_model?: string | null;
	classification?: IDataSensitivity;
	capabilities?: BotCapability[];
	profile_id?: string | null;
	location?: BotLocation;
	execution_mode?: BotExecutionMode;
	device_id?: string | null;
	others_can_invite?: boolean;
	others_daily_turns?: number;
}

export type BotPermission =
	| "read_files"
	| "write_files"
	| "read_database"
	| "write_database"
	| "invoke_api"
	| "read_team"
	| "read_boards"
	| "execute_boards"
	| "write_boards"
	| "list_events"
	| "read_events"
	| "execute_events"
	| "write_events"
	| "read_logs"
	| "read_config"
	| "read_templates"
	| "write_templates"
	| "read_courses"
	| "write_courses"
	| "read_widgets"
	| "write_widgets";

export type BotRestrictionPreset =
	| "read_only"
	| "read_and_call_events"
	| "full";

/** `null` does not narrow; an empty list allows nothing. */
export interface IBotScopes {
	files: { prefixes: string[]; read_only: boolean };
	tables?: string[] | null;
	events?: string[] | null;
	boards?: string[] | null;
}

/** What the owner lets a bot do in one app, in every chat. */
export interface IBotRestrictions {
	/** `null` keeps the owner's whole role. */
	permissions: BotPermission[] | null;
	scopes: IBotScopes;
}

export interface IBotApp {
	app_id: string;
	added_at: string;
	/** The owner's current role in the app; null once the owner is no longer a member. */
	owner_role: string | null;
	restrictions?: IBotRestrictions;
}

/** `device`: a local bot's secret, encrypted with a key kept in this device's keychain. */
export type BotSecretEncryption = "server" | "sealed" | "device";

/** Secrets are write-only: no response ever carries a value. */
export interface IBotSecretInfo {
	name: string;
	encryption: BotSecretEncryption;
	description: string | null;
	created_at: string;
	updated_at: string;
	last_used_at: string | null;
}

/** Exactly one of `value` (encrypted by the server) or `sealed` (an envelope sealed to the bot's key). */
export interface IUpsertBotSecretRequest {
	value?: string;
	sealed?: Record<string, unknown>;
	description?: string | null;
}

export const BOT_SECRET_NAME_PATTERN = /^[A-Z][A-Z0-9_]{0,63}$/;

export const BOT_LIMITS = {
	name: 64,
	description: 2000,
	instructions: 8000,
	fallbacks: 3,
	secrets: 50,
	secretValueBytes: 16 * 1024,
} as const;

/** `bot`, `profile`, `device`, `app` and `capability` come from the server's check; the rest from the client. */
export type BotMovePart =
	| "bot"
	| "profile"
	| "device"
	| "app"
	| "capability"
	| "model"
	| "look"
	| "secret";

export interface IBotMoveIssue {
	part: BotMovePart;
	/** The server's error code (`BOT_APP_UNAVAILABLE`, …) or a client check's (`BOT_MODEL_UNAVAILABLE`). */
	code: string;
	message: string;
	/** The app, profile, device, capability or model the issue is about. */
	ref_id: string | null;
}

/** What moving one local bot to the signed-in account takes along, and what blocks it. */
export interface IBotMoveReport {
	bot_id: string;
	/** Empty when nothing blocks the move. */
	issues: IBotMoveIssue[];
	apps: number;
	secrets: number;
	/** Chats that move with the bot. */
	conversations: number;
	messages: number;
	/** Chats that also hold local bots staying behind; they move once those bots do. */
	waiting_conversations: number;
	/** Messages from bots that left these chats and aren't in the account; they don't move. */
	skipped_messages: number;
}

/** The steps of a move, in the order the desktop tells them; `workspace`, `segments` and `forget_workspace` only for bots that have them. */
export const BOT_MOVE_STEPS = [
	"check",
	"import_bot",
	"update_bot",
	"apps",
	"secrets",
	"workspace",
	"conversations",
	"segments",
	"forget_conversations",
	"verify",
	"forget_workspace",
	"rebind",
	"forget_bot",
	"done",
] as const;
export type BotMoveStep = (typeof BOT_MOVE_STEPS)[number];

/** Told before each step of a move (`local-bots://move`). */
export interface IBotMoveProgress {
	bot_id: string;
	step: BotMoveStep;
	/** The export, import, forget pass, from 1; 0 before the first. */
	pass: number;
}

/** A finished move. */
export interface IMovedBot {
	/** The account's bot. */
	bot: IBot;
	/** File links and summaries that couldn't move and were left out. */
	warnings: number;
}

/** Desktop only: moves bots that live on this device to the signed-in account. */
export interface ILocalBotHost {
	/** Every bot on this computer, built-ins a signed-in list leaves out (the account has its own) included. */
	list(): Promise<IBot[]>;
	/** Checks every part of a local bot against the signed-in account without changing anything. */
	checkMove(botId: string): Promise<IBotMoveReport>;
	/**
	 * Moves the bot with its apps, secrets and chats, then removes the local copy. The account
	 * mints the bot's new id (returned) and its chats' ids; Assistant and Flux edits go onto the
	 * account's own built-ins. Refused while the check reports issues; repeating it after an
	 * interruption is safe.
	 */
	move(botId: string): Promise<IMovedBot>;
	/** Listens to the steps of moves; resolves to the function that stops listening. */
	onProgress?(
		listener: (progress: IBotMoveProgress) => void,
	): Promise<() => void>;
}

export type BotPresenceState = "online" | "offline" | "unknown";

/** Whether a host answers for an account bot right now. */
export interface IBotPresence {
	state: BotPresenceState;
	/** When a host last reported the bot; absent for server bots and bots never seen. */
	last_seen_at?: string | null;
}

/** One bot allowed to ask another without asking the person again. */
export interface IBotPermission {
	id: string;
	/** The bot that may ask. */
	from_bot_id: string;
	/** The bot that may be asked. */
	to_bot_id: string;
	granted_at: string;
	granted_by: string;
}

export interface IBotPermissions {
	/** Bots this bot may ask. */
	granted: IBotPermission[];
	/** Bots that may ask this bot. */
	received: IBotPermission[];
}

/** What the owner may answer to an approval card. */
export type BotApprovalDecision = "once" | "always" | "deny";

/** The answer for one call of a batch card, named by the call's `args_hash`. */
export interface IBotApprovalItemDecision {
	args_hash: string;
	decision: BotApprovalDecision;
}

/**
 * What an end-to-end encrypted chat needs to take an answer: the card as this device opened it,
 * and the answer entry sealed to every member, because the server can read neither.
 */
export interface ISealedApprovalAnswer {
	card: IInboxApproval;
	envelopes: Record<string, unknown>;
}

/**
 * The request body that answers a card; it lists `items` only when some call's answer differs.
 * `restOfRun` also allows every later call of the run that would ask; a refusal never carries it.
 */
export function approvalAnswerBody(
	approvalId: string,
	decision: BotApprovalDecision,
	items?: readonly IBotApprovalItemDecision[],
	sealed?: ISealedApprovalAnswer,
	restOfRun?: boolean,
) {
	return {
		approval_id: approvalId,
		decision,
		...(items?.length ? { items } : {}),
		...(restOfRun && decision !== "deny" ? { rest_of_run: true } : {}),
		...(sealed ? { card: sealed.card, envelopes: sealed.envelopes } : {}),
	};
}

/** A call the owner allowed for good: `tool` for `scope` (`*` covers every scope of the tool). */
export interface IBotToolGrant {
	tool: string;
	scope: string;
	granted_at: string;
	granted_by: string;
	/** When the grant lapses unless the bot uses it first (90 days after its last use). */
	expires_at?: string | null;
}

export type BotTurnStatus =
	| "queued"
	| "running"
	| "waiting"
	| "done"
	| "failed"
	| "cancelled";

export type BotNoteState = "open" | "closed";

export interface IBotNoteSensitivity {
	classification?: string | null;
	pii: boolean;
}

export interface IBotNoteVersion {
	version: number;
	title: string;
	status?: string | null;
	body: string;
	state: BotNoteState;
	updated_by: string;
	updated_at: number;
}

/** A bot's working note in one conversation; only the bot's owner reads it. */
export interface IBotNote {
	key: string;
	title: string;
	status?: string | null;
	body: string;
	state: BotNoteState;
	version: number;
	sensitivity: IBotNoteSensitivity;
	updated_by: string;
	created_at: number;
	updated_at: number;
	/** Newest first; only on a single note read. */
	history?: IBotNoteVersion[];
}

/** What a message shows of a note: everyone sees the title and status, never the body. */
export interface IBotNoteRef {
	key: string;
	version: number;
	title: string;
	status?: string | null;
	closed?: boolean;
}

export interface IBotNoteWrite {
	title?: string;
	status?: string;
	body?: string;
	state?: BotNoteState;
	expected_version?: number;
}

/** A turn a bot works on without a chat window (`bot-host://turn`). */
export interface IBotTurn {
	/** Also the run id. */
	id: string;
	bot_id: string;
	conversation_id: string;
	status: BotTurnStatus;
	started_at?: string | null;
	finished_at?: string | null;
	error_code?: string | null;
	/** The approval card a `waiting` turn sleeps on. */
	reply_message_id?: string | null;
	/** What the bot says it is doing right now. */
	status_text?: string | null;
	updated_at?: string;
}

/** Desktop only: the turns the bot host works on, for bots on this computer and account bots that run here. */
export interface IBotTurnHost {
	list(): Promise<IBotTurn[]>;
	/** Called whenever a turn changes state; resolves to the function that stops listening. */
	subscribe(listener: (turn: IBotTurn) => void): Promise<() => void>;
	/** Ends the turn without a reply. */
	cancel(turn: IBotTurn): Promise<void>;
}

/** The inbox key an encryption bot holds on the host that runs it. */
export interface IBotEncryptionStatus {
	enabled: boolean;
	key_id?: string | null;
	fingerprint?: string | null;
	/** Whether the public key is in the key directory. */
	published: boolean;
	/** The host that holds the private key. */
	host_id: string;
}

/** Desktop only: end-to-end encryption keys of account bots that run here. */
export interface IBotEncryptionHost {
	status(botId: string): Promise<IBotEncryptionStatus>;
	/** Publishes a new key and revokes the old one; earlier messages still open. */
	rotate(botId: string): Promise<IBotEncryptionStatus>;
}

/** Positions are fractions of the associated image, before or after resizing. */
export interface IBotInteractionPoint {
	x: number;
	y: number;
}

export interface IBotInteractionRect extends IBotInteractionPoint {
	width: number;
	height: number;
}

export interface IBotInteractionObservation {
	captured_at_ms: number;
	width: number;
	height: number;
	pointer: {
		position: IBotInteractionPoint;
		source: "observed" | "dispatched";
	} | null;
	focus: { label: string; bounds: IBotInteractionRect | null } | null;
	action: {
		/** Action name only; never typed text or key values. */
		kind: string;
		phase: "running" | "completed" | "failed";
		at_ms: number;
		target: IBotInteractionPoint | null;
		target_bounds: IBotInteractionRect | null;
	} | null;
	mapping: { x: number; y: number; width: number; height: number } | null;
}

/** What the bot panel's Computer tab shows: the latest picture of the bot's browser or screen. */
export interface IBotComputerView {
	state: "asleep" | "active";
	kind: "browser" | "computer" | null;
	/** The page address for a browser. */
	caption: string | null;
	/** A `data:` URL of the picture. */
	image: string | null;
	age_ms: number | null;
	observation?: IBotInteractionObservation | null;
	/** The owner has paused the bot's computer calls. */
	taken_over?: boolean;
	/** The owner can drive the picture with mouse and keyboard (device bots with a screen). */
	can_control?: boolean;
	/** Pixels of `image`; input positions are in these. */
	width?: number | null;
	height?: number | null;
	/** A refusal since the last read, such as input the device could not apply. */
	notice?: string | null;
}

/** One mouse or keyboard event for a taken-over screen; positions are pixels of the picture. */
export type IBotInputEvent =
	| { type: "pointer_move"; x: number; y: number }
	| {
			type: "pointer_down" | "pointer_up";
			x: number;
			y: number;
			button: "left" | "middle" | "right";
	  }
	| { type: "scroll"; x: number; y: number; dx: number; dy: number }
	| { type: "key"; chord: string }
	| { type: "text"; text: string };

/** Credentials to watch a bot's computer over the hub's signaling server (`POST realtime/bot-screens`). */
export interface IBotScreenAccess {
	jwt: string;
	room: string;
	topic: string;
	/** Newest first; the first key seals, any listed key opens. */
	keys: { id: string; key: string }[];
	signaling_servers: string[];
	ice_servers?: {
		urls: string | string[];
		username?: string;
		credential?: string;
	}[];
	/** Unix seconds. */
	ice_expires_at?: number;
	/** Unix seconds; the JWT ends here. */
	expires_at: number;
}

/** How far a live connection to a bot's computer has come. */
export type IBotComputerStatus =
	| "connecting"
	| "live"
	| "asleep"
	| "unreachable"
	/** Desktop computers answered, but none was paired with this device by QR code. */
	| "unpaired";

export interface IBotComputerUpdate {
	status: IBotComputerStatus;
	/** Absent while connecting or unreachable. */
	view?: IBotComputerView;
	/** Why the computer is unreachable, when known. */
	error?: string;
	/** For `unpaired`: the computer this device was paired with before it forgot this one. */
	host_label?: string;
}

/** A pairing code the desktop shows for another device to scan. */
export interface IBotScreenPairingCode {
	link: string;
	/** Unix seconds. */
	expires_at: number;
	host_label: string;
}

/** A device that may watch this desktop's bots. */
export interface IBotPairedScreenDevice {
	key_id: string;
	label: string;
	fingerprint: string;
	/** Unix seconds. */
	paired_at: number;
}

/** Pairing other devices with the desktop that runs the bots (QR code). */
export interface IBotScreenPairing {
	start(): Promise<IBotScreenPairingCode>;
	list(): Promise<IBotPairedScreenDevice[]>;
	remove(keyId: string): Promise<void>;
	/** Calls back when a device completes pairing; returns the unsubscribe. */
	onPaired(
		listener: (device: { key_id: string; label: string }) => void,
	): () => void;
}

/**
 * The browser and screen of a bot: read straight from this computer's bots (desktop), over a live
 * connection to the desktop app that runs the bot (any app), and, on the desktop, device bots over
 * the encrypted device tunnel (pass the bot's `device_id`). Only device bots and bots watched
 * remotely take `input`; a local bot's owner uses their own mouse and keyboard while taken over.
 */
export interface IBotComputerHost {
	/** True when the host reaches device bots itself; otherwise the pane shows device bots as desktop only. */
	readonly devices?: boolean;
	view(botId: string, deviceId?: string | null): Promise<IBotComputerView>;
	/** Pushes the view and connection status as they change; hosts without it are polled with `view`. */
	watch?(
		botId: string,
		deviceId: string | null | undefined,
		listener: (update: IBotComputerUpdate) => void,
	): () => void;
	/** Asks a watched bot's connection to look again now instead of at its next scheduled try. */
	retry?(botId: string, deviceId?: string | null): void;
	/** Pins the computer of a pairing link (QR) so this device may watch the bot there. */
	pairScreen?(botId: string, link: string): Promise<void>;
	/** Forgets the computer this device watches the bot on, so it has to be paired again. */
	forgetScreen?(botId: string): Promise<void>;
	/** Present where this app runs the bots: lets other devices pair with it. */
	readonly pairing?: IBotScreenPairing;
	/** Reads QR codes natively where the webview has no `BarcodeDetector`. */
	readonly scanBarcodes?: BarcodeDetect;
	/** Closes the bot's browser and stops the mouse and keyboard action in flight. */
	stop(botId: string, deviceId?: string | null): Promise<void>;
	/** Pauses the bot's computer calls; they fail with `taken_over` until `handBack`. */
	takeOver(botId: string, deviceId?: string | null): Promise<void>;
	handBack(botId: string, deviceId?: string | null): Promise<void>;
	input(
		botId: string,
		event: IBotInputEvent,
		deviceId?: string | null,
	): Promise<void>;
}

/** A bot's own hidden app: its files and databases (and, with the memory phase, its memory). */
export interface IBotWorkspace {
	app_id: string;
}

/** The picture of a bot's current look, which push notifications show as its avatar. */
export interface IBotAvatar {
	/** Null until a picture of the current look was uploaded. */
	url: string | null;
}

export type BotConnectorKind = "mcp" | "oauth" | "caldav";
export type BotConnectorPolicy = "read" | "ask" | "never";
export type BotConnectorAuth =
	| { type: "none" }
	| { type: "secret"; name: string }
	| { type: "oauth"; provider_id: string }
	| { type: "basic"; username: string }
	/** Signed in at the MCP server's own authorization server. */
	| { type: "mcp_oauth"; issuer: string };

/** One calendar a CalDAV account offers, as the last discovery saw it. */
export interface IBotConnectorCalendar {
	url: string;
	name: string;
	color?: string | null;
	writable: boolean;
}

/** One tool of an MCP server as the last refresh saw it. */
export interface IBotConnectorTool {
	name: string;
	description: string;
	read_only_hint?: boolean | null;
	destructive_hint?: boolean | null;
	schema_hash: string;
}

/** An MCP server or OAuth account attached to a bot. No response carries a sign-in. */
export interface IBotConnector {
	id: string;
	bot_id: string;
	kind: BotConnectorKind;
	label: string;
	provider_id?: string | null;
	url?: string | null;
	auth: BotConnectorAuth;
	has_grant: boolean;
	scopes: string[];
	default_policy: BotConnectorPolicy;
	/** Tool name (`read` / `write` for an account) to policy. */
	tool_policies: Record<string, BotConnectorPolicy>;
	tools_snapshot: IBotConnectorTool[];
	/** Each tool's `schema_hash` when the owner last set or confirmed its policy. */
	confirmed_hashes?: Record<string, string>;
	/** CalDAV: the calendar the bot uses. */
	calendar_url?: string | null;
	/** CalDAV: the calendars the last discovery found. */
	calendars?: IBotConnectorCalendar[];
	updated_at: string;
}

export interface ICreateBotConnectorRequest {
	kind: BotConnectorKind;
	label: string;
	url?: string;
	auth?: BotConnectorAuth;
	/** The stored sign-in handle of an account (`fl_oauth_…`), or a CalDAV password; never returned. */
	grant?: string;
	scopes?: string[];
	/** CalDAV: the calendar to use; the host picks the first writable one when absent. */
	calendar_url?: string;
	default_policy?: BotConnectorPolicy;
}

export interface IUpdateBotConnectorRequest {
	label?: string;
	calendar_url?: string;
	default_policy?: BotConnectorPolicy;
	tool_policies?: Record<string, BotConnectorPolicy>;
	grant?: string;
	scopes?: string[];
	/** Tools whose changed schema the owner has looked at and accepts. */
	confirm_tools?: string[];
}

/** Signs an MCP server in with OAuth: `label` and `url` for a new one, `connector_id` again. */
export interface IConnectorSignInRequest {
	connector_id?: string;
	label?: string;
	url?: string;
	/** Only for a server that lets no client register itself. */
	client_id?: string;
	default_policy?: BotConnectorPolicy;
}

/** A started connector sign-in: where the person signs in, and the host's sealed record. */
export interface IConnectorSignIn {
	authorize_url: string;
	pending: string;
	issuer: string;
	scopes: string[];
}

/** An account the person connected, as the picker lists it. */
export interface IConnectedAccount {
	/** Stored on the connector as `grant`; empty where the device keeps the sign-in itself. */
	handle: string;
	provider_id: string | null;
	scopes: string[];
	state: string;
}

/** A bot webhook's metadata; its stored path does not contain the secret. */
export interface IBotWebhook {
	id: string;
	bot_id: string;
	name: string;
	/** What the bot should do with each call. */
	instruction: string;
	enabled: boolean;
	/** Call it with POST under the API base. */
	path: string;
	created_at: string;
	last_called_at?: string | null;
}

/** A new or rotated webhook with the only copy of its credentials. */
export interface IIssuedBotWebhook {
	webhook: IBotWebhook;
	/** Send in X-Flow-Like-Webhook-Secret, as a bearer token, or in the secret URL parameter. */
	secret: string;
	/** Optional key for `X-Flow-Like-Signature: sha256=<hmac of the body>`. */
	signing_key: string;
}

/** A bot's own mail address on the platform's mail domain. */
export interface IBotMailAddress {
	/** Whether this server receives email at all. */
	configured: boolean;
	domain?: string | null;
	address?: string | null;
	alias?: string | null;
	/** The bot has the email ability on. */
	enabled: boolean;
}

export interface IBotMailAvailability {
	available: boolean;
	reason?: string | null;
}

/** Where a bot about to be created would get its address. */
export interface IBotMailDomain {
	/** Whether this server receives email at all. */
	configured: boolean;
	domain?: string | null;
}

/** One mail thread of a bot; its mails live in the owner's chat with the bot. */
export interface IBotMailThread {
	id: string;
	subject: string;
	participants: string[];
	last_message_at: string;
	last_snippet?: string | null;
	message_count: number;
	/** Received mails newer than the owner's read marker of the chat holding them. */
	unread: number;
	created_at: string;
}

export interface IMailAddress {
	name?: string | null;
	email?: string | null;
}

/** A file the mail left in the bot's workspace. */
export interface IBotMailFile {
	app_id: string;
	/** Relative to the workspace's upload root. */
	path: string;
	bytes: number;
	sha256: string;
	mime: string;
}

export interface IBotMailAttachment {
	name: string;
	content_type: string;
	size: number;
	/** The file in the bot's workspace; open it in Files. */
	handle?: IBotMailFile;
	skipped?: string;
	/** Shown inside the HTML body through `cid:` rather than attached. */
	embedded?: boolean;
	content_id?: string | null;
}

export interface IBotMail {
	id: string;
	seq?: number | null;
	direction: "in" | "out";
	at: string;
	from: IMailAddress[] | string;
	to: IMailAddress[] | string[];
	cc: IMailAddress[] | string[];
	/** The SMTP delivery address can differ from the visible To header. */
	recipient?: string | null;
	recipient_tag?: string | null;
	subject: string;
	text: string;
	/** False when the sender could not be verified. */
	authenticated: boolean;
	attachments: IBotMailAttachment[];
	/** The whole plain text, when `text` is shortened. */
	text_file?: IBotMailFile | null;
	/** The HTML body of a received mail that had one. */
	html_file?: IBotMailFile | null;
}

export interface IBotMailThreadView {
	thread: IBotMailThread;
	mails: IBotMail[];
}

export type BotTaskKind = "once" | "cron" | "place" | "event";

export type IBotTaskSummary = Pick<
	IBotTask,
	"id" | "bot_id" | "title" | "enabled"
>;

/** A task a bot runs for its owner at a time: once or on a cron schedule in a time zone. */
export interface IBotTask {
	monitoring?: boolean;
	id: string;
	bot_id: string;
	/** `event` is an event of the bot's own calendar; its `next_run_at` is its next wake-up. */
	kind: BotTaskKind;
	/** The circle a place task watches; set only when `kind` is `place`. */
	place?: IBotTaskPlace | null;
	/** The calendar event of an event task; its `cron` and `tz` make it repeat. */
	event?: IBotTaskEvent | null;
	/** RFC 3339 time of a once task. */
	at?: string | null;
	/** Five-field cron expression of a cron task. */
	cron?: string | null;
	/** IANA time zone of the cron expression. */
	tz?: string | null;
	instruction: string;
	title: string;
	next_run_at?: string | null;
	last_run_at?: string | null;
	enabled: boolean;
	created_by: "bot" | "owner";
	created_at: string;
	/** The group or chat the task fires in; none fires in the owner's chat with the bot. */
	conversation?: IBotTaskConversation | null;
}

/** What a place task watches: the owner's phone reports arriving at or leaving the circle. */
export interface IBotTaskPlace {
	latitude: number;
	longitude: number;
	radius_m: number;
	on: "enter" | "exit" | "both";
	label: string;
	/** True fires on every crossing; false fires once. */
	repeat: boolean;
	/** RFC 3339 time after which the place is no longer watched. */
	until?: string | null;
}

/** Where a task scheduled outside the owner's chat fires. */
export interface IBotTaskConversation {
	id: string;
	kind: "group" | "direct";
	/** The group's name, when it has one. */
	title?: string | null;
}

/** An event task needs `event` and a title; a `cron` makes it repeat in `tz`. */
export interface ICreateBotTaskRequest {
	monitoring?: boolean;
	kind: "once" | "cron" | "event";
	at?: string;
	cron?: string;
	tz?: string;
	instruction: string;
	title?: string;
	event?: IBotTaskEvent;
}

export interface IUpdateBotTaskRequest {
	monitoring?: boolean;
	at?: string;
	cron?: string;
	tz?: string;
	instruction?: string;
	title?: string;
	/** Pausing keeps the task; resuming computes its next run from now. */
	enabled?: boolean;
	/** The whole new event of an event task; leaving out `wake` clears its own wake-up. */
	event?: IBotTaskEvent;
}

/** An event's own wake-up, overriding the bot's calendar settings for it. */
export interface IEventWake {
	/** False never wakes the bot for the event; true wakes it even while the bot's wake-ups are off. */
	enabled: boolean;
	/** Minutes before the start, at most 4; empty uses the bot's offsets. */
	offsets_minutes?: number[];
}

/** The connected-calendar event an event task keeps wake-ups for. */
export interface IExternalEventRef {
	connector_id: string;
	/** `google` or `microsoft`. */
	provider: string;
	calendar_id: string;
	event_id: string;
}

/** Mirrors `TaskEvent` of the Rust contracts. */
export interface IBotTaskEvent {
	/** RFC 3339 start of the event, or of its first occurrence when it repeats. */
	starts_at: string;
	ends_at?: string | null;
	/** `starts_at` is the start of its first day in the task's `tz`. */
	all_day?: boolean;
	location?: string | null;
	/** None follows the bot's calendar settings. */
	wake?: IEventWake | null;
	/** The offsets in effect, largest first; the host works them out and ignores what a client sends. */
	wake_offsets?: number[];
	external?: IExternalEventRef | null;
	/** The event's page at its provider. */
	link?: string | null;
}

/** Which calendar events wake a bot and how long before they start. */
export interface ICalendarWake {
	/** Off by default; an event's own wake-up works while this is off. */
	enabled: boolean;
	/** Minutes before the start, largest first; one to four of them, each up to a week. */
	offsets_minutes: number[];
	/** Wakes for the bot's own events. */
	internal: boolean;
	/** Wakes for events of the connected calendars. */
	external: boolean;
	/** When not empty, wakes only for events whose title or location contains one of these. */
	only_matching: string[];
	/** Never wakes for events whose title or location contains one of these. */
	skip_matching: string[];
	skip_all_day: boolean;
	/** A wake-up that finds nothing to do ends without a message. */
	quiet: boolean;
}

/** What is missing stays. */
export type IUpdateCalendarWake = Partial<ICalendarWake>;

/** A bot's private calendar subscription: the link calendar apps subscribe to and what it shows. */
export interface ICalendarFeed {
	/** The private https link; anyone who has it can read the feed. */
	url: string;
	/** The same link as `webcal://`, which opens the system calendar app. */
	webcal_url: string;
	include_events: boolean;
	include_tasks: boolean;
	include_memories: boolean;
	include_notes: boolean;
	created_at: string;
	last_fetched_at?: string | null;
}

/** What is missing stays; a new feed starts with events and tasks. */
export type IUpdateCalendarFeed = Partial<
	Pick<
		ICalendarFeed,
		"include_events" | "include_tasks" | "include_memories" | "include_notes"
	>
>;

export const DEFAULT_CALENDAR_WAKE: ICalendarWake = {
	enabled: false,
	offsets_minutes: [15],
	internal: true,
	external: true,
	only_matching: [],
	skip_matching: [],
	skip_all_day: true,
	quiet: true,
};

/** `bot` is the bot's own calendar, `external` a connected Google or Microsoft calendar. */
export type CalendarEntrySource = "bot" | "external";

export interface ICalendarEntryWake {
	/** Minutes before the start, largest first. */
	offsets_minutes: number[];
	/** The event has its own wake-up instead of the bot's settings. */
	own: boolean;
	next_at?: string | null;
}

/** One occurrence of an event in a calendar listing. */
export interface ICalendarEntry {
	/** The event task's id, or an encoded external event (`ext.<provider>.<connector>.<hex>.<hex>`). */
	id: string;
	source: CalendarEntrySource;
	title: string;
	/** RFC 3339 start of this occurrence. */
	starts_at: string;
	ends_at?: string | null;
	all_day?: boolean;
	location?: string | null;
	/** The instruction of a bot event, the description of an external one. */
	notes?: string | null;
	connector_id?: string | null;
	/** The connector's label for an external entry. */
	calendar?: string | null;
	link?: string | null;
	recurring?: boolean;
	/** The event task behind the entry: the event itself, or an external event's wake-up row. */
	task_id?: string | null;
	/** None when the entry wakes nobody. */
	wake?: ICalendarEntryWake | null;
}

/** A connected calendar a listing read, with why it could not when it failed. */
export interface ICalendarSource {
	connector_id: string;
	label: string;
	provider: string;
	error?: string | null;
}

export interface ICalendarRange {
	from: string;
	to: string;
	/** Earliest first. */
	entries: ICalendarEntry[];
	sources: ICalendarSource[];
}

export type BotSkillStatus = "active" | "pending" | "disabled";

/** Guidance the owner installed on a bot. Only an active skill reaches the bot. */
export interface IBotSkill {
	id: string;
	bot_id: string;
	/** Lowercase letters, digits and single hyphens. */
	name: string;
	description: string;
	/** Markdown instructions. */
	body: string;
	/** `owner`, `import`, `bot_proposed` or `package:<id>@<version>`. */
	source: string;
	status: BotSkillStatus;
	/** Package node names the skill's instructions call. */
	tools: string[];
	updated_at?: string;
}

export interface ICreateBotSkillRequest {
	name: string;
	description: string;
	body: string;
	tools?: string[];
}

export interface IUpdateBotSkillRequest {
	description?: string;
	body?: string;
	tools?: string[];
}

export interface IBotTurnWarmOptions {
	/** The chat's selected model, as the turn will receive it. */
	modelId?: string;
	embeddingModelId?: string;
	/** The turn will be a spoken one. */
	liveCall?: boolean;
}

export interface IBotState {
	/** Recent turns across this person's hosts, for mobile status surfaces. */
	getMobileStatus?(): Promise<IBotTurn[]>;
	/** Present where bots can also live on this device (desktop). Signed out, every bot is local. */
	readonly local?: ILocalBotHost;
	/** Present on the desktop, which runs bots without a chat window. */
	readonly turns?: IBotTurnHost;
	/** Present on the desktop, which holds the keys of its encryption bots. */
	readonly encryption?: IBotEncryptionHost;
	/** Shows what a bot does in a browser or on the screen: the desktop reads its own bots, any app watches a desktop bot live. */
	readonly computer?: IBotComputerHost;
	/** Credentials to watch a bot's computer live; absent where the app has no account session. */
	getScreenAccess?(): Promise<IBotScreenAccess>;
	/**
	 * Prepares the bot's next turn while the person types or speaks, at no model cost: caches only,
	 * no model request, message or run. Present where the turn runs on this device (desktop);
	 * failures are silent.
	 */
	warmTurn?(
		botId: string,
		conversationId: string,
		options?: IBotTurnWarmOptions,
	): Promise<void>;
	/** Per bot id, for the account's bots. Absent where the hub has no presence. */
	getPresence?(): Promise<Record<string, IBotPresence>>;
	/** Standing grants of one bot: whom it may ask and who may ask it. */
	listPermissions(botId: string): Promise<IBotPermissions>;
	/** Lets `fromBotId` ask `toBotId` without asking the person; repeating returns the first grant. Both bots live in the same place. */
	grantPermission(fromBotId: string, toBotId: string): Promise<IBotPermission>;
	/** Takes the grant back; none is not an error. */
	revokePermission(fromBotId: string, toBotId: string): Promise<void>;
	/** Standing tool approvals of a bot ("Always allow" / "Don't ask again"), kept with the bot. */
	listToolGrants?(botId: string): Promise<IBotToolGrant[]>;
	/** Repeating returns the first grant. */
	putToolGrant?(
		botId: string,
		tool: string,
		scope: string,
	): Promise<IBotToolGrant>;
	/** Takes the grant back; none is not an error. */
	deleteToolGrant?(botId: string, tool: string, scope: string): Promise<void>;
	/**
	 * Answers the approval card a parked turn sleeps on; the turn runs again unless it was denied.
	 * On a batch card `decision` covers every call that `items` does not list. `restOfRun` also
	 * allows every later call of that run that would ask.
	 */
	answerApproval?(
		botId: string,
		turnId: string,
		approvalId: string,
		decision: BotApprovalDecision,
		items?: readonly IBotApprovalItemDecision[],
		sealed?: ISealedApprovalAnswer,
		restOfRun?: boolean,
	): Promise<void>;
	/** Scheduled tasks of a bot with the scheduling capability, soonest first. */
	listTasks?(botId: string): Promise<IBotTask[]>;
	/** Missing keys are unavailable. An empty list means the bot has no scheduled tasks. */
	listTaskSummaries?(botIds: string[]): Promise<Map<string, IBotTaskSummary[]>>;
	createTask?(botId: string, request: ICreateBotTaskRequest): Promise<IBotTask>;
	updateTask?(
		botId: string,
		taskId: string,
		request: IUpdateBotTaskRequest,
	): Promise<IBotTask>;
	deleteTask?(botId: string, taskId: string): Promise<void>;
	/** Which calendar events wake the bot; the defaults while it never changed them. */
	getCalendarWake?(botId: string): Promise<ICalendarWake>;
	/** Saves the change and re-plans the wake-ups of every event of the bot. */
	setCalendarWake?(
		botId: string,
		update: IUpdateCalendarWake,
	): Promise<ICalendarWake>;
	/** The subscription link of the bot's calendar; null while there is none and for bots that live only on this device. */
	getCalendarFeed?(botId: string): Promise<ICalendarFeed | null>;
	/** Creates the link on the first call, later changes what it shows and keeps it. */
	updateCalendarFeed?(
		botId: string,
		update: IUpdateCalendarFeed,
	): Promise<ICalendarFeed>;
	/** A new link; the old one stops working, so calendars subscribed to it stop updating. */
	rotateCalendarFeed?(botId: string): Promise<ICalendarFeed>;
	/** Removes the link. */
	deleteCalendarFeed?(botId: string): Promise<void>;
	/** The bot's own events and its connected calendars between two RFC 3339 times, at most 92 days apart. */
	listCalendar?(
		botId: string,
		from: string,
		to: string,
	): Promise<ICalendarRange>;
	/** Skills of a bot with the skills capability, by name; absent where skills are not kept. */
	listSkills?(botId: string): Promise<IBotSkill[]>;
	/** A skill the person wrote: active at once. */
	createSkill?(
		botId: string,
		request: ICreateBotSkillRequest,
	): Promise<IBotSkill>;
	updateSkill?(
		botId: string,
		skillId: string,
		request: IUpdateBotSkillRequest,
	): Promise<IBotSkill>;
	/** Pending or disabled to active: the bot sees it from its next turn. */
	approveSkill?(botId: string, skillId: string): Promise<IBotSkill>;
	disableSkill?(botId: string, skillId: string): Promise<IBotSkill>;
	deleteSkill?(botId: string, skillId: string): Promise<void>;
	/**
	 * Pins a registry package to the bot's workspace and saves the skills it ships as pending.
	 * Refused (409) when the package needs capabilities the bot does not have.
	 */
	installSkillPackage?(
		botId: string,
		packageId: string,
		version?: string,
	): Promise<IBotSkill[]>;
	/** A zipped skill folder (SKILL.md plus references); the skill starts pending. */
	importSkill?(botId: string, zip: Uint8Array): Promise<IBotSkill>;
	/** MCP servers and accounts attached to the bot. */
	listConnectors?(botId: string): Promise<IBotConnector[]>;
	createConnector?(
		botId: string,
		request: ICreateBotConnectorRequest,
	): Promise<IBotConnector>;
	updateConnector?(
		botId: string,
		connectorId: string,
		request: IUpdateBotConnectorRequest,
	): Promise<IBotConnector>;
	deleteConnector?(botId: string, connectorId: string): Promise<void>;
	/** Asks the MCP server for its tools and keeps the list with the connector. */
	refreshConnector?(botId: string, connectorId: string): Promise<IBotConnector>;
	/**
	 * Opens the sign-in of an MCP server at its own authorization server. The connector is
	 * attached (or signed in again) when the redirect returns.
	 */
	signInConnector?(
		botId: string,
		request: IConnectorSignInRequest,
	): Promise<IConnectorSignIn>;
	/** Finishes a connector sign-in with the code its redirect returned. */
	finishConnectorSignIn?(
		botId: string,
		pending: string,
		state: string,
		code: string,
	): Promise<IBotConnector>;
	/** The accounts the person connected, to attach to a bot. */
	listConnectedAccounts?(): Promise<IConnectedAccount[]>;
	/** The bot's own mail address; absent where bots have no mail domain. */
	getMailAddress?(botId: string): Promise<IBotMailAddress>;
	checkMailAddress?(
		botId: string,
		alias: string,
	): Promise<IBotMailAvailability>;
	claimMailAddress?(botId: string, alias: string): Promise<IBotMailAddress>;
	releaseMailAddress?(botId: string): Promise<void>;
	/** The address domain of a bot created next; not configured where it would live on this device. */
	getNewBotMailDomain?(): Promise<IBotMailDomain>;
	checkNewBotMailAddress?(alias: string): Promise<IBotMailAvailability>;
	listMailThreads?(botId: string): Promise<IBotMailThread[]>;
	getMailThread?(botId: string, threadId: string): Promise<IBotMailThreadView>;
	/** Webhooks of an account bot; absent where bots have no public URL. */
	listWebhooks?(botId: string): Promise<IBotWebhook[]>;
	createWebhook?(
		botId: string,
		request: { name: string; instruction?: string },
	): Promise<IIssuedBotWebhook>;
	/** The old secret stops working at once. */
	rotateWebhook?(botId: string, hookId: string): Promise<IIssuedBotWebhook>;
	deleteWebhook?(botId: string, hookId: string): Promise<void>;
	/** The full URL of a webhook on the hub its bot lives on. */
	webhookUrl?(botId: string, webhook: IBotWebhook): Promise<string>;
	/** Microsoft Teams connection of an account bot; absent where the hub has no Teams support. */
	getTeams?(botId: string): Promise<TeamsBotConnection>;
	setupTeams?(botId: string, input: TeamsBotSetup): Promise<TeamsBotConnection>;
	getTeamsPackage?(botId: string): Promise<TeamsBotPackage>;
	rotateTeamsSecret?(botId: string): Promise<TeamsBotConnection>;
	disconnectTeams?(botId: string): Promise<TeamsBotConnection>;
	getTeamsAccess?(botId: string): Promise<TeamsBotAccess>;
	/** Chats outside people reached the bot from, newest first. */
	listChannelLinks?(botId: string): Promise<IBotChannelLink[]>;
	/** Removes the link; its room stays and the next message opens a new one. */
	deleteChannelLink?(botId: string, linkId: string): Promise<void>;
	/** Creates the workspace on first use; repeating it returns the same app. Refused for Flux for now. */
	getWorkspace?(botId: string): Promise<IBotWorkspace>;
	/** The bot's notes in one conversation, without history; owner only. */
	listNotes?(botId: string, conversationId: string): Promise<IBotNote[]>;
	/** With history. */
	getNote?(
		botId: string,
		conversationId: string,
		key: string,
	): Promise<IBotNote>;
	/** Rejects with a 409 error when `expected_version` is stale. */
	updateNote?(
		botId: string,
		conversationId: string,
		key: string,
		write: IBotNoteWrite,
	): Promise<IBotNote>;
	/** The picture of an account bot's current look; absent where nothing pushes notifications. */
	getAvatar?(botId: string): Promise<IBotAvatar>;
	/** Uploads `image`, a data URL of `appearance`; refused when the bot looks different now. */
	putAvatar?(
		botId: string,
		appearance: BotAppearance,
		image: string,
	): Promise<IBotAvatar>;
	/**
	 * A new custom bot with the same name (marked as a copy), look, texts, model, classification,
	 * abilities, location and attached apps. Never secrets, workspace, memory or history.
	 */
	cloneBot?(botId: string): Promise<IBot>;
	/** The caller's bots, built-in bots first. Creates missing built-in bots on the way. */
	listBots(): Promise<IBot[]>;
	getBot(botId: string): Promise<IBot>;
	createBot(request: ICreateBotRequest): Promise<IBot>;
	updateBot(botId: string, request: IUpdateBotRequest): Promise<IBot>;
	/** Refused for built-in bots. */
	deleteBot(botId: string): Promise<void>;
	listBotApps(botId: string): Promise<IBotApp[]>;
	/** The owner must be a member of the app; the app itself is not asked. */
	attachBotApp(botId: string, appId: string): Promise<void>;
	detachBotApp(botId: string, appId: string): Promise<void>;
	setBotAppRestrictions?(
		botId: string,
		appId: string,
		restrictions: IBotRestrictions,
	): Promise<IBotRestrictions>;
	listBotSecrets(botId: string): Promise<IBotSecretInfo[]>;
	upsertBotSecret(
		botId: string,
		name: string,
		request: IUpsertBotSecretRequest,
	): Promise<IBotSecretInfo>;
	deleteBotSecret(botId: string, name: string): Promise<void>;
}
