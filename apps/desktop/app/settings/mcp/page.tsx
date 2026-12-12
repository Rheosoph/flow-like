"use client";

import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
	Badge,
	Button,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	Label,
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
	Switch,
} from "@flow-like/flow-like-ui";
import { useTranslation } from "@flow-like/locales";
import { invoke } from "@tauri-apps/api/core";
import {
	AlertTriangle,
	ArrowLeft,
	Check,
	Copy,
	KeyRound,
	Plus,
	Trash2,
} from "lucide-react";
import Link from "next/link";
import { useCallback, useEffect, useId, useMemo, useState } from "react";
import { toast } from "sonner";
import {
	LOCAL_MCP_HARNESSES,
	type LocalMcpClientId,
	buildLocalMcpSnippet,
	isLocalMcpClientId,
	localMcpHarnessLabel,
} from "../../../lib/local-mcp-snippets";

type McpAccess = "full" | "readOnly";

interface ITokenView {
	readonly id: string;
	readonly name: string;
	readonly client: string;
	readonly access: McpAccess;
	readonly hint: string;
	readonly createdAt: number;
	readonly lastUsedAt: number | null;
}

interface IMcpStatus {
	readonly enabled: boolean;
	readonly port: number;
	readonly running: boolean;
	readonly url: string;
	readonly error: string | null;
	readonly toolCount: number;
	readonly tokens: readonly ITokenView[];
}

interface ICreatedToken {
	readonly token: ITokenView;
	readonly secret: string;
	readonly status: IMcpStatus;
}

interface IRevealedToken {
	readonly client: LocalMcpClientId;
	readonly secret: string;
	readonly url: string;
}

const MIN_PORT = 1024;
const MAX_PORT = 65535;

const formatDate = (ms: number) => new Date(ms).toLocaleString();

function CopyButton({ value }: { readonly value: string }) {
	const { t } = useTranslation("settings");
	const [copied, setCopied] = useState(false);

	const copy = useCallback(async () => {
		try {
			await navigator.clipboard.writeText(value);
			setCopied(true);
			setTimeout(() => setCopied(false), 1500);
		} catch (error) {
			toast.error(String(error));
		}
	}, [value]);

	return (
		<Button type="button" variant="outline" size="sm" onClick={copy}>
			{copied ? (
				<Check className="size-4" aria-hidden />
			) : (
				<Copy className="size-4" aria-hidden />
			)}
			{copied ? t("mcpCopied", "Copied") : t("mcpCopy", "Copy")}
		</Button>
	);
}

function CodeBlock({
	label,
	value,
}: {
	readonly label: string;
	readonly value: string;
}) {
	return (
		<div className="space-y-2">
			<div className="flex items-center justify-between gap-2">
				<span className="text-sm font-medium">{label}</span>
				<CopyButton value={value} />
			</div>
			<pre className="max-h-64 overflow-auto rounded-md border bg-muted p-3 text-xs whitespace-pre-wrap break-all">
				<code>{value}</code>
			</pre>
		</div>
	);
}

function ServerCard({
	status,
	onChange,
}: {
	readonly status: IMcpStatus;
	readonly onChange: (status: IMcpStatus) => void;
}) {
	const { t } = useTranslation("settings");
	const switchId = useId();
	const portId = useId();
	const [port, setPort] = useState(String(status.port));

	useEffect(() => setPort(String(status.port)), [status.port]);

	const portNumber = Number(port);
	const portValid =
		Number.isInteger(portNumber) &&
		portNumber >= MIN_PORT &&
		portNumber <= MAX_PORT;

	const toggle = useCallback(
		async (enabled: boolean) => {
			try {
				onChange(
					await invoke<IMcpStatus>("local_mcp_set_enabled", { enabled }),
				);
			} catch (error) {
				toast.error(String(error));
			}
		},
		[onChange],
	);

	const savePort = useCallback(async () => {
		try {
			onChange(
				await invoke<IMcpStatus>("local_mcp_set_port", { port: portNumber }),
			);
			toast.success(t("mcpPortSaved", "Port saved"));
		} catch (error) {
			toast.error(String(error));
		}
	}, [onChange, portNumber, t]);

	const statusLine = useMemo(() => {
		if (status.error) return status.error;
		if (status.running)
			return t("mcpRunningAt", "Running at {{url}}", { url: status.url });
		return t("mcpStopped", "Stopped");
	}, [status, t]);

	return (
		<div className="flex w-full flex-col gap-4 rounded-lg border p-4">
			<div className="flex items-center justify-between gap-4">
				<div className="space-y-1">
					<label htmlFor={switchId} className="font-medium">
						{t("mcpEnableServer", "Enable local MCP server")}
					</label>
					<p
						className={
							status.error
								? "text-sm text-destructive"
								: "text-sm text-muted-foreground"
						}
					>
						{statusLine}
					</p>
				</div>
				<Switch
					id={switchId}
					checked={status.enabled}
					onCheckedChange={toggle}
				/>
			</div>
			<div className="flex flex-col gap-2">
				<Label htmlFor={portId}>{t("mcpPort", "Port")}</Label>
				<div className="flex items-center gap-2">
					<Input
						id={portId}
						type="number"
						inputMode="numeric"
						min={MIN_PORT}
						max={MAX_PORT}
						value={port}
						onChange={(event) => setPort(event.target.value)}
						className="w-32"
					/>
					<Button
						type="button"
						variant="secondary"
						disabled={!portValid || portNumber === status.port}
						onClick={savePort}
					>
						{t("mcpSavePort", "Save port")}
					</Button>
				</div>
				<p className="text-xs text-muted-foreground">
					{t("mcpPortHint", "Choose a port between 1024 and 65535.")}
				</p>
			</div>
		</div>
	);
}

