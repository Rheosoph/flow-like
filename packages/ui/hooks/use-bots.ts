"use client";

import { i18n, useTranslation } from "@flow-like/locales";
import {
	type QueryClient,
	keepPreviousData,
	useMutation,
	useQueries,
	useQuery,
	useQueryClient,
} from "@tanstack/react-query";
import { useCallback, useEffect, useMemo } from "react";
import { approvalResponseRequest } from "../components/bots-tab/approval-entry";
import { adaptiveRefetchInterval } from "../lib/adaptive-polling";
import { botSecretRequest } from "../lib/bot-secret-sealing";
import { BOT_CONNECTOR_SIGNED_IN } from "../lib/oauth/service";
import {
	AUTO_APPROVE_TOOL,
	SCOPE_ALL,
	isAutoApproveGrant,
} from "../lib/tool-grant-scopes";
import { useBackend } from "../state/backend-state";
import type {
	IBotDiscordInput,
	IBotDiscordView,
} from "../state/backend-state/bot-channels-state";
import type {
	BotApprovalDecision,
	BotSystemKey,
	IBot,
	IBotApprovalItemDecision,
	IBotConnector,
	IBotRestrictions,
	IBotSkill,
	IBotState,
	IBotWebhook,
	ICalendarFeed,
	ICalendarRange,
	ICalendarWake,
	IConnectorSignIn,
	IConnectorSignInRequest,
	ICreateBotConnectorRequest,
	ICreateBotRequest,
	ICreateBotSkillRequest,
	ICreateBotTaskRequest,
	IIssuedBotWebhook,
	ISealedApprovalAnswer,
	IUpdateBotConnectorRequest,
	IUpdateBotRequest,
	IUpdateBotSkillRequest,
	IUpdateBotTaskRequest,
	IUpdateCalendarFeed,
	IUpdateCalendarWake,
	IUpsertBotSecretRequest,
} from "../state/backend-state/bot-state";
import type {
	IInboxApproval,
	IInboxState,
} from "../state/backend-state/inbox-state";
import { inboxKeys } from "./use-inbox";

export const botKeys = {
	all: ["bots"] as const,
	list: () => [...botKeys.all, "list"] as const,
	detail: (botId: string) => [...botKeys.all, "detail", botId] as const,
	apps: (botId: string) => [...botKeys.all, "apps", botId] as const,
	secrets: (botId: string) => [...botKeys.all, "secrets", botId] as const,
	toolGrants: (botId: string) =>
		[...botKeys.all, "tool-grants", botId] as const,
	permissions: (botId: string) =>
		[...botKeys.all, "permissions", botId] as const,
	presence: () => [...botKeys.all, "presence"] as const,
	webhooks: (botId: string) => [...botKeys.all, "webhooks", botId] as const,
	tasks: (botId: string) => [...botKeys.all, "tasks", botId] as const,
	calendar: (botId: string) => [...botKeys.all, "calendar", botId] as const,
	calendarWake: (botId: string) =>
		[...botKeys.calendar(botId), "wake"] as const,
	calendarFeed: (botId: string) =>
		[...botKeys.calendar(botId), "feed"] as const,
	calendarRange: (botId: string, from: string, to: string) =>
		[...botKeys.calendar(botId), "range", from, to] as const,
	skills: (botId: string) => [...botKeys.all, "skills", botId] as const,
	connectors: (botId: string) => [...botKeys.all, "connectors", botId] as const,
	connectedAccounts: () => [...botKeys.all, "connected-accounts"] as const,
	mailAddress: (botId: string) =>
		[...botKeys.all, "mail-address", botId] as const,
	newBotMailDomain: () => [...botKeys.all, "new-bot-mail-domain"] as const,
	mailThreads: (botId: string) =>
		[...botKeys.all, "mail-threads", botId] as const,
	mailThread: (botId: string, threadId: string) =>
		[...botKeys.all, "mail-thread", botId, threadId] as const,
	avatar: (botId: string, look: string) =>
		[...botKeys.all, "avatar", botId, look] as const,
	teams: (botId: string) => [...botKeys.all, "teams", botId] as const,
	teamsAccess: (botId: string) => [...botKeys.teams(botId), "access"] as const,
	channelLinks: (botId: string) =>
		[...botKeys.all, "channel-links", botId] as const,
	discord: (botId: string) => [...botKeys.all, "discord", botId] as const,
};

