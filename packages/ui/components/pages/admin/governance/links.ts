export type GovProjectTab =
	| "overview"
	| "uses"
	| "checks"
	| "people"
	| "cost"
	| "compliance";

export const GOV_PROJECT_TABS: readonly GovProjectTab[] = [
	"overview",
	"uses",
	"checks",
	"people",
	"cost",
	"compliance",
];

/** Search param that scrolls the Board checks tab to one board. */
export const GOV_BOARD_PARAM = "board";

const BASE = "/admin/governance";

export const govHref = {
	overview: () => BASE,
	projects: (view?: string) =>
		view && view !== "all"
			? `${BASE}/projects?view=${view}`
			: `${BASE}/projects`,
	project: (appId: string, tab?: GovProjectTab) => {
		const params = new URLSearchParams({ id: appId });
		if (tab && tab !== "overview") params.set("tab", tab);
		return `${BASE}/projects?${params.toString()}`;
	},
	boardChecks: (appId: string, boardId?: string) => {
		const params = new URLSearchParams({ id: appId, tab: "checks" });
		if (boardId) params.set(GOV_BOARD_PARAM, boardId);
		return `${BASE}/projects?${params.toString()}`;
	},
	models: (key?: string) =>
		key ? `${BASE}/models?model=${encodeURIComponent(key)}` : `${BASE}/models`,
	reviews: (id?: string) =>
		id ? `${BASE}/reviews?id=${encodeURIComponent(id)}` : `${BASE}/reviews`,
	reviewsOfKind: (kind: string) => `${BASE}/reviews?kind=${kind}`,
	aiAct: () => `${BASE}/compliance`,
	policies: () => `${BASE}/compliance/policies`,
	audit: () => `${BASE}/compliance/audit`,
} as const;