function ExplanationCard() {
	const { t } = useTranslation("settings");
	const points = [
		t(
			"mcpPointProfile",
			"Agents act as your current profile and signed-in account.",
		),
		t("mcpPointOffline", "It works for offline apps too."),
		t("mcpPointScope", "App tools reach the apps in your current profile."),
		t(
			"mcpPointTokens",
			"Tokens are created per agent and can be revoked at any time.",
		),
		t("mcpPointReadOnly", "Read-only tokens cannot change anything."),
	];
	return (
		<div className="rounded-lg border p-4">
			<p className="mb-2 text-sm text-muted-foreground">
				{t(
					"mcpExplanation",
					"Coding agents such as Claude Code, Codex or Cursor connect to this local server to build and manage Flow-Like for you: apps, packages, profiles, models, bots and devices.",
				)}
			</p>
			<ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
				{points.map((point) => (
					<li key={point}>{point}</li>
				))}
			</ul>
		</div>
	);
}

function ConnectCard({
	status,
	onCreated,
}: {
	readonly status: IMcpStatus;
	readonly onCreated: (status: IMcpStatus, revealed: IRevealedToken) => void;
}) {
	const { t } = useTranslation("settings");
	const nameId = useId();
	const [client, setClient] = useState<LocalMcpClientId>("claude-code");
	const [name, setName] = useState("");
	const [access, setAccess] = useState<McpAccess>("full");
	const [busy, setBusy] = useState(false);

	const create = useCallback(async () => {
		const label = name.trim() || localMcpHarnessLabel(client);
		setBusy(true);
		try {
			const created = await invoke<ICreatedToken>("local_mcp_create_token", {
				name: label,
				client,
				access,
			});
			setName("");
			onCreated(created.status, {
				client,
				secret: created.secret,
				url: created.status.url,
			});
		} catch (error) {
			toast.error(String(error));
		} finally {
			setBusy(false);
		}
	}, [access, client, name, onCreated]);

	return (
		<div className="flex w-full flex-col gap-4 rounded-lg border p-4">
			<div className="space-y-1">
				<h2 className="font-medium">
					{t("mcpConnectAgent", "Connect an agent")}
				</h2>
				<p className="text-sm text-muted-foreground">
					{t(
						"mcpConnectAgentDescription",
						"Create a token for one agent. You will get ready-to-copy setup instructions.",
					)}
				</p>
			</div>
			<div className="grid gap-4 sm:grid-cols-3">
				<div className="flex flex-col gap-2">
					<Label>{t("mcpAgent", "Agent")}</Label>
					<Select
						value={client}
						onValueChange={(value) =>
							isLocalMcpClientId(value) && setClient(value)
						}
					>
						<SelectTrigger>
							<SelectValue />
						</SelectTrigger>
						<SelectContent>
							{LOCAL_MCP_HARNESSES.map((harness) => (
								<SelectItem key={harness.id} value={harness.id}>
									{harness.id === "other"
										? t("mcpOtherAgent", "Other")
										: harness.label}
								</SelectItem>
							))}
						</SelectContent>
					</Select>
				</div>
				<div className="flex flex-col gap-2">
					<Label htmlFor={nameId}>{t("mcpTokenName", "Name")}</Label>
					<Input
						id={nameId}
						value={name}
						maxLength={80}
						placeholder={localMcpHarnessLabel(client)}
						onChange={(event) => setName(event.target.value)}
					/>
				</div>
				<div className="flex flex-col gap-2">
					<Label>{t("mcpAccess", "Access")}</Label>
					<Select
						value={access}
						onValueChange={(value) => setAccess(value as McpAccess)}
					>
						<SelectTrigger>
							<SelectValue />
						</SelectTrigger>
						<SelectContent>
							<SelectItem value="full">
								{t("mcpAccessFull", "Full access")}
							</SelectItem>
							<SelectItem value="readOnly">
								{t("mcpAccessReadOnly", "Read-only")}
							</SelectItem>
						</SelectContent>
					</Select>
				</div>
			</div>
			<div>
				<Button
					type="button"
					disabled={busy || !status.enabled}
					onClick={create}
				>
					<Plus className="size-4" aria-hidden />
					{t("mcpCreateToken", "Create token")}
				</Button>
				{!status.enabled && (
					<p className="mt-2 text-xs text-muted-foreground">
						{t("mcpEnableFirst", "Enable the server to create a token.")}
					</p>
				)}
			</div>
		</div>
	);
}