const BOT_STALE_TIME = 30_000;

function requireBotState(state: IBotState | undefined): IBotState {
	if (!state)
		throw new Error(
			i18n.t(
				"bots:errors.signInRequired",
				"Bots need a signed-in Flow-Like account",
			),
		);
	return state;
}

function unsupported<T>(): Promise<T> {
	return Promise.reject(
		new Error(
			i18n.t(
				"bots:errors.unsupportedAction",
				"This backend does not support that bot action",
			),
		),
	);
}

/** A bot's sub is also cached as a directory entry; drop it so renamed or restyled bots redraw. */
function forgetBotLookups(queryClient: QueryClient, botId: string) {
	queryClient.invalidateQueries({ queryKey: ["lookupUserBatched", botId] });
}

/** Refresh settings written by a bot tool outside the settings editor. */
/** Every bot query: after Flux created a bot or changed another one. */
export function invalidateBots(queryClient: QueryClient) {
	void queryClient.invalidateQueries({ queryKey: botKeys.all });
}

export function invalidateBotConfiguration(
	queryClient: QueryClient,
	botId?: string | null,
) {
	void queryClient.invalidateQueries({ queryKey: botKeys.list() });
	void queryClient.invalidateQueries({
		queryKey: [...botKeys.all, "on-this-computer"],
	});
	const system =
		!botId || botId === "flux"
			? "flux"
			: botId === "general"
				? "general"
				: undefined;
	const ids = new Set([
		...(botId ? [botId] : []),
		...(queryClient.getQueryData<IBot[]>(botKeys.list()) ?? [])
			.filter((bot) => system && bot.system === system)
			.map((bot) => bot.id),
	]);
	for (const id of ids) {
		void queryClient.invalidateQueries({ queryKey: botKeys.detail(id) });
		forgetBotLookups(queryClient, id);
	}
}

function storeBot(queryClient: QueryClient, bot: IBot) {
	queryClient.setQueryData(botKeys.detail(bot.id), bot);
	queryClient.setQueryData<IBot[]>(botKeys.list(), (bots) => {
		if (!bots) return bots;
		const index = bots.findIndex((existing) => existing.id === bot.id);
		if (index === -1) return [...bots, bot];
		const next = bots.slice();
		next[index] = bot;
		return next;
	});
	if (bot.avatar_synced === false) {
		queryClient.removeQueries({ queryKey: [...botKeys.all, "avatar", bot.id] });
	}
	forgetBotLookups(queryClient, bot.id);
}

/** The signed-in account's bots, built-in bots first. Disabled without a hub account. */
export function useBots() {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.list(),
		queryFn: () => requireBotState(state).listBots(),
		enabled: Boolean(state),
		staleTime: BOT_STALE_TIME,
	});
}

async function syncBotAvatar(state: IBotState, bot: IBot): Promise<boolean> {
	if (!state.getAvatar || !state.putAvatar) return false;
	try {
		if ((await state.getAvatar(bot.id)).url) return true;
		const { botAvatarPng } = await import("../components/bots/avatar-image");
		await state.putAvatar(
			bot.id,
			bot.appearance,
			await botAvatarPng(bot.appearance),
		);
		return true;
	} catch (error) {
		console.warn(
			`[Bots] Could not upload the notification avatar of bot ${bot.id}:`,
			error,
		);
		throw error;
	}
}

/**
 * Uploads a picture of each account bot's current look the hub has none of, so its push
 * notifications show the bot. Only clients can draw a look, so the ones showing the bots do.
 */
export function useBotAvatarSync(bots: readonly IBot[] | undefined) {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	const accountBots = useMemo(
		() =>
			(bots ?? []).filter((bot) => !bot.local && bot.avatar_synced !== true),
		[bots],
	);
	useQueries({
		queries: accountBots.map((bot) => ({
			queryKey: botKeys.avatar(bot.id, JSON.stringify(bot.appearance)),
			queryFn: async () => {
				const synced = await syncBotAvatar(requireBotState(state), bot);
				if (synced) {
					queryClient.setQueryData<IBot[]>(botKeys.list(), (current) =>
						current?.map((item) =>
							item.id === bot.id ? { ...item, avatar_synced: true } : item,
						),
					);
					queryClient.setQueryData<IBot>(botKeys.detail(bot.id), (current) =>
						current ? { ...current, avatar_synced: true } : current,
					);
				}
				return synced;
			},
			enabled: Boolean(state?.getAvatar && state.putAvatar),
			staleTime: Number.POSITIVE_INFINITY,
			gcTime: 30 * 60 * 1000,
			retry: false,
			refetchOnWindowFocus: false,
			refetchOnReconnect: false,
		})),
	});
}

