"use client";

import { useTranslation } from "@flow-like/locales";
import {
	ActivityIcon,
	CalendarClockIcon,
	ChevronDownIcon,
	CircleDotIcon,
	Clock3Icon,
	ExternalLinkIcon,
	LanguagesIcon,
	type LucideIcon,
	MapPinIcon,
	MonitorSmartphoneIcon,
	UserRoundIcon,
} from "lucide-react";
import { lazy, useState } from "react";
import {
	AVAILABILITY_STATUSES,
	type AvailabilityStatus,
} from "../../lib/availability";
import { isRecord } from "../../lib/response-shape";
import { cn } from "../../lib/utils";
import type {
	IUserContextResponse,
	UserContextField,
} from "../../state/backend-state/inbox-state";
import { useCoordinates } from "./bot-memory-facets";
import { MapFrame } from "./bot-memory-map-frame";
import { memoryFormat } from "./bot-memory-model";
import {
	type SharedLocation,
	distanceLabel,
	languageName,
	locationMapUrl,
	sharedLocation,
	timeOfDay,
} from "./user-context-values";

const ContextMap = lazy(() => import("./user-context-map"));

const FIELD_LABELS: Record<UserContextField, string> = {
	location: "Location",
	timezone: "Timezone and local time",
	locale: "Language and units",
	preferences: "Personal preferences",
	availability: "Availability",
	free_busy: "Calendar free/busy times",
	current_context: "Current Flow-Like activity",
	device: "Device and input capabilities",
};

const FIELD_ICONS: Record<UserContextField, LucideIcon> = {
	location: MapPinIcon,
	timezone: Clock3Icon,
	locale: LanguagesIcon,
	preferences: UserRoundIcon,
	availability: CircleDotIcon,
	free_busy: CalendarClockIcon,
	current_context: ActivityIcon,
	device: MonitorSmartphoneIcon,
};

const CHIP =
	"inline-flex h-7 max-w-full min-w-0 items-center gap-1.5 rounded-full border border-border/70 bg-background/70 px-2.5 text-xs";

const CHIP_ACTION =
	"outline-none transition-colors hover:border-border hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-primary/40";

export function useFieldLabel() {
	const { t } = useTranslation("bots");
	return (field: UserContextField) =>
		t(`context.fields.${field}`, FIELD_LABELS[field]);
}

function ContextChip({
	icon: Icon,
	label,
	detail,
}: Readonly<{ icon: LucideIcon; label: string; detail?: string }>) {
	return (
		<span className={CHIP} title={detail ? `${label} · ${detail}` : label}>
			<Icon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
			<span className="min-w-0 truncate text-foreground/90">{label}</span>
			{detail && (
				<span className="min-w-0 truncate text-muted-foreground">{detail}</span>
			)}
		</span>
	);
}

/** What a request asks for, one chip per field. */
export function ContextFieldChips({
	fields,
}: Readonly<{ fields: readonly UserContextField[] }>) {
	const fieldLabel = useFieldLabel();
	return (
		<div className="flex flex-wrap gap-1.5">
			{fields.map((field) => (
				<ContextChip
					key={field}
					icon={FIELD_ICONS[field]}
					label={fieldLabel(field)}
				/>
			))}
		</div>
	);
}

function isStatus(value: unknown): value is AvailabilityStatus {
	return AVAILABILITY_STATUSES.includes(value as AvailabilityStatus);
}

