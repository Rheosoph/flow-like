"use client";

import { createContext, useContext } from "react";

const PageActiveContext = createContext(true);

export const PageActiveProvider = PageActiveContext.Provider;

/**
 * False while the page is mounted but not on screen, parked by its host. A component that
 * plays, records or opens something on behalf of the page stops doing so while it is false.
 */
export function usePageActive(): boolean {
	return useContext(PageActiveContext);
}