export function useBot(botId?: string | null) {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useQuery({
		queryKey: botKeys.detail(botId ?? ""),
		queryFn: () => requireBotState(state).getBot(botId as string),
		enabled: Boolean(state && botId),
		staleTime: BOT_STALE_TIME,
		initialData: () =>
			queryClient
				.getQueryData<IBot[]>(botKeys.list())
				?.find((bot) => bot.id === botId),
	});
}

export function useCreateBot() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: (request: ICreateBotRequest) =>
			requireBotState(state).createBot(request),
		onSuccess: (bot) => storeBot(queryClient, bot),
	});
}

/** A new custom bot copied from `botId`; only where the host offers `cloneBot`. */
export function useCloneBot() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: async (botId: string) => {
			if (!state?.cloneBot)
				throw new Error(
					i18n.t(
						"bots:errors.cloneUnsupported",
						"Bot {{botId}} can't be duplicated on this host",
						{ botId },
					),
				);
			return state.cloneBot(botId);
		},
		onSuccess: (bot) => storeBot(queryClient, bot),
	});
}

export function useUpdateBot() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			request,
		}: {
			botId: string;
			request: IUpdateBotRequest;
		}) => requireBotState(state).updateBot(botId, request),
		onSuccess: (bot) => storeBot(queryClient, bot),
	});
}

/**
 * This computer's Assistant or Flux listed beside the account's own: a second copy, which may
 * go. The account's built-ins never do.
 */
export function isBuiltInCopy(bot: IBot, bots: readonly IBot[]): boolean {
	return (
		Boolean(bot.system && bot.local) &&
		bots.some(
			(other) =>
				other.id !== bot.id && !other.local && other.system === bot.system,
		)
	);
}

/** Custom bots, and a built-in that is a second copy; a built-in that is the only one stays. */
export function isDeletableBot(bot: IBot, bots: readonly IBot[]): boolean {
	return !bot.system || isBuiltInCopy(bot, bots);
}

export function useDeleteBot() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: (botId: string) => requireBotState(state).deleteBot(botId),
		onSuccess: (_, botId) => {
			queryClient.setQueryData<IBot[]>(botKeys.list(), (bots) =>
				bots?.filter((bot) => bot.id !== botId),
			);
			queryClient.removeQueries({ queryKey: botKeys.detail(botId) });
			forgetBotLookups(queryClient, botId);
		},
	});
}

export function useBotApps(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.apps(botId ?? ""),
		queryFn: () => requireBotState(state).listBotApps(botId as string),
		enabled: Boolean(state && botId),
	});
}

export function useSetBotApp() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			appId,
			attached,
		}: {
			botId: string;
			appId: string;
			attached: boolean;
		}) =>
			attached
				? requireBotState(state).attachBotApp(botId, appId)
				: requireBotState(state).detachBotApp(botId, appId),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.apps(botId) }),
	});
}

export function useSetBotAppRestrictions() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			appId,
			restrictions,
		}: {
			botId: string;
			appId: string;
			restrictions: IBotRestrictions;
		}) =>
			requireBotState(state).setBotAppRestrictions?.(
				botId,
				appId,
				restrictions,
			) ?? unsupported<IBotRestrictions>(),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.apps(botId) }),
	});
}

export function useBotSecrets(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.secrets(botId ?? ""),
		queryFn: () => requireBotState(state).listBotSecrets(botId as string),
		enabled: Boolean(state && botId),
	});
}

export function useUpsertBotSecret() {
	const { botState: state, inboxState } = useBackend();
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: async ({
			botId,
			name,
			request,
			sealed = false,
		}: {
			botId: string;
			name: string;
			request: IUpsertBotSecretRequest;
			/** Seal `request.value` on this device to the bot's keys before it is sent. */
			sealed?: boolean;
		}) =>
			requireBotState(state).upsertBotSecret(
				botId,
				name,
				sealed && request.value !== undefined
					? await botSecretRequest(
							inboxState,
							botId,
							name,
							request.value,
							request.description,
							true,
						)
					: request,
			),
		gcTime: 0,
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.secrets(botId) }),
	});
}

