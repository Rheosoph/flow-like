import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	mock,
	test,
} from "bun:test";
import { act, createElement } from "react";
import {
	fakeI18n,
	installDomGlobals,
	restoreDomGlobals,
	settle,
	settleUntil,
	translate,
	domWindow as window,
} from "../bots-tab/testing/dom-harness";

const navigated: string[] = [];
const router = {
	push: (href: string) => navigated.push(href),
	replace: (href: string) => navigated.push(href),
	back() {},
	forward() {},
	refresh() {},
	prefetch() {},
};

mock.module("next/navigation", () => ({
	usePathname: () => "/library",
	useRouter: () => router,
	useSearchParams: () => new URLSearchParams(),
}));
const actualOidc = { ...(await import("react-oidc-context")) };
mock.module("react-oidc-context", () => ({
	...actualOidc,
	useAuth: () => ({ isAuthenticated: false, isLoading: false }),
}));

const actualLocales = { ...(await import("@flow-like/locales")) };
mock.module("@flow-like/locales", () => ({
	...actualLocales,
	useTranslation: () => ({ t: translate, i18n: fakeI18n }),
}));

const { createRoot } = await import("react-dom/client");
const { QueryClient, QueryClientProvider } = await import(
	"@tanstack/react-query"
);
const { LibraryPage } = await import("./library-page");
const { HOLD_MS } = await import("./use-quick-press");
const { MobileHeaderProvider } = await import("../ui/mobile-header");
const { useBackendStore } = await import("../../state/backend-state");

const time = (secs: number) => ({
	secs_since_epoch: secs,
	nanos_since_epoch: 0,
});

const app = (
	id: string,
	category: string | null,
	extra: Record<string, unknown> = {},
) => ({
	id,
	primary_category: category,
	visibility: "Private",
	rating_count: 0,
	rating_sum: 0,
	updated_at: time(1_700_000_000),
	authors: [],
	bits: [],
	boards: [],
	events: [],
	templates: [],
	page_ids: [],
	widget_ids: [],
	download_count: 0,
	interactions_count: 0,
	execution_mode: "Any",
	status: "Active",
	created_at: time(1_600_000_000),
	...extra,
});

const meta = (name: string) => ({
	name,
	description: `${name} description`,
	tags: [],
	created_at: time(1_600_000_000),
	updated_at: time(1_700_000_000),
	preview_media: [],
});

const APPS = [
	[app("lager", "Business"), meta("Lager Management")],
	[app("ware", "Business"), meta("Wareneingang Monitor")],
	[app("forum", "Communication"), meta("Forum")],
	[app("schicht", null), meta("Schichtplanung")],
	[app("paper", "Education"), meta("Paper Reader")],
	[app("lab", "Education"), meta("Lab Notes")],
	[app("hidden", "Other"), meta("Hidden App")],
];

const profileApps = ["lager", "ware", "forum", "schicht", "paper", "lab"].map(
	(app_id) => ({
		app_id,
		favorite: app_id === "forum",
		pinned: false,
	}),
);

const profileUpdates: { app: unknown; mode: string }[] = [];

const backend = {
	profile: { id: "profile" },
	userState: {
		getSettingsProfile: async function getSettingsProfile() {
			return { hub_profile: { id: "p", apps: profileApps } };
		},
		getInfo: async function getInfo() {
			return { developer_mode: false };
		},
		updateProfileApp: async (_profile: unknown, app: unknown, mode: string) => {
			profileUpdates.push({ app, mode });
		},
	},
	appState: {
		getApps: async function getApps() {
			return APPS;
		},
		getMyGroups: async function getMyGroups() {
			return [
				{
					id: "research",
					owner_app_id: "paper",
					status: "ACTIVE",
					visibility: "PROTOTYPE",
					name: "Research",
					tags: [],
					member_count: 2,
					members: [
						{
							id: "m1",
							app_id: "paper",
							kind: "PRIMARY",
							status: "ACTIVE",
							position: 0,
						},
						{
							id: "m2",
							app_id: "lab",
							kind: "MEMBER",
							status: "ACTIVE",
							position: 1,
						},
					],
					created_at: 1_600_000_000,
					updated_at: 1_700_000_000,
				},
			];
		},
	},
	roleState: {
		getOwnRole: async function getOwnRole() {
			return { role_name: "local" };
		},
	},
};

const previousBackend = useBackendStore.getState().backend;