function SecretDialog({
	revealed,
	onClose,
}: {
	readonly revealed: IRevealedToken | null;
	readonly onClose: () => void;
}) {
	const { t } = useTranslation("settings");
	const snippet = useMemo(
		() =>
			revealed
				? buildLocalMcpSnippet(revealed.client, revealed.url, revealed.secret)
				: null,
		[revealed],
	);

	return (
		<Dialog
			open={revealed !== null}
			onOpenChange={(open) => !open && onClose()}
		>
			<DialogContent className="max-w-2xl">
				<DialogHeader>
					<DialogTitle>{t("mcpTokenCreated", "Token created")}</DialogTitle>
					<DialogDescription>
						{t(
							"mcpTokenCreatedDescription",
							"Add Flow-Like to your agent with the setup below.",
						)}
					</DialogDescription>
				</DialogHeader>
				{revealed && snippet && (
					<div className="flex max-h-[60vh] flex-col gap-4 overflow-y-auto">
						<div className="flex items-start gap-2 rounded-md border border-destructive/50 bg-destructive/10 p-3 text-sm">
							<AlertTriangle
								className="mt-0.5 size-4 shrink-0 text-destructive"
								aria-hidden
							/>
							<span>
								{t(
									"mcpSecretWarning",
									"Copy the token now. It cannot be shown again.",
								)}
							</span>
						</div>
						<CodeBlock
							label={t("mcpTokenSecret", "Token")}
							value={revealed.secret}
						/>
						<CodeBlock
							label={t("mcpServerUrl", "Server URL")}
							value={revealed.url}
						/>
						<CodeBlock
							label={
								snippet.target
									? t("mcpSetupInFile", "Setup ({{target}})", {
											target: snippet.target,
										})
									: t("mcpSetup", "Setup")
							}
							value={snippet.code}
						/>
					</div>
				)}
				<DialogFooter>
					<Button type="button" onClick={onClose}>
						{t("mcpDone", "Done")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}

function TokenRow({
	token,
	onRevoke,
}: {
	readonly token: ITokenView;
	readonly onRevoke: (token: ITokenView) => void;
}) {
	const { t } = useTranslation("settings");
	return (
		<li className="flex flex-wrap items-center justify-between gap-3 rounded-md border p-3">
			<div className="min-w-0 space-y-1">
				<div className="flex flex-wrap items-center gap-2">
					<span className="font-medium">{token.name}</span>
					<Badge variant="secondary">
						{localMcpHarnessLabel(token.client)}
					</Badge>
					<Badge variant={token.access === "full" ? "default" : "outline"}>
						{token.access === "full"
							? t("mcpAccessFull", "Full access")
							: t("mcpAccessReadOnly", "Read-only")}
					</Badge>
					<code className="text-xs text-muted-foreground">…{token.hint}</code>
				</div>
				<p className="text-xs text-muted-foreground">
					{t("mcpCreatedAt", "Created {{date}}", {
						date: formatDate(token.createdAt),
					})}
					{" · "}
					{token.lastUsedAt === null
						? t("mcpNeverUsed", "Never used")
						: t("mcpLastUsedAt", "Last used {{date}}", {
								date: formatDate(token.lastUsedAt),
							})}
				</p>
			</div>
			<Button
				type="button"
				variant="outline"
				size="sm"
				onClick={() => onRevoke(token)}
			>
				<Trash2 className="size-4" aria-hidden />
				{t("mcpRevoke", "Revoke")}
			</Button>
		</li>
	);
}

function TokenList({
	tokens,
	onRevoked,
}: {
	readonly tokens: readonly ITokenView[];
	readonly onRevoked: (status: IMcpStatus) => void;
}) {
	const { t } = useTranslation("settings");
	const [pending, setPending] = useState<ITokenView | null>(null);

	const revoke = useCallback(async () => {
		if (!pending) return;
		try {
			onRevoked(
				await invoke<IMcpStatus>("local_mcp_revoke_token", { id: pending.id }),
			);
		} catch (error) {
			toast.error(String(error));
		} finally {
			setPending(null);
		}
	}, [pending, onRevoked]);

	return (
		<div className="flex w-full flex-col gap-3 rounded-lg border p-4">
			<h2 className="flex items-center gap-2 font-medium">
				<KeyRound className="size-4" aria-hidden />
				{t("mcpTokens", "Tokens")}
			</h2>
			{tokens.length === 0 ? (
				<p className="text-sm text-muted-foreground">
					{t("mcpNoTokens", "No tokens yet. Connect an agent to create one.")}
				</p>
			) : (
				<ul className="flex flex-col gap-2">
					{tokens.map((token) => (
						<TokenRow key={token.id} token={token} onRevoke={setPending} />
					))}
				</ul>
			)}
			<AlertDialog
				open={pending !== null}
				onOpenChange={(open) => !open && setPending(null)}
			>
				<AlertDialogContent>
					<AlertDialogHeader>
						<AlertDialogTitle>
							{t("mcpRevokeTitle", 'Revoke "{{name}}"?', {
								name: pending?.name ?? "",
							})}
						</AlertDialogTitle>
						<AlertDialogDescription>
							{t(
								"mcpRevokeDescription",
								"The agent using this token loses access immediately.",
							)}
						</AlertDialogDescription>
					</AlertDialogHeader>
					<AlertDialogFooter>
						<AlertDialogCancel>{t("mcpCancel", "Cancel")}</AlertDialogCancel>
						<AlertDialogAction onClick={revoke}>
							{t("mcpRevoke", "Revoke")}
						</AlertDialogAction>
					</AlertDialogFooter>
				</AlertDialogContent>
			</AlertDialog>
		</div>
	);
}

export default function McpSettingsPage() {
	const { t } = useTranslation("settings");
	const [status, setStatus] = useState<IMcpStatus | null>(null);
	const [revealed, setRevealed] = useState<IRevealedToken | null>(null);

	useEffect(() => {
		invoke<IMcpStatus>("local_mcp_status")
			.then(setStatus)
			.catch((error) => toast.error(String(error)));
	}, []);

	const created = useCallback((next: IMcpStatus, secret: IRevealedToken) => {
		setStatus(next);
		setRevealed(secret);
	}, []);

	const closeSecret = useCallback(() => setRevealed(null), []);

	return (
		<main className="flex min-h-0 w-full flex-1 flex-col overflow-y-auto">
			<div className="container mx-auto flex w-full max-w-3xl flex-col gap-6 px-4 py-4">
				<Link
					href="/settings"
					className="inline-flex w-fit items-center gap-2 text-sm text-muted-foreground hover:text-foreground"
				>
					<ArrowLeft className="size-4" aria-hidden />
					{t("mcpBackToSettings", "Settings")}
				</Link>
				<div className="space-y-2">
					<h1 className="text-3xl font-bold tracking-tight">
						{t("mcpTitle", "Local MCP server")}
					</h1>
					<p className="text-muted-foreground">
						{t(
							"mcpPageDescription",
							"Let coding agents build and manage Flow-Like on this computer, including offline apps.",
						)}
					</p>
				</div>
				{status && (
					<>
						<ServerCard status={status} onChange={setStatus} />
						<ExplanationCard />
						<ConnectCard status={status} onCreated={created} />
						<TokenList tokens={status.tokens} onRevoked={setStatus} />
					</>
				)}
				<SecretDialog revealed={revealed} onClose={closeSecret} />
			</div>
		</main>
	);
}