export function useDeleteBotSecret() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId, name }: { botId: string; name: string }) =>
			requireBotState(state).deleteBotSecret(botId, name),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.secrets(botId) }),
	});
}

/** Whom the bot may ask and who may ask it; the standing grants, not the one-off answers. */
export function useBotPermissions(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.permissions(botId ?? ""),
		queryFn: () => requireBotState(state).listPermissions(botId as string),
		enabled: Boolean(state && botId),
	});
}

/** Lets one bot ask another without asking the owner; every bot's grants are read again. */
export function useGrantBotPermission() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			fromBotId,
			toBotId,
		}: {
			fromBotId: string;
			toBotId: string;
		}) => requireBotState(state).grantPermission(fromBotId, toBotId),
		onSettled: () =>
			queryClient.invalidateQueries({
				queryKey: [...botKeys.all, "permissions"],
			}),
	});
}

/** Takes back a grant; every bot's grants are read again since the other side shows it too. */
export function useRevokeBotPermission() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			fromBotId,
			toBotId,
		}: {
			fromBotId: string;
			toBotId: string;
		}) => requireBotState(state).revokePermission(fromBotId, toBotId),
		onSettled: () =>
			queryClient.invalidateQueries({
				queryKey: [...botKeys.all, "permissions"],
			}),
	});
}

/** What the bot may do without asking: the owner's "Always allow" answers. Absent where grants are not kept. */
export function useBotToolGrants(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.toolGrants(botId ?? ""),
		queryFn: () => state?.listToolGrants?.(botId as string) ?? [],
		enabled: Boolean(state?.listToolGrants && botId),
	});
}

export function useRevokeBotToolGrant() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			tool,
			scope,
		}: {
			botId: string;
			tool: string;
			scope: string;
		}) => {
			const revoke = requireBotState(state).deleteToolGrant;
			if (!revoke)
				throw new Error(
					i18n.t(
						"bots:errors.noToolGrants",
						"This backend keeps no tool grants",
					),
				);
			return revoke.call(state, botId, tool, scope);
		},
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.toolGrants(botId) }),
	});
}

/** Whether the bot holds the auto-approval grant. */
export function botAutoApproves(
	grants: readonly { tool: string; scope: string }[] | undefined,
): boolean {
	return grants?.some(isAutoApproveGrant) ?? false;
}

/** Switches the bot's auto approval: one standing grant that every host honours. */
export function useSetBotAutoApprove() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: async ({
			botId,
			enabled,
		}: {
			botId: string;
			enabled: boolean;
		}) => {
			const bots = requireBotState(state);
			if (!bots.putToolGrant || !bots.deleteToolGrant)
				throw new Error(
					i18n.t(
						"bots:errors.noToolGrants",
						"This backend keeps no tool grants",
					),
				);
			if (enabled) await bots.putToolGrant(botId, AUTO_APPROVE_TOOL, SCOPE_ALL);
			else await bots.deleteToolGrant(botId, AUTO_APPROVE_TOOL, SCOPE_ALL);
		},
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.toolGrants(botId) }),
	});
}

async function sealedAnswer(
	inbox: IInboxState | undefined,
	conversationId: string | undefined,
	card: IInboxApproval | undefined,
	approvalId: string,
	decision: BotApprovalDecision,
	items: readonly IBotApprovalItemDecision[] | undefined,
): Promise<ISealedApprovalAnswer | undefined> {
	if (!inbox?.sealEntry || !conversationId || !card) return undefined;
	const request = await inbox.sealEntry(
		conversationId,
		approvalResponseRequest(approvalId, decision, items),
	);
	return request.envelopes ? { card, envelopes: request.envelopes } : undefined;
}

