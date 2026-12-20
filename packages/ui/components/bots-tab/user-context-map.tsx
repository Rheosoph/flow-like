"use client";

import type * as GeoJSON from "geojson";
import { useEffect, useId, useMemo } from "react";
import { cn } from "../../lib/utils";
import {
	MapControls,
	MapMarker,
	Map as MapView,
	MarkerContent,
	useMap,
} from "../ui/map";
import { FoldedAttribution } from "./bot-memory-map";
import { accuracyCircle, ringBounds } from "./user-context-values";

/** Map paint takes a colour value, not a theme token. */
const PIN_COLOR = "#0ea5e9";

/** A pin without an accuracy still gets a street-level frame. */
const POINT_SPAN = 0.004;

function AccuracyArea({ circle }: Readonly<{ circle: GeoJSON.Polygon }>) {
	const { map, isLoaded } = useMap();
	const id = useId();

	useEffect(() => {
		if (!map || !isLoaded) return;
		map.addSource(id, {
			type: "geojson",
			data: { type: "Feature", geometry: circle, properties: {} },
		});
		map.addLayer({
			id: `${id}-fill`,
			type: "fill",
			source: id,
			paint: { "fill-color": PIN_COLOR, "fill-opacity": 0.14 },
		});
		map.addLayer({
			id: `${id}-line`,
			type: "line",
			source: id,
			paint: {
				"line-color": PIN_COLOR,
				"line-width": 1.5,
				"line-opacity": 0.7,
			},
		});
		return () => {
			if (!map.getStyle()) return;
			for (const suffix of ["line", "fill"])
				if (map.getLayer(`${id}-${suffix}`)) map.removeLayer(`${id}-${suffix}`);
			if (map.getSource(id)) map.removeSource(id);
		};
	}, [map, isLoaded, id, circle]);

	return null;
}

function Framing({
	bounds,
}: Readonly<{ bounds: [[number, number], [number, number]] }>) {
	const { map } = useMap();
	const frame = JSON.stringify(bounds);
	useEffect(() => {
		if (!map) return;
		map.fitBounds(JSON.parse(frame), {
			padding: 24,
			maxZoom: 16,
			duration: 0,
		});
	}, [map, frame]);
	return null;
}

/** A shared device location: its pin and, for a coarse fix, the area it could be anywhere in. */
export default function UserContextMap({
	latitude,
	longitude,
	accuracy,
	className,
}: Readonly<{
	latitude: number;
	longitude: number;
	accuracy: number;
	className?: string;
}>) {
	const circle = useMemo(
		() =>
			accuracy > 0 ? accuracyCircle(latitude, longitude, accuracy) : undefined,
		[latitude, longitude, accuracy],
	);
	const bounds = useMemo(
		(): [[number, number], [number, number]] =>
			circle
				? ringBounds(circle)
				: [
						[longitude - POINT_SPAN, latitude - POINT_SPAN],
						[longitude + POINT_SPAN, latitude + POINT_SPAN],
					],
		[circle, latitude, longitude],
	);
	return (
		<div className={cn("relative overflow-hidden", className)}>
			<MapView
				className="size-full"
				center={[longitude, latitude]}
				zoom={12}
				scrollZoom={false}
				attributionControl={{ compact: true }}
			>
				{circle && <AccuracyArea circle={circle} />}
				<MapMarker longitude={longitude} latitude={latitude}>
					<MarkerContent>
						<span
							className="block size-3.5 rounded-full border-2 border-white shadow-md shadow-black/25"
							style={{ backgroundColor: PIN_COLOR }}
						/>
					</MarkerContent>
				</MapMarker>
				<Framing bounds={bounds} />
				<FoldedAttribution />
				<MapControls position="bottom-right" showZoom />
			</MapView>
		</div>
	);
}
