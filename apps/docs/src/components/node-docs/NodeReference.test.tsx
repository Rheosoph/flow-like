import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import {
	type CatalogNode,
	NodeCatalogOverview,
	NodeCategoryOverview,
	NodeReference,
} from "./NodeReference";
import { DIRECTORY_PAGE_SIZE, toCatalogSummary } from "./catalog-summary";

function node(effects?: string[]): CatalogNode {
	return {
		slug: "nodes/testing/example",
		packageName: "flow-like-catalog",
		name: "example",
		friendlyName: "Example",
		description: "Example node",
		category: "Testing",
		categoryPath: ["Testing"],
		categorySlug: "testing",
		effects,
		pins: [],
		inputCount: 0,
		outputCount: 0,
		flags: [],
		oauthProviders: [],
		requiredOauthScopes: {},
		permissions: [],
	};
}

describe("NodeReference catalog effects", () => {
	test("keeps schema and permission payloads out of directory hydration", () => {
		const full = {
			...node(),
			docs: "Long reference",
			permissions: ["filesystem"],
			pins: [{ schema: "large-schema" }],
		} as CatalogNode;
		const summary = toCatalogSummary(full);
		expect(JSON.stringify(summary)).not.toContain("large-schema");
		expect(summary).not.toHaveProperty("permissions");
		expect(summary).not.toHaveProperty("docs");
		expect(
			renderToStaticMarkup(
				<NodeCatalogOverview nodes={[summary]} categories={[]} />,
			),
		).toContain("Example node");
	});

	test("bounds initial cards while keeping all links available without JavaScript", () => {
		const nodes = Array.from({ length: DIRECTORY_PAGE_SIZE + 2 }, (_, i) => ({
			...toCatalogSummary(node()),
			name: `node-${i}`,
			slug: `nodes/testing/node-${i}`,
		}));
		const html = renderToStaticMarkup(
			<NodeCatalogOverview nodes={nodes} categories={[]} />,
		);
		expect(html.match(/class="node-card"/g)).toHaveLength(DIRECTORY_PAGE_SIZE);
		expect(html).toContain("Show 2 more nodes");
		expect(html).toContain(
			`<a href="/nodes/testing/node-${DIRECTORY_PAGE_SIZE + 1}/">`,
		);
		expect(html).toContain("<noscript>");
	});

	test("renders effects as labelled chips", () => {
		const markup = renderToStaticMarkup(
			<NodeReference node={node(["model_call", "network_egress"])} />,
		);
		expect(markup).toContain("<span>AI model</span>");
		expect(markup).toContain("<span>Sends data out</span>");
		expect(markup).toContain("what this node does outside the flow");
		expect(markup).not.toContain("No outside effects");

		const catalog = renderToStaticMarkup(
			<NodeCatalogOverview
				nodes={[toCatalogSummary(node(["reads_data"]))]}
				categories={[]}
			/>,
		);
		expect(catalog).toContain("Reads data");
		expect(catalog).toContain("Nodes with effects");
	});

	test("shows no outside effects only for an empty effects array", () => {
		const empty = renderToStaticMarkup(<NodeReference node={node([])} />);
		expect(empty).toContain("No outside effects");

		const absent = renderToStaticMarkup(<NodeReference node={node()} />);
		expect(absent).not.toContain("No outside effects");
		expect(absent).not.toContain('aria-label="Node effects"');
	});

	test("leaves the page-level heading to the docs layout", () => {
		const reference = renderToStaticMarkup(<NodeReference node={node()} />);
		const category = renderToStaticMarkup(
			<NodeCategoryOverview
				category="Testing"
				label="Testing"
				nodes={[node()]}
			/>,
		);
		const catalog = renderToStaticMarkup(
			<NodeCatalogOverview nodes={[node()]} categories={[]} />,
		);

		expect(reference).not.toContain("<h1");
		expect(category).not.toContain("<h1");
		expect(catalog).not.toContain("<h1");
	});
});