/** Answers an approval card in a bot's chat; the chat reads the answer back from the inbox. */
export function useAnswerBotApproval() {
	const { botState: state, inboxState: inbox } = useBackend();
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: async ({
			botId,
			turnId,
			approvalId,
			decision,
			items,
			conversationId,
			card,
			restOfRun,
		}: {
			botId: string;
			turnId: string;
			approvalId: string;
			/** With `card`, an end-to-end encrypted chat gets the answer sealed. */
			conversationId?: string;
			card?: IInboxApproval;
			decision: BotApprovalDecision;
			/** Calls of a batch whose answer differs from `decision`. */
			items?: readonly IBotApprovalItemDecision[];
			/** Also allow every later call of this run that would ask. */
			restOfRun?: boolean;
		}) => {
			const answer = requireBotState(state).answerApproval;
			if (!answer)
				throw new Error(
					i18n.t(
						"bots:errors.approvalsUnsupported",
						"This backend cannot answer approvals",
					),
				);
			const sealed = await sealedAnswer(
				inbox,
				conversationId,
				card,
				approvalId,
				decision,
				items,
			);
			if (sealed || restOfRun)
				return answer.call(
					state,
					botId,
					turnId,
					approvalId,
					decision,
					items,
					sealed,
					...(restOfRun ? [true] : []),
				);
			return items?.length
				? answer.call(state, botId, turnId, approvalId, decision, items)
				: answer.call(state, botId, turnId, approvalId, decision);
		},
		onSettled: (_, __, { botId, decision, items }) => {
			queryClient.invalidateQueries({ queryKey: inboxKeys.all });
			if (
				decision === "always" ||
				items?.some((item) => item.decision === "always")
			) {
				queryClient.invalidateQueries({ queryKey: botKeys.toolGrants(botId) });
			}
		},
	});
}

/** The name and description to show for a bot, with built-in defaults in the reader's language. */
export function useBotLabels() {
	const { t } = useTranslation("bots");
	return useCallback(
		(bot: {
			system: BotSystemKey | null;
			name?: string | null;
			description?: string | null;
		}) => ({
			name:
				bot.name?.trim() ||
				(bot.system === "flux"
					? t("system.flux.name")
					: bot.system === "general"
						? t("system.general.name")
						: ""),
			description:
				bot.description?.trim() ||
				(bot.system === "flux"
					? t("system.flux.description")
					: bot.system === "general"
						? t("system.general.description")
						: ""),
		}),
		[t],
	);
}

/** The scheduled tasks of a bot. */
export function useBotTasks(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.tasks(botId ?? ""),
		queryFn: () => requireBotState(state).listTasks?.(botId as string) ?? [],
		enabled: Boolean(state?.listTasks && botId),
	});
}

/** Tasks show in the calendar, and its events are tasks: a change to either refreshes both. */
function invalidateBotSchedule(queryClient: QueryClient, botId: string) {
	return Promise.all([
		queryClient.invalidateQueries({ queryKey: botKeys.tasks(botId) }),
		queryClient.invalidateQueries({ queryKey: botKeys.calendar(botId) }),
	]);
}

export function useCreateBotTask() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			request,
		}: { botId: string; request: ICreateBotTaskRequest }) =>
			requireBotState(state).createTask?.(botId, request) ?? unsupported(),
		onSettled: (_, __, { botId }) => invalidateBotSchedule(queryClient, botId),
	});
}

export function useUpdateBotTask() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			taskId,
			request,
		}: { botId: string; taskId: string; request: IUpdateBotTaskRequest }) =>
			requireBotState(state).updateTask?.(botId, taskId, request) ??
			unsupported(),
		onSettled: (_, __, { botId }) => invalidateBotSchedule(queryClient, botId),
	});
}

export function useDeleteBotTask() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId, taskId }: { botId: string; taskId: string }) =>
			requireBotState(state).deleteTask?.(botId, taskId) ?? unsupported(),
		onSettled: (_, __, { botId }) => invalidateBotSchedule(queryClient, botId),
	});
}

/** Which calendar events wake the bot. */
export function useBotCalendarWake(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.calendarWake(botId ?? ""),
		queryFn: () =>
			requireBotState(state).getCalendarWake?.(botId as string) ??
			unsupported<ICalendarWake>(),
		enabled: Boolean(state?.getCalendarWake && botId),
		staleTime: BOT_STALE_TIME,
	});
}

/** Saving re-plans every event's wake-ups, so the calendar and the task list are read again. */
export function useSetBotCalendarWake() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			update,
		}: { botId: string; update: IUpdateCalendarWake }) =>
			requireBotState(state).setCalendarWake?.(botId, update) ??
			unsupported<ICalendarWake>(),
		onSuccess: (wake, { botId }) => {
			queryClient.setQueryData(botKeys.calendarWake(botId), wake);
			void queryClient.invalidateQueries({ queryKey: botKeys.detail(botId) });
		},
		onSettled: (_, __, { botId }) => invalidateBotSchedule(queryClient, botId),
	});
}

