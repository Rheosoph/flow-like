"use client";

import { useCallback, useEffect, useRef } from "react";
import { matchesChord } from "../lib/spotlight/chords";
import {
	type SpotlightGroup,
	type SpotlightItem,
	type SpotlightSurface,
	useSpotlightStore,
} from "../state/spotlight-state";

/** ⌘K opens the palette; while it is open, ⌘K belongs to its actions menu and Esc steps back. */
export function useSpotlightKeyboard() {
	useEffect(() => {
		const onKeyDown = (event: KeyboardEvent) => {
			if (!matchesChord(event, "mod+k")) return;
			const store = useSpotlightStore.getState();
			if (store.isOpen) return;
			event.preventDefault();
			event.stopPropagation();
			store.open();
		};
		window.addEventListener("keydown", onKeyDown, true);
		return () => window.removeEventListener("keydown", onKeyDown, true);
	}, []);
}

interface UseSpotlightItemsOptions {
	sourceId: string;
	items: SpotlightItem[];
	enabled?: boolean;
}

export function useSpotlightItems({
	sourceId,
	items,
	enabled = true,
}: UseSpotlightItemsOptions) {
	useEffect(() => {
		if (!enabled || items.length === 0) return;
		useSpotlightStore.getState().registerDynamicItems(sourceId, items);
		return () => useSpotlightStore.getState().unregisterDynamicItems(sourceId);
	}, [sourceId, items, enabled]);
}

interface UseSpotlightGroupOptions {
	group: SpotlightGroup;
	enabled?: boolean;
}

export function useSpotlightGroup({
	group,
	enabled = true,
}: UseSpotlightGroupOptions) {
	useEffect(() => {
		if (!enabled) return;
		useSpotlightStore.getState().registerGroup(group);
		return () => useSpotlightStore.getState().unregisterGroup(group.id);
	}, [group, enabled]);
}

export function useSpotlightStaticItems(items: SpotlightItem[]) {
	const registeredIds = useRef<string[]>([]);
	useEffect(() => {
		const store = useSpotlightStore.getState();
		const ids = items.map((item) => item.id);
		const dropped = registeredIds.current.filter((id) => !ids.includes(id));
		if (dropped.length) store.unregisterStaticItems(dropped);
		store.registerStaticItems(items);
		registeredIds.current = ids;
	}, [items]);
	useEffect(
		() => () =>
			useSpotlightStore.getState().unregisterStaticItems(registeredIds.current),
		[],
	);
}

/** What a question asked from the palette is about while this page is in front. */
export function useSpotlightSurface(
	sourceId: string,
	surface: SpotlightSurface | null,
) {
	useEffect(() => {
		if (!surface) return;
		useSpotlightStore.getState().registerSurface(sourceId, surface);
		return () => useSpotlightStore.getState().unregisterSurface(sourceId);
	}, [sourceId, surface]);
}

export function useSpotlightAction(callback: () => void | Promise<void>) {
	return useCallback(
		async (itemId?: string) => {
			const store = useSpotlightStore.getState();
			if (itemId) store.recordItemUsage(itemId);
			store.close();
			await callback();
		},
		[callback],
	);
}
