import type * as GeoJSON from "geojson";
import { isRecord } from "../../lib/response-shape";

export type SharedLocation =
	| {
			kind: "point";
			latitude: number;
			longitude: number;
			/** Uncertainty radius in metres; 0 when the device reported none. */
			accuracy: number;
			precise: boolean;
	  }
	| { kind: "place"; place: string };

type Bounds = [[number, number], [number, number]];

const EARTH_RADIUS_M = 6_371_008.8;

function finite(value: unknown): value is number {
	return typeof value === "number" && Number.isFinite(value);
}

/** The location a response carries: a device fix or a place the person typed. */
export function sharedLocation(value: unknown): SharedLocation | undefined {
	if (!isRecord(value)) return;
	if (typeof value.place === "string" && value.place.trim())
		return { kind: "place", place: value.place.trim() };
	const { latitude, longitude, accuracy_m: accuracy } = value;
	if (
		!finite(latitude) ||
		!finite(longitude) ||
		Math.abs(latitude) > 90 ||
		Math.abs(longitude) > 180
	)
		return;
	return {
		kind: "point",
		latitude,
		longitude,
		accuracy: finite(accuracy) && accuracy > 0 ? accuracy : 0,
		precise: value.precision === "precise",
	};
}

/** The location in OpenStreetMap: the pin itself, or a search for a typed place. */
export function locationMapUrl(location: SharedLocation): string {
	if (location.kind === "place")
		return `https://www.openstreetmap.org/search?query=${encodeURIComponent(location.place)}`;
	const zoom =
		location.accuracy > 1_000 ? 13 : location.accuracy > 100 ? 15 : 17;
	const lat = location.latitude.toFixed(5);
	const lon = location.longitude.toFixed(5);
	return `https://www.openstreetmap.org/?mlat=${lat}&mlon=${lon}#map=${zoom}/${lat}/${lon}`;
}

/** The uncertainty around a fix as a closed ring of `steps` points on the sphere. */
export function accuracyCircle(
	latitude: number,
	longitude: number,
	radius: number,
	steps = 64,
): GeoJSON.Polygon {
	const angular = radius / EARTH_RADIUS_M;
	const lat = (latitude * Math.PI) / 180;
	const lon = (longitude * Math.PI) / 180;
	const ring: GeoJSON.Position[] = [];
	for (let step = 0; step <= steps; step++) {
		const bearing = ((step % steps) / steps) * 2 * Math.PI;
		const pointLat = Math.asin(
			Math.sin(lat) * Math.cos(angular) +
				Math.cos(lat) * Math.sin(angular) * Math.cos(bearing),
		);
		const pointLon =
			lon +
			Math.atan2(
				Math.sin(bearing) * Math.sin(angular) * Math.cos(lat),
				Math.cos(angular) - Math.sin(lat) * Math.sin(pointLat),
			);
		ring.push([(pointLon * 180) / Math.PI, (pointLat * 180) / Math.PI]);
	}
	return { type: "Polygon", coordinates: [ring] };
}

export function ringBounds(polygon: GeoJSON.Polygon): Bounds {
	let west = 180;
	let east = -180;
	let south = 90;
	let north = -90;
	for (const [lon, lat] of polygon.coordinates[0]) {
		west = Math.min(west, lon);
		east = Math.max(east, lon);
		south = Math.min(south, lat);
		north = Math.max(north, lat);
	}
	return [
		[west, south],
		[east, north],
	];
}

/** "1.5 km" or "40 m". */
export function distanceLabel(meters: number, locale?: string): string {
	const km = meters >= 1_000;
	return new Intl.NumberFormat(locale, {
		style: "unit",
		unit: km ? "kilometer" : "meter",
		unitDisplay: "short",
		maximumFractionDigits: km ? 1 : 0,
	}).format(km ? meters / 1_000 : meters);
}

/** The time of day at `time`, in `timeZone` when given; undefined for a zone this runtime doesn't know. */
export function timeOfDay(
	time: number,
	locale?: string,
	timeZone?: string,
): string | undefined {
	try {
		return new Intl.DateTimeFormat(locale, {
			timeStyle: "short",
			...(timeZone ? { timeZone } : {}),
		}).format(new Date(time));
	} catch {
		return undefined;
	}
}

/** "German (Germany)" for "de-DE"; undefined for a tag the runtime can't name. */
export function languageName(tag: string, locale?: string): string | undefined {
	try {
		return new Intl.DisplayNames(locale, { type: "language" }).of(tag);
	} catch {
		return undefined;
	}
}

/** "4:05" for the time left until `until`; "0:00" once it passed. */
export function countdownLabel(until: number, now: number): string {
	const seconds = Math.max(0, Math.ceil((until - now) / 1_000));
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
