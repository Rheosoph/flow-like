export type LocalMcpClientId =
	| "claude-code"
	| "codex"
	| "cursor"
	| "vscode"
	| "gemini"
	| "windsurf"
	| "opencode"
	| "claude-desktop"
	| "other";

export interface ILocalMcpHarness {
	readonly id: LocalMcpClientId;
	readonly label: string;
	readonly target: string | null;
}

export interface ILocalMcpSnippet {
	readonly target: string | null;
	readonly code: string;
}

export const LOCAL_MCP_HARNESSES: readonly ILocalMcpHarness[] = [
	{ id: "claude-code", label: "Claude Code", target: null },
	{ id: "codex", label: "Codex", target: "~/.codex/config.toml" },
	{ id: "cursor", label: "Cursor", target: "~/.cursor/mcp.json" },
	{ id: "vscode", label: "VS Code", target: "mcp.json" },
	{ id: "gemini", label: "Gemini CLI", target: "~/.gemini/settings.json" },
	{
		id: "windsurf",
		label: "Windsurf",
		target: "~/.codeium/windsurf/mcp_config.json",
	},
	{ id: "opencode", label: "OpenCode", target: "opencode.json" },
	{
		id: "claude-desktop",
		label: "Claude Desktop",
		target: "claude_desktop_config.json",
	},
	{ id: "other", label: "Other", target: null },
];

const SERVER_NAME = "flow-like";

const json = (value: unknown) => JSON.stringify(value, null, 2);

const bearer = (token: string) => ({ Authorization: `Bearer ${token}` });

export function isLocalMcpClientId(value: string): value is LocalMcpClientId {
	return LOCAL_MCP_HARNESSES.some((harness) => harness.id === value);
}

export function localMcpHarnessLabel(client: string): string {
	return (
		LOCAL_MCP_HARNESSES.find((harness) => harness.id === client)?.label ??
		client
	);
}

export function buildLocalMcpSnippet(
	client: LocalMcpClientId,
	url: string,
	token: string,
): ILocalMcpSnippet {
	const target =
		LOCAL_MCP_HARNESSES.find((harness) => harness.id === client)?.target ??
		null;
	const headers = bearer(token);
	const wrap = (code: string): ILocalMcpSnippet => ({ target, code });

	switch (client) {
		case "claude-code":
			return wrap(
				`claude mcp add --transport http --scope user ${SERVER_NAME} ${url} --header "Authorization: Bearer ${token}"`,
			);
		case "codex":
			return wrap(
				`[mcp_servers.${SERVER_NAME}]\nurl = "${url}"\nhttp_headers = { "Authorization" = "Bearer ${token}" }`,
			);
		case "cursor":
			return wrap(json({ mcpServers: { [SERVER_NAME]: { url, headers } } }));
		case "vscode":
			return wrap(
				json({ servers: { [SERVER_NAME]: { type: "http", url, headers } } }),
			);
		case "gemini":
			return wrap(
				json({ mcpServers: { [SERVER_NAME]: { httpUrl: url, headers } } }),
			);
		case "windsurf":
			return wrap(
				json({ mcpServers: { [SERVER_NAME]: { serverUrl: url, headers } } }),
			);
		case "opencode":
			return wrap(
				json({ mcp: { [SERVER_NAME]: { type: "remote", url, headers } } }),
			);
		case "claude-desktop":
			return wrap(
				json({
					mcpServers: {
						[SERVER_NAME]: {
							command: "npx",
							args: [
								"-y",
								"mcp-remote",
								url,
								"--header",
								"Authorization:${AUTH_HEADER}",
							],
							env: { AUTH_HEADER: `Bearer ${token}` },
						},
					},
				}),
			);
		default:
			return wrap(`URL: ${url}\nAuthorization: Bearer ${token}`);
	}
}