/** The bot's calendar subscription link; null while there is none. */
export function useBotCalendarFeed(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.calendarFeed(botId ?? ""),
		queryFn: () =>
			requireBotState(state).getCalendarFeed?.(botId as string) ??
			unsupported<ICalendarFeed | null>(),
		enabled: Boolean(state?.getCalendarFeed && botId),
		staleTime: BOT_STALE_TIME,
	});
}

/** Turns the link on or changes what it shows. */
export function useUpdateBotCalendarFeed() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			update,
		}: { botId: string; update: IUpdateCalendarFeed }) =>
			requireBotState(state).updateCalendarFeed?.(botId, update) ??
			unsupported<ICalendarFeed>(),
		onSuccess: (feed, { botId }) =>
			queryClient.setQueryData(botKeys.calendarFeed(botId), feed),
	});
}

/** A new link; the old one stops working. */
export function useRotateBotCalendarFeed() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: (botId: string) =>
			requireBotState(state).rotateCalendarFeed?.(botId) ??
			unsupported<ICalendarFeed>(),
		onSuccess: (feed, botId) =>
			queryClient.setQueryData(botKeys.calendarFeed(botId), feed),
	});
}

/** Turns the link off. */
export function useDeleteBotCalendarFeed() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: (botId: string) =>
			requireBotState(state).deleteCalendarFeed?.(botId) ?? unsupported(),
		onSuccess: (_, botId) =>
			queryClient.setQueryData(botKeys.calendarFeed(botId), null),
	});
}

/** The bot's own and connected calendars between two RFC 3339 times; the last window stays while the next loads. */
export function useBotCalendar(
	botId: string | null | undefined,
	from: string | null,
	to: string | null,
) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.calendarRange(botId ?? "", from ?? "", to ?? ""),
		queryFn: () =>
			requireBotState(state).listCalendar?.(
				botId as string,
				from as string,
				to as string,
			) ?? unsupported<ICalendarRange>(),
		enabled: Boolean(state?.listCalendar && botId && from && to),
		placeholderData: keepPreviousData,
		staleTime: BOT_STALE_TIME,
		retry: false,
	});
}

/** The bot's skills with their status; empty where skills are not kept. */
export function useBotSkills(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.skills(botId ?? ""),
		queryFn: async () =>
			(await requireBotState(state).listSkills?.(botId as string)) ?? [],
		enabled: Boolean(state?.listSkills && botId),
	});
}

export type BotSkillAction =
	| { type: "create"; request: ICreateBotSkillRequest }
	| { type: "update"; skillId: string; request: IUpdateBotSkillRequest }
	| { type: "approve"; skillId: string }
	| { type: "disable"; skillId: string }
	| { type: "delete"; skillId: string }
	| { type: "import"; zip: Uint8Array }
	| { type: "package"; packageId: string; version?: string };

/** Every change to a bot's skills; the list is refetched afterwards. */
export function useBotSkillAction() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: async ({
			botId,
			action,
		}: {
			botId: string;
			action: BotSkillAction;
		}): Promise<IBotSkill | IBotSkill[] | undefined> => {
			const bots = requireBotState(state);
			switch (action.type) {
				case "create":
					return (
						bots.createSkill?.(botId, action.request) ??
						unsupported<IBotSkill>()
					);
				case "update":
					return (
						bots.updateSkill?.(botId, action.skillId, action.request) ??
						unsupported<IBotSkill>()
					);
				case "approve":
					return (
						bots.approveSkill?.(botId, action.skillId) ??
						unsupported<IBotSkill>()
					);
				case "disable":
					return (
						bots.disableSkill?.(botId, action.skillId) ??
						unsupported<IBotSkill>()
					);
				case "import":
					return (
						bots.importSkill?.(botId, action.zip) ?? unsupported<IBotSkill>()
					);
				case "package":
					return (
						bots.installSkillPackage?.(
							botId,
							action.packageId,
							action.version,
						) ?? unsupported<IBotSkill[]>()
					);
				case "delete":
					await (bots.deleteSkill?.(botId, action.skillId) ?? unsupported());
					return undefined;
			}
		},
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.skills(botId) }),
	});
}

/** The MCP servers and accounts attached to a bot. */
export function useBotConnectors(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.connectors(botId ?? ""),
		queryFn: async () =>
			(await requireBotState(state).listConnectors?.(botId as string)) ?? [],
		enabled: Boolean(state?.listConnectors && botId),
	});
}

