"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import type { DeploymentCatalog } from "../../../../lib/device-management/deployment";
import { queries } from "../../../../lib/device-management/hub/queries";
import {
	DEFAULT_ISOLATION,
	type DeployDraft,
	type DeployOverrides,
	type DeployTargetDraft,
	type IsolationDraft,
	draftWithoutSecrets,
} from "../../../../lib/device-management/model/deploy-plan";
import type { DeployRunState } from "../../../../lib/device-management/model/deploy-run";
import type {
	DeployRoute,
	DeployStepId,
	DevicesScope,
} from "../../../../lib/device-management/model/types";
import { useAreaTime } from "../primitives/area-context";
import { useDeviceWorkspace } from "../workspace/device-workspace-provider";
import {
	deploySteps,
	exceptionText,
	issueText,
	planNames,
	prepareFailureText,
	whereGateText,
} from "./deploy-copy";
import {
	type BlockingContext,
	reviewHold,
	stepBlocking,
} from "./deploy-wizard";
import { targetsHaveModelStore } from "./desktop-export";
import {
	blockerOf,
	useReviewContext,
	useReviewTargets,
} from "./steps/review-step";
import { SAFE_UPDATE_TIMINGS, type SafeUpdateTimings } from "./update-path";
import { type DeployDraftState, useDeployDraft } from "./use-deploy-draft";
import {
	type DeployPrepareState,
	useDeployPrepare,
} from "./use-deploy-prepare";
import {
	deployRunTitleRef,
	deployWhat,
	setDeployRunExtras,
	useDeployRun,
} from "./use-deploy-run";

/*
 * The deploy wizard without its pages, for callers that are not a person at the
 * wizard (the desktop's local MCP server). It runs the wizard's own draft,
 * preparation, review reads and checks, so a deploy it starts passes exactly the
 * gates the wizard's Deploy button does.
 */

export type DeployTargetPatch = Partial<
	Pick<DeployTargetDraft, "choices" | "serveBoth">
> & { over?: Partial<DeployOverrides> };

export interface DeployDriverRequest {
	route: DeployRoute;
	scope: DevicesScope;
	/** Changes to the wizard's draft, applied once on top of its defaults. */
	draft?: Partial<DeployDraft>;
	/** Changes per device; a device not in the route is added. */
	targets?: Readonly<Record<string, DeployTargetPatch>>;
	/** `plan` reports what the wizard would show; `deploy` prepares, reviews and starts the run when nothing blocks. */
	action: "plan" | "deploy";
	timings?: SafeUpdateTimings;
	startStopped?: boolean;
	/** How long devices may take to connect and reads to arrive before the plan is reported as it is. */
	settleMs: number;
}

export interface DeployDriverReport {
	status: "planned" | "blocked" | "started";
	/** False when the report was cut short by `settleMs` while something still loaded. */
	settled: boolean;
	deploymentId: string;
	[field: string]: unknown;
}

interface DeployDriverProps {
	request: DeployDriverRequest;
	onReport(report: DeployDriverReport): void;
	onError(error: Error): void;
}

const NO_STEPS_BLOCKING = new Set(["review", "rollout", "copy_upload"]);
/** Steps whose frame checks need no preparation: they decide whether preparing may start. */
const PLAN_STEPS: readonly DeployStepId[] = [
	"what",
	"where",
	"settings",
	"endpoint",
];
const NOT_PREPARED: DeployPrepareState = {
	state: "idle",
	checks: [],
	prepared: null,
	failure: null,
	imported: false,
	again: () => {},
	importCopy: () => {},
};

function keysOf(values: Readonly<Record<string, string>> | undefined) {
	return Object.keys(values ?? {});
}

