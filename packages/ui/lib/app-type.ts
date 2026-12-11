import {
	AppWindowIcon,
	BookOpenTextIcon,
	BotIcon,
	ChartColumnIcon,
	ClipboardListIcon,
	DatabaseIcon,
	GraduationCapIcon,
	type LucideIcon,
	ServerCogIcon,
	ShapesIcon,
	WaypointsIcon,
	WorkflowIcon,
} from "lucide-react";
import type { CSSProperties } from "react";
import { asArray } from "./response-shape";
import { IAppType } from "./schema/app/app";
import type { IBoardListing } from "./schema/flow/board-summary";
import type { IEvent } from "./schema/flow/event";

export interface AppTypeMeta {
	label: string;
	/** One line, written for the owner picking a type in config. */
	description: string;
	icon: LucideIcon;
	/**
	 * Outline of the app's icon tile. Type is encoded by silhouette rather than
	 * colour because colour is already spoken for: topic categories own a hue
	 * each, and visibility owns the coloured status badges.
	 *
	 * Radii are percentages so a mark reads the same at 24px and 64px.
	 */
	shape: CSSProperties;
}

// Radii are percentages so a mark reads the same at 24px and 64px. Clipped
// shapes carry no radius. The clip path is the outline.
const SHAPE_AGENT: CSSProperties = { borderRadius: "50%" };
const SHAPE_INTERFACE: CSSProperties = { borderRadius: "6% 6% 34% 34%" };
const SHAPE_DATA_FOCUS: CSSProperties = {
	clipPath: "polygon(50% 0%, 100% 25%, 100% 75%, 50% 100%, 0% 75%, 0% 25%)",
};
const SHAPE_PIPELINE: CSSProperties = {
	clipPath: "polygon(0 0, 78% 0, 100% 50%, 78% 100%, 0 100%, 18% 50%)",
};
const SHAPE_ANALYTICS: CSSProperties = { borderRadius: "32% 32% 32% 0" };
const SHAPE_FORM: CSSProperties = {
	clipPath: "polygon(0 0, 74% 0, 100% 26%, 100% 100%, 0 100%)",
};
const SHAPE_AUTOMATION: CSSProperties = {
	clipPath:
		"polygon(24% 0, 76% 0, 100% 24%, 100% 76%, 76% 100%, 24% 100%, 0 76%, 0 24%)",
};
const SHAPE_SERVICE: CSSProperties = {
	clipPath: "polygon(20% 0, 100% 0, 80% 100%, 0 100%)",
};
const SHAPE_KNOWLEDGE: CSSProperties = {
	clipPath: "polygon(0 0, 100% 0, 100% 100%, 50% 82%, 0 100%)",
};
const SHAPE_LEARNING: CSSProperties = {
	clipPath: "polygon(0 0, 100% 0, 100% 64%, 50% 100%, 0 64%)",
};

/** Fallback for apps the owner has not classified yet. */
export const UNCLASSIFIED_APP_TYPE: AppTypeMeta = {
	label: "Unclassified",
	description: "No type set yet. Choose the app's main purpose.",
	icon: ShapesIcon,
	shape: { borderRadius: "22%" },
};