/** The accounts the person connected, for the connector picker. */
export function useConnectedAccounts(enabled = true) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.connectedAccounts(),
		queryFn: async () =>
			(await requireBotState(state).listConnectedAccounts?.()) ?? [],
		enabled: enabled && Boolean(state?.listConnectedAccounts),
	});
}

export type BotConnectorAction =
	| { type: "create"; request: ICreateBotConnectorRequest }
	| { type: "update"; connectorId: string; request: IUpdateBotConnectorRequest }
	| { type: "refresh"; connectorId: string }
	| { type: "delete"; connectorId: string };

/** Every change to a bot's connectors; the list is refetched afterwards. */
export function useBotConnectorAction() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: async ({
			botId,
			action,
		}: {
			botId: string;
			action: BotConnectorAction;
		}): Promise<IBotConnector | undefined> => {
			const bots = requireBotState(state);
			switch (action.type) {
				case "create":
					return (
						bots.createConnector?.(botId, action.request) ??
						unsupported<IBotConnector>()
					);
				case "update":
					return (
						bots.updateConnector?.(botId, action.connectorId, action.request) ??
						unsupported<IBotConnector>()
					);
				case "refresh":
					return (
						bots.refreshConnector?.(botId, action.connectorId) ??
						unsupported<IBotConnector>()
					);
				case "delete":
					await (bots.deleteConnector?.(botId, action.connectorId) ??
						unsupported());
					return undefined;
			}
		},
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.connectors(botId) }),
	});
}

/** Starts signing an MCP server in with OAuth; the browser opens at its sign-in page. */
export function useBotConnectorSignIn() {
	const state = useBackend().botState;
	return useMutation({
		mutationFn: ({
			botId,
			request,
		}: {
			botId: string;
			request: IConnectorSignInRequest;
		}): Promise<IConnectorSignIn> =>
			requireBotState(state).signInConnector?.(botId, request) ??
			unsupported<IConnectorSignIn>(),
	});
}

/** Refetches a bot's connectors when one of its sign-ins finishes in this window. */
export function useBotConnectorSignedIn(botId?: string | null) {
	const queryClient = useQueryClient();
	useEffect(() => {
		if (!botId) return;
		const refetch = (event: Event) => {
			const detail = (event as CustomEvent<{ botId?: string }>).detail;
			if (detail?.botId !== botId) return;
			void queryClient.invalidateQueries({
				queryKey: botKeys.connectors(botId),
			});
		};
		window.addEventListener(BOT_CONNECTOR_SIGNED_IN, refetch);
		return () => window.removeEventListener(BOT_CONNECTOR_SIGNED_IN, refetch);
	}, [botId, queryClient]);
}

/** The public URLs that wake an account bot. */
export function useBotWebhooks(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.webhooks(botId ?? ""),
		queryFn: () => requireBotState(state).listWebhooks?.(botId as string) ?? [],
		enabled: Boolean(state?.listWebhooks && botId),
	});
}

/** Creates or rotates a webhook; the result holds the only copy of its secret, so it is not cached. */
export function useIssueBotWebhook() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			hookId,
			request,
		}: {
			botId: string;
			hookId?: string;
			request?: { name: string; instruction?: string };
		}) => {
			const bots = requireBotState(state);
			if (hookId)
				return (
					bots.rotateWebhook?.(botId, hookId) ??
					unsupported<IIssuedBotWebhook>()
				);
			return (
				bots.createWebhook?.(botId, request ?? { name: "" }) ??
				unsupported<IIssuedBotWebhook>()
			);
		},
		gcTime: 0,
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.webhooks(botId) }),
	});
}

export function useDeleteBotWebhook() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId, hookId }: { botId: string; hookId: string }) =>
			requireBotState(state).deleteWebhook?.(botId, hookId) ?? unsupported(),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.webhooks(botId) }),
	});
}

/** The bot's Microsoft Teams connection; only fetched when the backend offers it. */
export function useBotTeams(botId?: string | null, enabled = true) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.teams(botId ?? ""),
		queryFn: () => requireBotState(state).getTeams?.(botId as string),
		enabled: Boolean(state?.getTeams && botId && enabled),
	});
}

/** Chats outside people reached the bot from. */
export function useBotChannelLinks(botId?: string | null, enabled = true) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.channelLinks(botId ?? ""),
		queryFn: () =>
			requireBotState(state).listChannelLinks?.(botId as string) ?? [],
		enabled: Boolean(state?.listChannelLinks && botId && enabled),
	});
}

