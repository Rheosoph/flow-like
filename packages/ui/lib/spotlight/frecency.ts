export interface FrecencyEntry {
	count: number;
	lastUsed: number;
}

const DAY = 86_400_000;
const HALF_LIFE_DAYS = 7;
const MAX_BOOST = 24;
const MAX_ENTRIES = 300;

/**
 * Bounded and decaying: a label match (60–100 a term) always outranks habit, and something used
 * a lot last month fades behind what is used now.
 */
export function frecencyBoost(
	entry: FrecencyEntry | undefined,
	now = Date.now(),
): number {
	if (!entry || entry.count <= 0) return 0;
	const days = Math.max(0, now - entry.lastUsed) / DAY;
	const recency = 0.5 ** (days / HALF_LIFE_DAYS);
	return Math.min(MAX_BOOST, Math.log2(1 + entry.count) * 8 * recency);
}

export function recordUse(
	entries: Readonly<Record<string, FrecencyEntry>>,
	id: string,
	now = Date.now(),
): Record<string, FrecencyEntry> {
	const next: Record<string, FrecencyEntry> = {
		...entries,
		[id]: { count: (entries[id]?.count ?? 0) + 1, lastUsed: now },
	};
	const ids = Object.keys(next);
	if (ids.length <= MAX_ENTRIES) return next;
	const stale = ids
		.sort((a, b) => next[a].lastUsed - next[b].lastUsed)
		.slice(0, ids.length - MAX_ENTRIES);
	for (const id of stale) delete next[id];
	return next;
}