/** Updates send only edited values: every value the caller sets counts as edited, as in the Settings step. */
function editedBy(request: DeployDriverRequest): string[] {
	const fromTargets = Object.values(request.targets ?? {}).flatMap((patch) => [
		...keysOf(patch.over?.vars),
		...keysOf(patch.over?.secrets),
	]);
	return [
		...keysOf(request.draft?.vars),
		...keysOf(request.draft?.secrets),
		...fromTargets,
	];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
	!!value && typeof value === "object" && !Array.isArray(value);

/** A caller's object changes the fields it names and keeps the rest; a null or a new object replaces. */
function mergedObject<T>(current: T, patch: T): T {
	return isRecord(current) && isRecord(patch)
		? ({ ...current, ...patch } as T)
		: patch;
}

const MERGED_DRAFT_KEYS = [
	"endpoint",
	"approval",
	"isolation",
	"spending",
	"writes",
] as const satisfies readonly (keyof DeployDraft)[];

function patchedTarget(
	target: DeployTargetDraft,
	patch: DeployTargetPatch,
	isolation: IsolationDraft,
): DeployTargetDraft {
	const over = patch.over
		? {
				...target.over,
				...patch.over,
				...(patch.over.isolation
					? {
							isolation: mergedObject(
								target.over.isolation ?? isolation,
								patch.over.isolation,
							),
						}
					: {}),
			}
		: null;
	return {
		...target,
		...(patch.choices
			? { choices: { ...target.choices, ...patch.choices } }
			: {}),
		...(patch.serveBoth ? { serveBoth: [...patch.serveBoth] } : {}),
		...(over ? { over } : {}),
	};
}

/** The draft fields a caller may set: the entry, app, deploy id and targets stay the wizard's. */
function callerPatch(
	draft: DeployDraft,
	patch: Partial<DeployDraft> | undefined,
): Partial<DeployDraft> {
	const {
		entry: _entry,
		ctx: _ctx,
		appId: _appId,
		deploymentId: _deploymentId,
		targets: _targets,
		...rest
	} = patch ?? {};
	const merged: Record<string, unknown> = { ...rest };
	for (const key of MERGED_DRAFT_KEYS)
		if (key in rest) merged[key] = mergedObject(draft[key], rest[key]);
	return merged as Partial<DeployDraft>;
}

/** Applies the caller's choices once the app is known; true afterwards. */
function useApplied(state: DeployDraftState, request: DeployDriverRequest) {
	const [applied, setApplied] = useState(false);
	const ready = !state.loading && !state.error;
	useEffect(() => {
		if (applied || !ready) return;
		const { draft } = state;
		const edited = editedBy(request);
		const patch: Partial<DeployDraft> = {
			...callerPatch(draft, request.draft),
			...(edited.length
				? { edited: [...new Set([...draft.edited, ...edited])] }
				: {}),
		};
		if (Object.keys(patch).length) state.update(patch);
		const isolation = patch.isolation ?? draft.isolation ?? DEFAULT_ISOLATION;
		for (const [deviceId, change] of Object.entries(request.targets ?? {})) {
			state.toggleDevice(deviceId, true);
			state.updateTarget(deviceId, (target) =>
				patchedTarget(target, change, isolation),
			);
		}
		setApplied(true);
	}, [applied, ready, state, request]);
	return applied;
}

/** Nothing the plan reads is still on its way: definitions, device connections, the selected devices' services. */
function planSettled(state: DeployDraftState, listRead: boolean): boolean {
	if (!listRead || state.loading || state.definitions.loading) return false;
	const known = new Map(state.devices.map((device) => [device.id, device]));
	return state.draft.targets.every(({ deviceId }) => {
		const device = known.get(deviceId);
		return (
			!device ||
			device.isLive ||
			device.locked ||
			device.gate !== null ||
			device.live.kind === "failed" ||
			device.live.kind === "unreachable"
		);
	});
}

/** The hub's device list answered: until then every device looks unknown. */
function useDeviceListRead(): boolean {
	const workspace = useDeviceWorkspace();
	const list = useQuery(queries.list(workspace.hub));
	return list.isSuccess || list.isError;
}

/** True once `ms` passed after `from` became true. */
function useDeadline(ms: number, from = true): boolean {
	const [passed, setPassed] = useState(false);
	useEffect(() => {
		if (!from) return;
		const timer = setTimeout(() => setPassed(true), ms);
		return () => clearTimeout(timer);
	}, [ms, from]);
	return passed;
}

function useAnnounce() {
	const { t } = useTranslation("devices");
	return useCallback(
		(what: string) => (state: DeployRunState) => {
			const done = state.rows.filter((row) => row.state === "done").length;
			toast(
				t(
					"devices:deployShip.toast.finished",
					"{{what}} deployed to {{done, number}} of {{total, number}} devices",
					{ what, done, total: state.rows.length },
				),
			);
		},
		[t],
	);
}

function secretNames(draft: DeployDraft) {
	return {
		secrets: keysOf(draft.secrets),
		endpointToken: draft.endpoint.tokenValue !== "",
		targets: Object.fromEntries(
			draft.targets.map((target) => [
				target.deviceId,
				{
					secrets: keysOf(target.over.secrets),
					token: !!target.over.token,
				},
			]),
		),
	};
}

function useReport(
	state: DeployDraftState,
	prepare: DeployPrepareState,
	prepared: boolean,
) {
	const { t } = useTranslation("devices");
	const time = useAreaTime();
	const { plan, check, facts, devices } = state;
	return useCallback(() => {
		const names = planNames(t, plan, facts, time.at);
		const context: BlockingContext = { t, time, state, prepare };
		const steps = deploySteps(state.mode).filter(
			(step) => !NO_STEPS_BLOCKING.has(step),
		);
		const blockers = Object.fromEntries(
			steps.flatMap((step) => {
				if (step === "how" && !prepared) return [];
				const blocking = stepBlocking(step, context);
				return blocking ? [[step, blocking]] : [];
			}),
		);
		const picked = new Set(plan.targets.map((target) => target.deviceId));
		return {
			app: state.app
				? {
						id: state.app.id,
						name: state.app.name,
						mode: state.mode,
						version: state.versionLabel ?? null,
						canReadFlows: state.canReadFlows,
						events: state.app.events.map((event) => ({
							id: event.id,
							name: event.name,
							eventType: event.event_type,
						})),
					}
				: null,
			entry: state.draft.entry,
			draft: draftWithoutSecrets(state.draft),
			secretsSet: secretNames(state.draft),
			devices: devices.map((device) => ({
				id: device.id,
				name: device.name,
				selected: picked.has(device.id),
				keyState: device.keyState,
				locked: device.locked,
				live: device.live.kind,
				presence: device.presence,
				platform: device.platform ?? null,
				gate: device.gate
					? whereGateText(t, device.gate, device.name, time)
					: null,
				servicesOfApp: (device.services ?? [])
					.filter((service) => service.projectId === state.draft.appId)
					.map((service) => ({
						serviceId: service.serviceId,
						events: service.events?.map((event) => event.event_id) ?? null,
					})),
			})),
			services: plan.services,
			targets: plan.targets,
			variables: facts.app?.variables ?? null,
			definitions: {
				loading: state.definitions.loading,
				known: state.definitions.known,
				error: state.definitions.error ?? null,
			},
			unresolved: state.unresolved,
			issues: check.issues.map((issue) => ({
				code: issue.code,
				step: issue.step,
				severity: issue.severity,
				deviceId: issue.deviceId ?? null,
				text: issueText(t, issue, names),
			})),
			exceptions: check.exceptions.map((exception) => ({
				code: exception.code,
				step: exception.step,
				deviceId: exception.deviceId,
				tone: exception.tone,
				...exceptionText(t, exception, plan, facts, time.at),
			})),
			blockers,
			preparation: prepared
				? {
						state: prepare.state,
						checks: prepare.checks,
						failure: prepare.failure
							? prepareFailureText(
									t,
									prepare.failure,
									plan,
									facts.hub?.hubTypes,
								)
							: null,
					}
				: null,
		};
	}, [t, time, state, prepare, prepared, plan, check, facts, devices]);
}

/** Renders nothing; reports once through `onReport` (or `onError`), then its host unmounts it. */
export function DeployDriver({
	request,
	onReport,
	onError,
}: Readonly<DeployDriverProps>) {
	const state = useDeployDraft(request.route, request.scope, {
		persist: false,
		fresh: true,
	});
	const { plan, check } = state;
	const applied = useApplied(state, request);
	const deadline = useDeadline(request.settleMs);
	const listRead = useDeviceListRead();
	const settled = applied && planSettled(state, listRead);
	const deploying = request.action === "deploy";
	const time = useAreaTime();
	const { t } = useTranslation("devices");

	const planBlocked = useMemo(() => {
		if (!settled) return true;
		if (check.firstBlocking || !state.canReadFlows) return true;
		const context: BlockingContext = { t, time, state, prepare: NOT_PREPARED };
		return PLAN_STEPS.some((step) => !!stepBlocking(step, context));
	}, [settled, check.firstBlocking, state, t, time]);

	const prepare = useDeployPrepare(plan, {
		enabled: deploying && settled && !planBlocked,
		hubTypes: state.facts.hub?.hubTypes,
		modelStore: targetsHaveModelStore(
			plan.targets,
			(deviceId) => state.facts.devices[deviceId]?.features,
		),
	});
	const preparedBundle = prepare.prepared;
	const { setCatalog } = state;
	const approved = preparedBundle?.approved?.catalog ?? null;
	// The approved definitions reach the plan one render later; nothing is decided on the plan before them.
	const [planCatalog, setPlanCatalog] = useState<DeploymentCatalog | null>(
		null,
	);
	useEffect(() => {
		setCatalog(approved);
		setPlanCatalog(approved);
	}, [setCatalog, approved]);

	const prepareDone = prepare.state === "ready" || prepare.state === "blocked";
	const report = useReport(
		state,
		prepare,
		deploying && prepare.state !== "idle",
	);
	const reviewContext = useReviewContext(plan);
	const items = useReviewTargets({ plan, prepared: preparedBundle });
	const reviewSettled = !items.some((item) => item.unread === "loading");
	const reviewDeadline = useDeadline(request.settleMs, prepareDone);

	const announce = useAnnounce();
	const run = useDeployRun(plan, {
		title: deployRunTitleRef(plan),
		oneAtATime: state.draft.order === "one",
		stopOnFail: state.draft.stopOnFail,
	});
	const timings = request.timings ?? SAFE_UPDATE_TIMINGS;
	const done = useRef(false);
	const finish = useCallback(
		(
			status: DeployDriverReport["status"],
			complete: boolean,
			extra: Record<string, unknown> = {},
		) => {
			if (done.current) return;
			done.current = true;
			try {
				onReport({
					...report(),
					...extra,
					status,
					settled: complete,
					deploymentId: state.draft.deploymentId,
				});
			} catch (error) {
				onError(error instanceof Error ? error : new Error(String(error)));
			}
		},
		[report, state.draft.deploymentId, onReport, onError],
	);

	useEffect(() => {
		if (done.current) return;
		if (state.error) {
			onError(state.error);
			done.current = true;
			return;
		}
		if (!settled && !deadline) return;
		if (!deploying) {
			finish("planned", settled);
			return;
		}
		if (planBlocked) {
			finish("blocked", settled);
			return;
		}
		if (!prepareDone || planCatalog !== approved) return;
		if (!preparedBundle) {
			finish("blocked", true);
			return;
		}
		if (!reviewSettled && !reviewDeadline) return;
		const context: BlockingContext = { t, time, state, prepare };
		const hold = reviewHold(context);
		const blocker = blockerOf(
			reviewContext,
			{
				check,
				...(check.firstBlocking
					? {
							blockingText: issueText(
								t,
								check.firstBlocking,
								planNames(t, plan, state.facts, time.at),
							),
						}
					: {}),
			},
			items,
			{ timings },
		);
		const review = items.map((item) => ({
			key: item.key,
			deviceId: item.target.deviceId,
			serviceId: item.service.serviceId,
			kind: item.service.kind,
			hosted: item.hosted,
			strategy: item.strategy?.strategy ?? null,
			problem: item.problem ?? null,
			unread: item.unread ?? null,
			bytes: item.bytes ?? null,
		}));
		if (hold || blocker || !items.length) {
			finish("blocked", reviewSettled, {
				review,
				reviewBlocker:
					hold?.text ??
					blocker?.text ??
					t(
						"devices:deployShip.review.noDevicesText",
						"Pick devices in Where to see the plan.",
					),
			});
			return;
		}
		setDeployRunExtras(state.draft.deploymentId, {
			prepared: preparedBundle,
			timings,
			startStopped: request.startStopped === true,
			route: { ...request.route, step: "rollout" },
			announce: announce(deployWhat(plan)),
		});
		run.start();
		finish("started", true, { review });
	});

	return null;
}