export const APP_TYPE_META: Record<IAppType, AppTypeMeta> = {
	[IAppType.Agent]: {
		label: "Agent",
		description: "Reacts to messages, mail or tickets and acts on its own.",
		icon: BotIcon,
		shape: SHAPE_AGENT,
	},
	[IAppType.CustomInterface]: {
		label: "Custom Interface",
		description: "A purpose-built screen people work inside.",
		icon: AppWindowIcon,
		shape: SHAPE_INTERFACE,
	},
	[IAppType.DataFocus]: {
		label: "Data App",
		description: "Models, curates, and serves structured datasets.",
		icon: DatabaseIcon,
		shape: SHAPE_DATA_FOCUS,
	},
	[IAppType.DataPipeline]: {
		label: "Data Pipeline",
		description: "Moves and transforms data between sources and destinations.",
		icon: WaypointsIcon,
		shape: SHAPE_PIPELINE,
	},
	[IAppType.Analytics]: {
		label: "Dashboards & Analytics",
		description: "Explores data through charts, queries, and reports.",
		icon: ChartColumnIcon,
		shape: SHAPE_ANALYTICS,
	},
	[IAppType.Form]: {
		label: "Form",
		description: "Collects structured input, then routes or files it.",
		icon: ClipboardListIcon,
		shape: SHAPE_FORM,
	},
	[IAppType.Automation]: {
		label: "Automation",
		description:
			"Runs a process on a schedule, on demand, or when an event occurs.",
		icon: WorkflowIcon,
		shape: SHAPE_AUTOMATION,
	},
	[IAppType.ApiService]: {
		label: "API & Service",
		description:
			"Exposes endpoints or tools for other apps and agents to call.",
		icon: ServerCogIcon,
		shape: SHAPE_SERVICE,
	},
	[IAppType.KnowledgeBase]: {
		label: "Knowledge Base",
		description: "Organizes documents and knowledge for search and retrieval.",
		icon: BookOpenTextIcon,
		shape: SHAPE_KNOWLEDGE,
	},
	[IAppType.Learning]: {
		label: "Learning & Courses",
		description:
			"Teaches a subject through lessons, practice, and assessments.",
		icon: GraduationCapIcon,
		shape: SHAPE_LEARNING,
	},
};

export function appTypeMeta(type?: IAppType | null): AppTypeMeta {
	if (!type) return UNCLASSIFIED_APP_TYPE;
	return APP_TYPE_META[type] ?? UNCLASSIFIED_APP_TYPE;
}

export function appTypeLabel(type?: IAppType | null): string {
	return appTypeMeta(type).label;
}

/** Browse order for the app type selector. */
export const APP_TYPE_ORDER: IAppType[] = [
	IAppType.Agent,
	IAppType.Automation,
	IAppType.CustomInterface,
	IAppType.ApiService,
	IAppType.DataPipeline,
	IAppType.Analytics,
	IAppType.DataFocus,
	IAppType.KnowledgeBase,
	IAppType.Form,
	IAppType.Learning,
];

const CHAT_EVENTS = new Set(["simple_chat", "discord", "telegram"]);
const FORM_EVENTS = new Set(["generic_form"]);
const AUTOMATION_EVENTS = new Set(["geolocation", "cron", "daemon", "email"]);
const SERVICE_EVENTS = new Set(["api", "rest", "mcp", "http"]);

/**
 * Best guess at an app's type from what it actually contains. Only ever used as
 * a suggestion in the config dropdown. The owner's explicit choice always
 * wins, and a guess is never persisted on its own.
 *
 * Returns null when the evidence is too thin to call, so an empty project is
 * offered a free choice instead of being labelled at random.
 */
export function detectAppType(
	boards: readonly Pick<IBoardListing, "nodeCount">[] | undefined,
	events: IEvent[] | undefined,
	pageCount: number,
	tableCount = 0,
): IAppType | null {
	const activeEvents = asArray(events).filter((event) => event.active);
	const eventTypes = new Set(activeEvents.map((event) => event.event_type));
	const hasLogic = asArray(boards).some((board) => board.nodeCount > 0);

	if (!hasLogic && pageCount === 0 && tableCount === 0) return null;

	// A chat channel does not establish that the app acts autonomously. The
	// owner can distinguish an agent from a chatbot or a knowledge search app.
	if ([...eventTypes].some((type) => CHAT_EVENTS.has(type))) return null;

	const candidates = new Set<IAppType>();
	if ([...eventTypes].some((type) => FORM_EVENTS.has(type))) {
		candidates.add(IAppType.Form);
	} else if (pageCount > 0) {
		candidates.add(IAppType.CustomInterface);
	}
	if ([...eventTypes].some((type) => AUTOMATION_EVENTS.has(type))) {
		candidates.add(IAppType.Automation);
	}
	if ([...eventTypes].some((type) => SERVICE_EVENTS.has(type))) {
		candidates.add(IAppType.ApiService);
	}
	// Mixed apps need an owner to choose their primary purpose.
	if (candidates.size > 1) return null;
	if (candidates.size === 1) return candidates.values().next().value ?? null;
	if (tableCount > 0) {
		return IAppType.DataFocus;
	}
	return null;
}
