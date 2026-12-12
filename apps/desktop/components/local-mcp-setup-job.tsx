"use client";

import { useGateText } from "@flow-like/flow-like-ui/components/settings/devices/app/app-shared";
import {
	Field,
	SecretInput,
} from "@flow-like/flow-like-ui/components/settings/devices/primitives/form-fields";
import { Mono } from "@flow-like/flow-like-ui/components/settings/devices/setup/setup-parts";
import {
	NAME_MAX_BYTES,
	PASSWORD_MAX_BYTES,
	PASSWORD_MIN_BYTES,
	type SetupMode,
	duplicateName,
	freshDraft,
	modeAvailable,
	nameIssue,
	packsAgent,
	passwordIssue,
	repeatIssue,
	suggestName,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/setup-state";
import {
	passwordIssueText,
	repeatIssueText,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/steps/password-step";
import {
	type SetupChecks,
	useSetupChecks,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/use-setup-checks";
import {
	type PrepareSetup,
	type SetupFailure,
	useSetupCreate,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/use-setup-create";
import {
	useKnownRelease,
	useSetupLimits,
	useTakenNames,
} from "@flow-like/flow-like-ui/components/settings/devices/setup/use-setup-facts";
import {
	useHubSupport,
	usePendingSetups,
} from "@flow-like/flow-like-ui/components/settings/devices/workspace";
import { Button } from "@flow-like/flow-like-ui/components/ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@flow-like/flow-like-ui/components/ui/dialog";
import { prepareDevicePackage } from "@flow-like/flow-like-ui/lib/device-management/setup";
import { Trans, useTranslation } from "@flow-like/locales";
import { Loader2 } from "lucide-react";
import {
	type FormEvent,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import type { HostedJob } from "../lib/local-mcp-ui/hosted-jobs";
import { showMainWindow } from "../lib/local-mcp-ui/main-window";
import type { SetupCreateArgs } from "../lib/local-mcp-ui/setup-args";

interface JobProps {
	readonly job: HostedJob;
}

export interface SetupJobInput extends Partial<SetupCreateArgs> {
	readonly action: "options" | "create";
}

export interface SetupCreated {
	readonly deviceId: string;
	readonly enrollmentId?: string;
	readonly name: string;
	readonly target: string;
	readonly mode: SetupMode;
	readonly host: string;
	readonly expiresAt: number;
	readonly releaseEndsAt?: number;
	readonly deferredDownload: boolean;
	readonly backup: "saved" | "local_only" | "limit" | "off";
	readonly packageBlob: Blob;
	readonly keyBackupBlob: Blob;
}

const SETTLE_LIMIT_MS = 25_000;
const PASSWORD_LIMIT_MS = 5 * 60_000;
const NO_DRAFT = freshDraft();
const RELEASE_PENDING = new Set(["checking", "waiting"]);

function isSettled(checks: SetupChecks): boolean {
	const { readiness, release } = checks;
	if (readiness.state === "checking") return false;
	if (readiness.state === "failed") return true;
	if (readiness.refreshing) return false;
	return !readiness.data.ready || !RELEASE_PENDING.has(release.state);
}

/** Everything the wizard's first steps read, plus whether those reads have come in (or ran out of time). */
function useSetupFacts() {
	const checks = useSetupChecks();
	const known = useKnownRelease(checks);
	const limits = useSetupLimits();
	const taken = useTakenNames(NO_DRAFT);
	const pending = usePendingSetups();
	const { host } = useHubSupport();
	const gateText = useGateText();
	const [gaveUp, setGaveUp] = useState(false);
	useEffect(() => {
		const timer = setTimeout(() => setGaveUp(true), SETTLE_LIMIT_MS);
		return () => clearTimeout(timer);
	}, []);
	return {
		checks,
		...known,
		limits,
		taken,
		pending,
		host,
		gateText,
		settled: gaveUp || isSettled(checks),
	};
}
type SetupFacts = ReturnType<typeof useSetupFacts>;

function blockerOf({ checks, gateText }: SetupFacts): string | undefined {
	if (checks.pass) return undefined;
	const { readiness, release } = checks;
	if (readiness.state === "failed")
		return `The hub could not be reached to check device setup: ${readiness.error.message}`;
	if (readiness.state === "loaded" && !readiness.data.ready)
		return `The hub is not ready for device setup: ${readiness.data.checks
			.filter((check) => !check.ready)
			.map((check) => `${check.id}: ${check.message}`)
			.join("; ")}`;
	if (release.state !== "verified")
		return `The signed agent release is not usable (${release.state}${
			"detail" in release ? `: ${release.detail}` : ""
		}).`;
	const gate = checks.gate.ok ? null : gateText(checks.gate);
	return gate
		? `Device setup is not available: ${gate.reason}`
		: "Device setup is not ready yet.";
}

function nameProblem(
	name: string,
	taken: readonly string[],
): string | undefined {
	const issue = nameIssue(name);
	if (issue)
		return {
			empty: "name is empty.",
			control: "name must not contain control characters.",
			edge_space: "name must not start or end with a space.",
			too_long: `name is longer than ${NAME_MAX_BYTES} bytes.`,
		}[issue.code];
	const other = duplicateName(name, taken);
	return other
		? `A device or waiting setup is already called '${other}'. Choose another name.`
		: undefined;
}

function optionsReport(facts: SetupFacts) {
	const { checks, options, limits, taken, pending, host, release, gateText } =
		facts;
	const blocker = blockerOf(facts);
	return {
		ready: !blocker,
		...(blocker ? { blocker } : {}),
		hub: {
			host,
			checks:
				checks.readiness.state === "loaded" ? checks.readiness.data.checks : [],
			release: release
				? {
						version: release.manifest.release_version,
						sequence: release.manifest.sequence,
						expiresAt: release.manifest.expires_at,
					}
				: { state: checks.release.state },
		},
		gate: checks.gate.ok
			? { ok: true }
			: { ok: false, reason: gateText(checks.gate)?.reason },
		limits,
		targets: options.map((option) => ({
			target: option.target,
			available: option.available,
			modes: (["binary", "docker", "both"] as const).filter((mode) =>
				modeAvailable(option, mode),
			),
			agentBytes: option.size ?? null,
			downloadsAgentOnFirstStart: option.deferredDownload,
		})),
		nameRules: {
			maxBytes: NAME_MAX_BYTES,
			note: "No control characters, no leading or trailing space, not used by another device or waiting setup (compared without case).",
		},
		passwordRules: {
			minBytes: PASSWORD_MIN_BYTES,
			maxBytes: PASSWORD_MAX_BYTES,
			note: "The person types it in the Flow-Like window when create runs; it never passes through the agent.",
		},
		takenNames: taken,
		suggestedName: suggestName(taken)?.name ?? null,
		waitingSetups: pending
			.filter((setup) => setup.state === "pending")
			.map(({ name, enrollmentId, deviceId, expiresAt }) => ({
				name,
				enrollmentId,
				deviceId: deviceId ?? null,
				expiresAt,
			})),
	};
}

function OptionsJob({ job }: JobProps) {
	const facts = useSetupFacts();
	useEffect(() => {
		if (facts.settled) job.resolve(optionsReport(facts));
	}, [facts, job]);
	return null;
}

function failureText(failure: SetupFailure | undefined): string {
	if (!failure)
		return "The device setup did not start; another setup may be running in Flow-Like.";
	const step = `while it was in the '${failure.phase}' step`;
	const detail = failure.detail ? `: ${failure.detail}` : ".";
	switch (failure.kind) {
		case "limit":
			return `The hub's limits refused the setup${detail}${
				failure.retryAfterS ? ` Retry in ${failure.retryAfterS} seconds.` : ""
			}`;
		case "hub_refused":
			return `The hub refused the setup ${step}${detail}`;
		case "hub_unreachable":
			return `The hub could not be reached ${step}. Check the connection and retry.`;
		case "download":
			return `The agent release could not be fetched or did not match the signed release${detail}`;
		case "cancel_failed":
			return "The setup failed and the hub still holds its reservation. Cancel it under Settings > Devices > pending setups.";
		case "gated":
			return "The hub's checks no longer allow device setup. Run options again.";
		default:
			return `The setup failed on this computer ${step}${detail}`;
	}
}

interface PasswordDialogProps {
	readonly name: string;
	readonly busy: boolean;
	onCancel(): void;
	onSubmit(password: string): void;
}

function PasswordDialog({
	name,
	busy,
	onCancel,
	onSubmit,
}: PasswordDialogProps) {
	const { t } = useTranslation("settings");
	const { t: devices } = useTranslation("devices");
	const [password, setPassword] = useState("");
	const [repeat, setRepeat] = useState("");
	const [tried, setTried] = useState(false);
	const first = passwordIssue(password);
	const second = repeatIssue(password, repeat);
	useEffect(() => {
		void showMainWindow();
	}, []);
	const submit = (event: FormEvent) => {
		event.preventDefault();
		if (busy) return;
		if (first || second) return setTried(true);
		onSubmit(password);
	};
	return (
		<Dialog
			open
			onOpenChange={(open) => (open || busy ? undefined : onCancel())}
		>
			<DialogContent className="sm:max-w-lg">
				<form onSubmit={submit} noValidate className="flex flex-col gap-4">
					<DialogHeader>
						<DialogTitle>
							{t("mcpSetupDeviceTitle", "Set up a device")}
						</DialogTitle>
						<DialogDescription>
							{t(
								"mcpSetupDeviceDescription",
								"An agent connected to Flow-Like is setting up the device {{name}}. Choose the password that locks its owner keys on this computer. The agent never sees it.",
								{ name },
							)}
						</DialogDescription>
					</DialogHeader>
					<Field
						id="mcp-setup-password"
						label={
							<Trans
								t={devices}
								i18nKey="setup.password.label"
								defaults="Device password for <1/>"
								components={{ 1: <Mono>{name}</Mono> }}
							/>
						}
						error={
							first && (tried || !!password)
								? passwordIssueText(devices, first)
								: undefined
						}
					>
						<SecretInput
							value={password}
							onValueChange={setPassword}
							minBytes={PASSWORD_MIN_BYTES}
							maxBytes={PASSWORD_MAX_BYTES}
							autoComplete="new-password"
							autoCapitalize="off"
							disabled={busy}
						/>
					</Field>
					<Field
						id="mcp-setup-repeat"
						label={devices("setup.password.repeatLabel", "Repeat the password")}
						error={
							second && (tried || !!repeat)
								? repeatIssueText(devices, second)
								: undefined
						}
					>
						<SecretInput
							value={repeat}
							onValueChange={setRepeat}
							autoComplete="new-password"
							autoCapitalize="off"
							disabled={busy}
						/>
					</Field>
					<DialogFooter>
						<Button
							type="button"
							variant="outline"
							disabled={busy}
							onClick={onCancel}
						>
							{t("mcpCancel", "Cancel")}
						</Button>
						<Button type="submit" disabled={busy}>
							{busy ? <Loader2 className="size-4 animate-spin" /> : null}
							{busy
								? t("mcpSetupDeviceBusy", "Creating the setup package…")
								: t("mcpSetupDeviceCreate", "Create device")}
						</Button>
					</DialogFooter>
				</form>
			</DialogContent>
		</Dialog>
	);
}

type Prepared = Awaited<ReturnType<PrepareSetup>>;

function CreateJob({ job }: JobProps) {
	const input = job.input as SetupJobInput;
	const facts = useSetupFacts();
	const { checks, options, host, taken, release, settled } = facts;
	const captured = useRef<Prepared | undefined>(undefined);
	const prepare = useCallback<PrepareSetup>(async (request) => {
		const prepared = await prepareDevicePackage(request);
		captured.current = prepared;
		return prepared;
	}, []);
	const create = useSetupCreate(prepare);
	const [phase, setPhase] = useState<"checking" | "password" | "creating">(
		"checking",
	);
	const [startFailed, setStartFailed] = useState(false);
	const name = input.name ?? "";
	const option = options.find((item) => item.target === input.target);
	const mode = input.mode as SetupMode;

	useEffect(() => {
		if (!settled || phase !== "checking") return;
		const problem =
			blockerOf(facts) ??
			nameProblem(name, taken) ??
			(modeAvailable(option, mode)
				? undefined
				: `target ${input.target} does not offer mode ${mode}. Call options to see the platforms and modes.`);
		if (problem) job.reject(new Error(problem));
		else setPhase("password");
	}, [settled, phase, facts, name, taken, option, mode, input.target, job]);

	useEffect(() => {
		if (phase !== "password") return;
		const timer = setTimeout(
			() =>
				job.reject(
					new Error(
						"The person did not enter the device password in Flow-Like in time. Nothing was created.",
					),
				),
			PASSWORD_LIMIT_MS,
		);
		return () => clearTimeout(timer);
	}, [phase, job]);

	useEffect(() => {
		if (startFailed && create.run.status !== "running")
			job.reject(new Error(failureText(create.run.failure)));
	}, [startFailed, create.run, job]);

	const cancel = useCallback(
		() =>
			job.reject(
				new Error("The person cancelled the device setup in Flow-Like."),
			),
		[job],
	);

	const submit = useCallback(
		async (password: string) => {
			const { verified, config } = checks;
			if (!verified || !config || !release || !option) {
				job.reject(
					new Error(
						"The hub's setup checks or the signed release changed while the person typed the password. Nothing was created: call options, then create again.",
					),
				);
				return;
			}
			setPhase("creating");
			let result: Awaited<ReturnType<typeof create.start>>;
			try {
				result = await create.start({
					name,
					password,
					target: option.target,
					mode,
					backup: input.backup ?? true,
					packsAgent: packsAgent(option, mode),
					release: config,
					verified,
					gateExtra: { readinessOk: true, releaseTrust: true },
				});
			} catch (error) {
				job.reject(error instanceof Error ? error : new Error(String(error)));
				return;
			}
			const prepared = captured.current;
			captured.current = undefined;
			if (!result || !prepared) return setStartFailed(true);
			const releaseEndsAt = verified.manifest.expires_at;
			const expiresAt = result.registration?.expiresAt;
			job.resolve({
				deviceId: result.deviceId,
				...(result.registration
					? { enrollmentId: result.registration.enrollmentId }
					: {}),
				name,
				target: input.target ?? "",
				mode,
				host,
				expiresAt: expiresAt ?? result.finishedAt + facts.limits.lifetimeS,
				...(expiresAt !== undefined && releaseEndsAt < expiresAt
					? { releaseEndsAt }
					: {}),
				deferredDownload: !!option?.deferredDownload,
				backup: result.outcome,
				packageBlob: prepared.package,
				keyBackupBlob: prepared.backup,
			} satisfies SetupCreated);
		},
		[
			checks,
			release,
			create,
			name,
			option,
			input,
			mode,
			host,
			facts.limits,
			job,
		],
	);

	if (phase === "checking") return null;
	return (
		<PasswordDialog
			name={name}
			busy={phase === "creating"}
			onCancel={cancel}
			onSubmit={(password) => void submit(password)}
		/>
	);
}

/** Device setup for an agent: the wizard's checks and package build, with the password typed by the person in this window. */
export function SetupJob({ job }: JobProps) {
	return (job.input as SetupJobInput).action === "create" ? (
		<CreateJob job={job} />
	) : (
		<OptionsJob job={job} />
	);
}