export function useDeleteBotChannelLink() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId, linkId }: { botId: string; linkId: string }) =>
			requireBotState(state).deleteChannelLink?.(botId, linkId) ??
			unsupported(),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.channelLinks(botId) }),
	});
}

const DISCORD_POLL_MS = 2_000;

/** The Discord relay of a bot on this device; desktop only. */
export function useBotDiscord(botId?: string | null) {
	const discord = useBackend().botDiscordState;
	return useQuery({
		queryKey: botKeys.discord(botId ?? ""),
		queryFn: () => discord?.get(botId as string) ?? null,
		enabled: Boolean(discord && botId),
		refetchInterval: (query) =>
			query.state.data?.status === "connecting" ? DISCORD_POLL_MS : false,
	});
}

export function useSaveBotDiscord() {
	const discord = useBackend().botDiscordState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({
			botId,
			input,
		}: {
			botId: string;
			input: IBotDiscordInput;
		}): Promise<IBotDiscordView> => discord?.set(botId, input) ?? unsupported(),
		onSuccess: (view, { botId }) =>
			queryClient.setQueryData(botKeys.discord(botId), view),
	});
}

export function useRemoveBotDiscord() {
	const discord = useBackend().botDiscordState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId }: { botId: string }) =>
			discord?.remove(botId) ?? unsupported(),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.discord(botId) }),
	});
}

/** The full URL a webhook is called at. */
export function useBotWebhookUrl() {
	const state = useBackend().botState;
	return useCallback(
		(botId: string, webhook: IBotWebhook) =>
			requireBotState(state).webhookUrl?.(botId, webhook) ??
			Promise.resolve(webhook.path),
		[state],
	);
}

/** The bot's own mail address, if it claimed one. */
export function useBotMailAddress(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.mailAddress(botId ?? ""),
		queryFn: () => requireBotState(state).getMailAddress?.(botId as string),
		enabled: Boolean(state?.getMailAddress && botId),
	});
}

/** Where a bot created next would get its address, before it exists. */
export function useNewBotMailDomain() {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.newBotMailDomain(),
		queryFn: () => requireBotState(state).getNewBotMailDomain?.(),
		enabled: Boolean(state?.getNewBotMailDomain),
	});
}

/** Checks a name for the bot's address; `null` checks it for a bot about to be created. */
export function useCheckBotMailAddress() {
	const state = useBackend().botState;
	return useCallback(
		(botId: string | null, alias: string) => {
			const bots = requireBotState(state);
			const check =
				botId === null
					? bots.checkNewBotMailAddress?.(alias)
					: bots.checkMailAddress?.(botId, alias);
			return check ?? Promise.resolve({ available: false });
		},
		[state],
	);
}

export function useClaimBotMailAddress() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId, alias }: { botId: string; alias: string }) =>
			requireBotState(state).claimMailAddress?.(botId, alias) ?? unsupported(),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.mailAddress(botId) }),
	});
}

export function useReleaseBotMailAddress() {
	const state = useBackend().botState;
	const queryClient = useQueryClient();
	return useMutation({
		mutationFn: ({ botId }: { botId: string }) =>
			requireBotState(state).releaseMailAddress?.(botId) ?? unsupported(),
		onSettled: (_, __, { botId }) =>
			queryClient.invalidateQueries({ queryKey: botKeys.mailAddress(botId) }),
	});
}

const MAIL_THREADS_POLL = adaptiveRefetchInterval({ baseMs: 30_000 });

/** The bot's mail threads, newest activity first. */
export function useBotMailThreads(botId?: string | null) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.mailThreads(botId ?? ""),
		queryFn: () =>
			requireBotState(state).listMailThreads?.(botId as string) ?? [],
		enabled: Boolean(state?.listMailThreads && botId),
		refetchInterval: MAIL_THREADS_POLL,
	});
}

export function useBotMailThread(
	botId?: string | null,
	threadId?: string | null,
) {
	const state = useBackend().botState;
	return useQuery({
		queryKey: botKeys.mailThread(botId ?? "", threadId ?? ""),
		queryFn: () =>
			requireBotState(state).getMailThread?.(
				botId as string,
				threadId as string,
			),
		enabled: Boolean(state?.getMailThread && botId && threadId),
	});
}