const body = () => window.document.body;
const text = () => body().textContent ?? "";
const cardFor = (name: string) => {
	const card = [...body().querySelectorAll("a")].find(
		(a) => a.getAttribute("aria-label") === name,
	);
	if (!card) throw new Error(`no card "${name}"`);
	return card;
};
const buttonWith = (label: string) => {
	const found = [...body().querySelectorAll("button")].find(
		(b) =>
			b.getAttribute("aria-label") === label ||
			b.textContent?.trim().startsWith(label),
	);
	if (!found) throw new Error(`no button "${label}"`);
	return found;
};

async function mount() {
	const host = window.document.createElement("div");
	body().appendChild(host);
	const root = createRoot(host as unknown as HTMLElement);
	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	await act(async () =>
		root.render(
			createElement(
				QueryClientProvider,
				{ client },
				createElement(
					MobileHeaderProvider,
					null,
					createElement(LibraryPage, {}),
				),
			),
		),
	);
	await settleUntil(() => text().includes("Lager Management"));
	return root;
}

beforeAll(() => {
	installDomGlobals();
	useBackendStore.setState({ backend: backend as never });
});

beforeEach(() => {
	navigated.length = 0;
	profileUpdates.length = 0;
	body().innerHTML = "";
	window.localStorage.clear();
});

afterAll(() => {
	useBackendStore.setState({ backend: previousBackend });
	restoreDomGlobals();
});

describe("LibraryPage", () => {
	test("flows categories and suites through one grid with label cells", async () => {
		const root = await mount();
		const labels = [...body().querySelectorAll("h3")].map((h) => h.textContent);
		expect(labels).toEqual(
			expect.arrayContaining(["Business", "Communication", "Suites"]),
		);
		expect(text()).toContain("Research");
		expect(text()).not.toContain("Hidden App");
		// Suite members live inside the suite, not loose in their category.
		expect(() => cardFor("Paper Reader")).toThrow();
		await act(async () => root.unmount());
	});

	test("a click opens the app and records it; a right-click opens quick settings instead", async () => {
		const root = await mount();
		await act(async () => cardFor("Forum").click());
		expect(navigated).toEqual(["/use?id=forum"]);

		await act(async () => {
			cardFor("Lager Management").dispatchEvent(
				new window.MouseEvent("contextmenu", {
					bubbles: true,
					cancelable: true,
				}),
			);
		});
		await settle();
		expect(navigated).toEqual(["/use?id=forum"]);
		expect(text()).toContain("Quick settings");
		expect(text()).toContain("Pin to top");
		await act(async () => root.unmount());
	});

	test("a touch hold opens quick settings and swallows the click that follows", async () => {
		const root = await mount();
		const card = cardFor("Schichtplanung");
		await act(async () => {
			card.dispatchEvent(
				new window.PointerEvent("pointerdown", {
					bubbles: true,
					pointerType: "touch",
					clientX: 10,
					clientY: 10,
				}),
			);
		});
		await settle(HOLD_MS + 60);
		expect(text()).toContain("Quick settings");
		await act(async () => {
			card.dispatchEvent(
				new window.PointerEvent("pointerup", {
					bubbles: true,
					pointerType: "touch",
				}),
			);
			card.click();
		});
		expect(navigated).toEqual([]);
		await act(async () => root.unmount());
	});

	test("a suite opens a drawer with its members and the main app marked", async () => {
		const root = await mount();
		await act(async () => buttonWith("Open Research suite").click());
		await settle();
		expect(text()).toContain("Apps in Research");
		expect(text()).toContain("Main app");
		expect(cardFor("Paper Reader")).toBeTruthy();
		expect(cardFor("Lab Notes")).toBeTruthy();

		await act(async () => buttonWith("Close Research suite").click());
		await settle();
		expect(text()).not.toContain("Apps in Research");
		await act(async () => root.unmount());
	});

	test("chips filter the grid, and the favorites chip appears for favorites", async () => {
		const root = await mount();
		await act(async () => buttonWith("Favorites").click());
		await settle();
		expect(cardFor("Forum")).toBeTruthy();
		expect(() => cardFor("Lager Management")).toThrow();

		await act(async () => buttonWith("All").click());
		await settle();
		expect(cardFor("Lager Management")).toBeTruthy();
		await act(async () => root.unmount());
	});

	test("visibility mode shows hidden apps and a click toggles them into the library", async () => {
		const root = await mount();
		await act(async () => buttonWith("Show / hide apps").click());
		await settle();
		expect(text()).toContain("Hidden App");
		await act(async () => cardFor("Show Hidden App in your library").click());
		await settle();
		expect(profileUpdates).toEqual([
			{
				app: { app_id: "hidden", favorite: false, pinned: false },
				mode: "Upsert",
			},
		]);
		expect(navigated).toEqual([]);
		await act(async () => root.unmount());
	});
});
