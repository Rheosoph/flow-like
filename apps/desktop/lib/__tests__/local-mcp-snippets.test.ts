import { describe, expect, it } from "bun:test";
import {
	LOCAL_MCP_HARNESSES,
	buildLocalMcpSnippet,
} from "../local-mcp-snippets";

const URL = "http://127.0.0.1:7777/mcp";
const TOKEN = "fl_secret";

describe("buildLocalMcpSnippet", () => {
	it("builds the Claude Code command", () => {
		expect(buildLocalMcpSnippet("claude-code", URL, TOKEN).code).toBe(
			`claude mcp add --transport http --scope user flow-like ${URL} --header "Authorization: Bearer ${TOKEN}"`,
		);
	});

	it("builds the Codex TOML", () => {
		expect(buildLocalMcpSnippet("codex", URL, TOKEN).code).toBe(
			`[mcp_servers.flow-like]\nurl = "${URL}"\nhttp_headers = { "Authorization" = "Bearer ${TOKEN}" }`,
		);
	});

	it("keeps the Claude Desktop header placeholder literal", () => {
		const parsed = JSON.parse(
			buildLocalMcpSnippet("claude-desktop", URL, TOKEN).code,
		);
		expect(parsed.mcpServers["flow-like"].args[4]).toBe(
			"Authorization:${AUTH_HEADER}",
		);
		expect(parsed.mcpServers["flow-like"].env.AUTH_HEADER).toBe(
			`Bearer ${TOKEN}`,
		);
	});

	it("emits parseable JSON containing url and token for every JSON harness", () => {
		for (const harness of LOCAL_MCP_HARNESSES) {
			const { code } = buildLocalMcpSnippet(harness.id, URL, TOKEN);
			expect(code).toContain(URL);
			expect(code).toContain(TOKEN);
			if (harness.target?.endsWith(".json")) JSON.parse(code);
		}
	});
});
