import { describe, expect, test } from "bun:test";
import { createI18n } from "@flow-like/locales";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Window } from "happy-dom";
import { renderToStaticMarkup } from "react-dom/server";
import { IAppVisibility } from "../../../lib/schema/app/app";
import {
	BackendContext,
	type IBackendState,
} from "../../../state/backend-state";
import { ForkNavBlock } from "./fork-nav-block";

createI18n({ language: "en" });

function render(
	sourceId: string | null,
	libraryName?: string,
	storeName?: string,
	canEdit = true,
	visibility = IAppVisibility.Public,
	botId?: string,
) {
	const client = new QueryClient();
	const entry = (name?: string) => (name ? [[{ id: sourceId }, { name }]] : []);
	client.setQueryData(["getApps"], entry(libraryName));
	client.setQueryData(["searchApps", sourceId, null, "en"], entry(storeName));
	const backend = {
		appState: {
			async getApps() {
				return [];
			},
			async searchApps() {
				return [];
			},
		},
	} as unknown as IBackendState;
	const document = new Window().document;
	document.body.innerHTML = renderToStaticMarkup(
		<QueryClientProvider client={client}>
			<BackendContext.Provider value={backend}>
				<ForkNavBlock
					app={{ id: "fork", forked_from: sourceId, visibility, bot_id: botId }}
					canEdit={canEdit}
				/>
			</BackendContext.Provider>
		</QueryClientProvider>,
	);
	return document.body;
}

describe("fork navigation", () => {
	test("ordinary projects have no fork controls", () => {
		expect(render(null).innerHTML).toBe("");
	});

	test("read-only members can find the source without an update prompt", () => {
		const block = render("upstream", "My project", undefined, false);
		expect(block.textContent).toContain("My project");
		expect(block.textContent).toContain("Sharing");
		expect(block.textContent).not.toContain("Upstream changes");
	});

	test("offline forks support updates without a hub role", () => {
		const block = render(
			"upstream",
			"Local",
			undefined,
			false,
			IAppVisibility.Offline,
		);
		expect(block.textContent).toContain("Upstream changes");
	});

	test("a bot workspace shows the source without offering an update", () => {
		const block = render(
			"upstream",
			"My project",
			undefined,
			true,
			IAppVisibility.Public,
			"bot",
		);
		expect(block.textContent).toContain("My project");
		expect(block.textContent).not.toContain("Upstream changes");
	});

	test("the source opens in the library and updates stay in the fork", () => {
		const block = render("upstream", "My project", "Store listing");
		expect(block.textContent).toContain("Forked from");
		const [source, updates] = block.querySelectorAll("a");
		expect(source.textContent).toBe("My project");
		expect(source.getAttribute("href")).toBe("/library/config?id=upstream");
		expect(updates.textContent).toBe("Upstream changes");
		expect(updates.getAttribute("href")).toBe(
			"/library/config/settings?id=fork#sharing",
		);
	});

	test("projects outside the library link to the public listing", () => {
		const source = render("public", undefined, "Store listing").querySelector(
			"a",
		);
		expect(source?.textContent).toBe("Store listing");
		expect(source?.getAttribute("href")).toBe("/store?id=public");
	});

	test("an unavailable source keeps its ID visible without a broken link", () => {
		const block = render("private");
		expect(block.querySelector("code")?.textContent).toBe("private");
		expect(block.querySelectorAll("a")).toHaveLength(1);
		expect(block.querySelector("a")?.getAttribute("href")).toBe(
			"/library/config/settings?id=fork#sharing",
		);
	});
});