function text(value: unknown): string | undefined {
	return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

/** A shared value as a chip's label and detail; undefined when the value has nothing to show. */
function useValueText() {
	const { t, i18n } = useTranslation("bots");
	const locale = i18n?.language;
	const fieldLabel = useFieldLabel();
	return (
		field: Exclude<UserContextField, "location">,
		value: unknown,
		capturedAt: number,
	): { label: string; detail?: string } | undefined => {
		if (!isRecord(value)) return;
		switch (field) {
			case "timezone": {
				const zone = text(value.name);
				if (!zone) return;
				return {
					label: zone.replaceAll("_", " "),
					detail: timeOfDay(capturedAt, locale, zone),
				};
			}
			case "locale": {
				const language = text(value.language);
				const units =
					value.units === "metric"
						? t("context.metric", "Metric")
						: value.units === "imperial"
							? t("context.imperial", "Imperial")
							: undefined;
				if (!language) return units ? { label: units } : undefined;
				return {
					label: languageName(language, locale) ?? language,
					detail: units,
				};
			}
			case "preferences": {
				const name = text(value.display_name);
				const style =
					value.response_style === "concise"
						? t("context.concise", "Concise")
						: value.response_style === "detailed"
							? t("context.detailed", "Detailed")
							: undefined;
				return {
					label: name ?? style ?? t("context.unspecified", "No preference"),
					detail: name ? style : undefined,
				};
			}
			case "availability": {
				const status = value.status;
				const until =
					typeof value.until === "number" && Number.isFinite(value.until)
						? timeOfDay(value.until, locale)
						: undefined;
				return {
					label: isStatus(status)
						? t(`availability.status.${status}`, status)
						: t("context.unspecified", "No preference"),
					detail: until
						? t("context.until", "until {{time}}", { time: until })
						: text(value.note),
				};
			}
			case "free_busy":
				return {
					label: t("context.busyTimes", "{{count}} busy times", {
						count: Array.isArray(value.busy) ? value.busy.length : 0,
						defaultValue_one: "{{count}} busy time",
					}),
				};
			case "current_context":
				return {
					label:
						(value.kind === "manual" && text(value.description)) ||
						fieldLabel(field),
				};
			case "device":
				return { label: fieldLabel(field) };
		}
	};
}

function LocationChip({
	location,
	open,
	onToggle,
}: Readonly<{
	location: SharedLocation;
	open: boolean;
	onToggle: () => void;
}>) {
	const { t, i18n } = useTranslation("bots");
	const locale = i18n?.language;
	const coordinates = useCoordinates(memoryFormat(locale ?? "en"));
	if (location.kind === "place")
		return (
			<a
				href={locationMapUrl(location)}
				target="_blank"
				rel="noopener noreferrer"
				title={t("context.openMap", "Open in OpenStreetMap")}
				className={cn(CHIP, CHIP_ACTION)}
			>
				<MapPinIcon className="size-3.5 shrink-0 text-primary" aria-hidden />
				<span className="min-w-0 truncate font-medium">{location.place}</span>
				<ExternalLinkIcon
					className="size-3 shrink-0 text-muted-foreground"
					aria-hidden
				/>
			</a>
		);
	const action = open
		? t("memory.place.hide", "Hide map")
		: t("memory.place.show", "Show on map");
	return (
		<button
			type="button"
			aria-expanded={open}
			title={action}
			onClick={onToggle}
			className={cn(
				CHIP,
				CHIP_ACTION,
				open && "border-primary/40 bg-primary/5 hover:bg-primary/10",
			)}
		>
			<MapPinIcon className="size-3.5 shrink-0 text-primary" aria-hidden />
			<span className="sr-only">{action}:</span>
			<span className="min-w-0 truncate font-medium tabular-nums">
				{coordinates(
					[location.longitude, location.latitude],
					location.precise ? 4 : 2,
				)}
			</span>
			{location.accuracy > 0 && (
				<span className="shrink-0 text-muted-foreground tabular-nums">
					±{distanceLabel(location.accuracy, locale)}
				</span>
			)}
			<ChevronDownIcon
				className={cn(
					"size-3 shrink-0 text-muted-foreground transition-transform motion-reduce:transition-none",
					open && "rotate-180",
				)}
				aria-hidden
			/>
		</button>
	);
}

function LocationMap({
	location,
}: Readonly<{ location: Extract<SharedLocation, { kind: "point" }> }>) {
	const { t } = useTranslation("bots");
	return (
		<div className="overflow-hidden rounded-lg border border-border/70">
			<MapFrame className="h-44">
				<ContextMap
					latitude={location.latitude}
					longitude={location.longitude}
					accuracy={location.accuracy}
					className="h-44"
				/>
			</MapFrame>
			<a
				href={locationMapUrl(location)}
				target="_blank"
				rel="noopener noreferrer"
				className="flex items-center justify-end gap-1 border-t border-border/70 bg-muted/30 px-2.5 py-1.5 text-xs font-medium text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-primary/40 focus-visible:ring-inset"
			>
				{t("context.openMap", "Open in OpenStreetMap")}
				<ExternalLinkIcon className="size-3" aria-hidden />
			</a>
		</div>
	);
}

/** What a person shared, as chips; a device location opens a map in place. */
export function SharedContextValues({
	response,
	fields,
}: Readonly<{
	response: IUserContextResponse;
	fields: readonly UserContextField[];
}>) {
	const { t } = useTranslation("bots");
	const fieldLabel = useFieldLabel();
	const valueText = useValueText();
	const [mapOpen, setMapOpen] = useState(false);
	const location = fields.includes("location")
		? sharedLocation(response.values.location)
		: undefined;
	const chips = fields.flatMap((field) => {
		if (field === "location") return [];
		const value = valueText(
			field,
			response.values[field],
			response.captured_at,
		);
		return value
			? [<ContextChip key={field} icon={FIELD_ICONS[field]} {...value} />]
			: [];
	});
	const unavailable = fields.filter(
		(field) => response.unavailable[field] !== undefined,
	);
	if (!location && chips.length === 0 && unavailable.length === 0) return null;
	return (
		<div className="space-y-2">
			{(location || chips.length > 0) && (
				<div className="flex flex-wrap items-center gap-1.5">
					{location && (
						<LocationChip
							location={location}
							open={mapOpen}
							onToggle={() => setMapOpen((open) => !open)}
						/>
					)}
					{chips}
				</div>
			)}
			{mapOpen && location?.kind === "point" && (
				<LocationMap location={location} />
			)}
			{unavailable.length > 0 && (
				<p className="text-xs leading-snug text-muted-foreground">
					{t("context.unavailable", "Unavailable: {{fields}}", {
						fields: unavailable.map(fieldLabel).join(", "),
					})}
				</p>
			)}
		</div>
	);
}
