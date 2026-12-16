import type {
	BotAppearance,
	BotApprovalDecision,
	IBot,
	IBotApp,
	IBotAvatar,
	IBotConnector,
	IBotMailAddress,
	IBotMailAvailability,
	IBotMailDomain,
	IBotMailThread,
	IBotMailThreadView,
	IBotNote,
	IBotNoteWrite,
	IBotPermission,
	IBotPermissions,
	IBotPresence,
	IBotRestrictions,
	IBotSecretInfo,
	IBotSkill,
	IBotState,
	IBotTask,
	IBotToolGrant,
	IBotWebhook,
	IBotWorkspace,
	ICalendarFeed,
	ICalendarRange,
	ICalendarWake,
	IConnectedAccount,
	IConnectorSignIn,
	IConnectorSignInRequest,
	ICreateBotConnectorRequest,
	ICreateBotRequest,
	ICreateBotSkillRequest,
	ICreateBotTaskRequest,
	IIssuedBotWebhook,
	IUpdateBotConnectorRequest,
	IUpdateBotRequest,
	IUpdateBotSkillRequest,
	IUpdateBotTaskRequest,
	IUpdateCalendarFeed,
	IUpdateCalendarWake,
	IUpsertBotSecretRequest,
} from "@flow-like/flow-like-ui";
import {
	expectCalendarFeed,
	expectCalendarRange,
	expectCalendarWake,
	isNoCalendarFeed,
} from "@flow-like/flow-like-ui/lib/bot-calendar-shape";
import { RemoteBotComputerHost } from "@flow-like/flow-like-ui/lib/bot-screens/remote-computer-host";
import { createScreenSealing } from "@flow-like/flow-like-ui/lib/bot-screens/screen-sealing";
import { browserInboxCrypto } from "@flow-like/flow-like-ui/lib/inbox-e2e-browser";
import { asArray, isRecord } from "@flow-like/flow-like-ui/lib/response-shape";
import type {
	TeamsBotAccess,
	TeamsBotConnection,
	TeamsBotPackage,
	TeamsBotSetup,
} from "@flow-like/flow-like-ui/lib/teams-bot";
import type { IBotChannelLink } from "@flow-like/flow-like-ui/state/backend-state/bot-channels-state";
import {
	type IBotApprovalItemDecision,
	type IBotScreenAccess,
	type ISealedApprovalAnswer,
	approvalAnswerBody,
} from "@flow-like/flow-like-ui/state/backend-state/bot-state";
import { getOAuthService } from "../oauth-service";
import {
	type WebBackendRef,
	apiDelete,
	apiGet,
	apiPatch,
	apiPost,
	apiPut,
	constructApiUrl,
	getApiAccountId,
} from "./api-utils";

function botPath(botId: string): string {
	return `bots/${encodeURIComponent(botId)}`;
}

function notePath(botId: string, conversationId: string, key: string): string {
	return `${botPath(botId)}/notes/${encodeURIComponent(conversationId)}/${encodeURIComponent(key)}`;
}

function toolGrantsPath(botId: string): string {
	return `${botPath(botId)}/tool-grants`;
}

function permissionPath(fromBotId: string, toBotId: string): string {
	return `${botPath(fromBotId)}/permissions/${encodeURIComponent(toBotId)}`;
}

function expectBot(response: unknown, operation: string): IBot {
	if (!isRecord(response)) {
		throw new Error(`Unexpected response while trying to ${operation}`);
	}
	return response as unknown as IBot;
}

function expectAvatar(response: unknown, botId: string): IBotAvatar {
	if (!isRecord(response)) {
		throw new Error(
			`Unexpected response while loading the avatar of bot ${botId}`,
		);
	}
	return { url: typeof response.url === "string" ? response.url : null };
}

function expectWorkspace(response: unknown, botId: string): IBotWorkspace {
	if (
		!isRecord(response) ||
		typeof response.app_id !== "string" ||
		!response.app_id
	) {
		throw new Error(
			`Unexpected response while opening the workspace of bot ${botId}`,
		);
	}
	return { app_id: response.app_id };
}

function expectIssued(response: unknown): IIssuedBotWebhook {
	if (
		!isRecord(response) ||
		!isRecord(response.webhook) ||
		typeof response.secret !== "string"
	) {
		throw new Error("Unexpected response while issuing a webhook");
	}
	return response as unknown as IIssuedBotWebhook;
}

function expectSkill(response: unknown): IBotSkill {
	if (!isRecord(response) || typeof response.id !== "string") {
		throw new Error("Unexpected response while saving a skill");
	}
	return response as unknown as IBotSkill;
}

function expectConnector(response: unknown): IBotConnector {
	if (!isRecord(response) || typeof response.id !== "string") {
		throw new Error("Unexpected response while saving a connector");
	}
	return response as unknown as IBotConnector;
}

function base64Of(bytes: Uint8Array): string {
	let binary = "";
	const chunk = 0x8000;
	for (let index = 0; index < bytes.length; index += chunk) {
		binary += String.fromCharCode(...bytes.subarray(index, index + chunk));
	}
	return btoa(binary);
}

function expectTask(response: unknown): IBotTask {
	if (!isRecord(response) || typeof response.id !== "string") {
		throw new Error("Unexpected response while saving a task");
	}
	return response as unknown as IBotTask;
}

export class WebBotState implements IBotState {
	readonly computer: RemoteBotComputerHost;

	constructor(private readonly backend: WebBackendRef) {
		this.computer = new RemoteBotComputerHost({
			access: () => this.getScreenAccess(),
			sealing: createScreenSealing({
				crypto: browserInboxCrypto,
				sub: () => getApiAccountId(backend),
			}),
		});
	}

	getScreenAccess(): Promise<IBotScreenAccess> {
		return apiPost<IBotScreenAccess>(
			"realtime/bot-screens",
			undefined,
			this.backend.auth,
		);
	}

	/** Created on first use; the hub answers a repeat with the same app. */
	async getWorkspace(botId: string): Promise<IBotWorkspace> {
		return expectWorkspace(
			await apiPost<IBotWorkspace>(
				`${botPath(botId)}/workspace`,
				undefined,
				this.backend.auth,
			),
			botId,
		);
	}

	async listNotes(botId: string, conversationId: string): Promise<IBotNote[]> {
		const response = await apiGet<{ notes?: IBotNote[] }>(
			`${botPath(botId)}/notes?conversation_id=${encodeURIComponent(conversationId)}`,
			this.backend.auth,
		);
		return asArray<IBotNote>(response?.notes);
	}

	async getNote(
		botId: string,
		conversationId: string,
		key: string,
	): Promise<IBotNote> {
		return apiGet<IBotNote>(
			notePath(botId, conversationId, key),
			this.backend.auth,
		);
	}

	async updateNote(
		botId: string,
		conversationId: string,
		key: string,
		write: IBotNoteWrite,
	): Promise<IBotNote> {
		return apiPatch<IBotNote>(
			notePath(botId, conversationId, key),
			write,
			this.backend.auth,
		);
	}

	async getAvatar(botId: string): Promise<IBotAvatar> {
		return expectAvatar(
			await apiGet<IBotAvatar>(`${botPath(botId)}/avatar`, this.backend.auth),
			botId,
		);
	}

	async putAvatar(
		botId: string,
		appearance: BotAppearance,
		image: string,
	): Promise<IBotAvatar> {
		return expectAvatar(
			await apiPut<IBotAvatar>(
				`${botPath(botId)}/avatar`,
				{ appearance, image },
				this.backend.auth,
			),
			botId,
		);
	}

	async getPresence(): Promise<Record<string, IBotPresence>> {
		const response = await apiGet<Record<string, IBotPresence>>(
			"bots/presence",
			this.backend.auth,
		);
		return isRecord(response) ? response : {};
	}

	async listPermissions(botId: string): Promise<IBotPermissions> {
		const response = await apiGet<Partial<IBotPermissions>>(
			`${botPath(botId)}/permissions`,
			this.backend.auth,
		);
		return {
			granted: asArray(response?.granted),
			received: asArray(response?.received),
		};
	}

	async grantPermission(
		fromBotId: string,
		toBotId: string,
	): Promise<IBotPermission> {
		const response = await apiPut<IBotPermission>(
			permissionPath(fromBotId, toBotId),
			undefined,
			this.backend.auth,
		);
		if (!isRecord(response)) {
			throw new Error(
				`Unexpected response while letting bot ${fromBotId} ask ${toBotId}`,
			);
		}
		return response as unknown as IBotPermission;
	}

	async revokePermission(fromBotId: string, toBotId: string): Promise<void> {
		await apiDelete(permissionPath(fromBotId, toBotId), this.backend.auth);
	}

	async listToolGrants(botId: string): Promise<IBotToolGrant[]> {
		const response = await apiGet<{ grants?: IBotToolGrant[] }>(
			toolGrantsPath(botId),
			this.backend.auth,
		);
		return asArray(response?.grants);
	}

	async putToolGrant(
		botId: string,
		tool: string,
		scope: string,
	): Promise<IBotToolGrant> {
		const response = await apiPut<IBotToolGrant>(
			toolGrantsPath(botId),
			{ tool, scope },
			this.backend.auth,
		);
		if (!isRecord(response)) {
			throw new Error(
				`Unexpected response while allowing ${tool} (${scope}) for bot ${botId}`,
			);
		}
		return response as unknown as IBotToolGrant;
	}

	async deleteToolGrant(
		botId: string,
		tool: string,
		scope: string,
	): Promise<void> {
		await apiDelete(toolGrantsPath(botId), this.backend.auth, { tool, scope });
	}

	async answerApproval(
		botId: string,
		turnId: string,
		approvalId: string,
		decision: BotApprovalDecision,
		items?: readonly IBotApprovalItemDecision[],
		sealed?: ISealedApprovalAnswer,
		restOfRun?: boolean,
	): Promise<void> {
		await apiPost(
			`${botPath(botId)}/turns/${encodeURIComponent(turnId)}/approval`,
			approvalAnswerBody(approvalId, decision, items, sealed, restOfRun),
			this.backend.auth,
		);
	}

	async getMailAddress(botId: string): Promise<IBotMailAddress> {
		return apiGet<IBotMailAddress>(
			`${botPath(botId)}/email-address`,
			this.backend.auth,
		);
	}

	async checkMailAddress(
		botId: string,
		alias: string,
	): Promise<IBotMailAvailability> {
		return apiGet<IBotMailAvailability>(
			`${botPath(botId)}/email-address/check/${encodeURIComponent(alias)}`,
			this.backend.auth,
		);
	}

	async claimMailAddress(
		botId: string,
		alias: string,
	): Promise<IBotMailAddress> {
		return apiPut<IBotMailAddress>(
			`${botPath(botId)}/email-address`,
			{ alias },
			this.backend.auth,
		);
	}

	async releaseMailAddress(botId: string): Promise<void> {
		await apiDelete(`${botPath(botId)}/email-address`, this.backend.auth);
	}

	async getNewBotMailDomain(): Promise<IBotMailDomain> {
		return apiGet<IBotMailDomain>("bots/email-domain", this.backend.auth);
	}

	async checkNewBotMailAddress(alias: string): Promise<IBotMailAvailability> {
		return apiGet<IBotMailAvailability>(
			`bots/email-address/check/${encodeURIComponent(alias)}`,
			this.backend.auth,
		);
	}

	async listMailThreads(botId: string): Promise<IBotMailThread[]> {
		const response = await apiGet<{ threads?: IBotMailThread[] }>(
			`${botPath(botId)}/mail/threads`,
			this.backend.auth,
		);
		return asArray(response?.threads);
	}

	async getMailThread(
		botId: string,
		threadId: string,
	): Promise<IBotMailThreadView> {
		return apiGet<IBotMailThreadView>(
			`${botPath(botId)}/mail/threads/${encodeURIComponent(threadId)}`,
			this.backend.auth,
		);
	}

	async getTeams(botId: string): Promise<TeamsBotConnection> {
		return apiGet<TeamsBotConnection>(
			`${botPath(botId)}/teams`,
			this.backend.auth,
		);
	}

	async setupTeams(
		botId: string,
		input: TeamsBotSetup,
	): Promise<TeamsBotConnection> {
		return apiPut<TeamsBotConnection>(
			`${botPath(botId)}/teams`,
			input,
			this.backend.auth,
		);
	}

	async getTeamsPackage(botId: string): Promise<TeamsBotPackage> {
		return apiGet<TeamsBotPackage>(
			`${botPath(botId)}/teams/package`,
			this.backend.auth,
		);
	}

	async rotateTeamsSecret(botId: string): Promise<TeamsBotConnection> {
		return apiPost<TeamsBotConnection>(
			`${botPath(botId)}/teams/rotate`,
			{},
			this.backend.auth,
		);
	}

	async disconnectTeams(botId: string): Promise<TeamsBotConnection> {
		return apiDelete<TeamsBotConnection>(
			`${botPath(botId)}/teams`,
			this.backend.auth,
		);
	}

	async getTeamsAccess(botId: string): Promise<TeamsBotAccess> {
		return apiGet<TeamsBotAccess>(
			`${botPath(botId)}/teams/access`,
			this.backend.auth,
		);
	}

	async listChannelLinks(botId: string): Promise<IBotChannelLink[]> {
		const response = await apiGet<{ links?: IBotChannelLink[] }>(
			`${botPath(botId)}/channels`,
			this.backend.auth,
		);
		return asArray(response?.links);
	}

	async deleteChannelLink(botId: string, linkId: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/channels/${encodeURIComponent(linkId)}`,
			this.backend.auth,
		);
	}

	async listWebhooks(botId: string): Promise<IBotWebhook[]> {
		const response = await apiGet<{ webhooks?: IBotWebhook[] }>(
			`${botPath(botId)}/webhooks`,
			this.backend.auth,
		);
		return asArray(response?.webhooks);
	}

	async createWebhook(
		botId: string,
		request: { name: string; instruction?: string },
	): Promise<IIssuedBotWebhook> {
		return expectIssued(
			await apiPost<IIssuedBotWebhook>(
				`${botPath(botId)}/webhooks`,
				request,
				this.backend.auth,
			),
		);
	}

	async rotateWebhook(
		botId: string,
		hookId: string,
	): Promise<IIssuedBotWebhook> {
		return expectIssued(
			await apiPost<IIssuedBotWebhook>(
				`${botPath(botId)}/webhooks/${encodeURIComponent(hookId)}/rotate`,
				undefined,
				this.backend.auth,
			),
		);
	}

	async deleteWebhook(botId: string, hookId: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/webhooks/${encodeURIComponent(hookId)}`,
			this.backend.auth,
		);
	}

	async webhookUrl(_botId: string, webhook: IBotWebhook): Promise<string> {
		return constructApiUrl(webhook.path.replace(/^\//, ""));
	}

	async listTasks(botId: string): Promise<IBotTask[]> {
		const response = await apiGet<{ tasks?: IBotTask[] }>(
			`${botPath(botId)}/tasks`,
			this.backend.auth,
		);
		return asArray(response?.tasks);
	}

	async createTask(
		botId: string,
		request: ICreateBotTaskRequest,
	): Promise<IBotTask> {
		return expectTask(
			await apiPost<IBotTask>(
				`${botPath(botId)}/tasks`,
				request,
				this.backend.auth,
			),
		);
	}

	async updateTask(
		botId: string,
		taskId: string,
		request: IUpdateBotTaskRequest,
	): Promise<IBotTask> {
		return expectTask(
			await apiPatch<IBotTask>(
				`${botPath(botId)}/tasks/${encodeURIComponent(taskId)}`,
				request,
				this.backend.auth,
			),
		);
	}

	async deleteTask(botId: string, taskId: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/tasks/${encodeURIComponent(taskId)}`,
			this.backend.auth,
		);
	}

	async getCalendarFeed(botId: string): Promise<ICalendarFeed | null> {
		try {
			return expectCalendarFeed(
				await apiGet<unknown>(
					`${botPath(botId)}/calendar/feed`,
					this.backend.auth,
				),
				`read the calendar link of bot ${botId}`,
			);
		} catch (error) {
			if (isNoCalendarFeed(error)) return null;
			throw error;
		}
	}

	async updateCalendarFeed(
		botId: string,
		update: IUpdateCalendarFeed,
	): Promise<ICalendarFeed> {
		return expectCalendarFeed(
			await apiPut<unknown>(
				`${botPath(botId)}/calendar/feed`,
				update,
				this.backend.auth,
			),
			`change the calendar link of bot ${botId}`,
		);
	}

	async rotateCalendarFeed(botId: string): Promise<ICalendarFeed> {
		return expectCalendarFeed(
			await apiPost<unknown>(
				`${botPath(botId)}/calendar/feed/rotate`,
				undefined,
				this.backend.auth,
			),
			`replace the calendar link of bot ${botId}`,
		);
	}

	async deleteCalendarFeed(botId: string): Promise<void> {
		await apiDelete(`${botPath(botId)}/calendar/feed`, this.backend.auth);
	}

	async getCalendarWake(botId: string): Promise<ICalendarWake> {
		return expectCalendarWake(
			await apiGet<unknown>(`${botPath(botId)}/calendar`, this.backend.auth),
			`read the calendar wake-ups of bot ${botId}`,
		);
	}

	async setCalendarWake(
		botId: string,
		update: IUpdateCalendarWake,
	): Promise<ICalendarWake> {
		return expectCalendarWake(
			await apiPut<unknown>(
				`${botPath(botId)}/calendar`,
				update,
				this.backend.auth,
			),
			`change the calendar wake-ups of bot ${botId}`,
		);
	}

	async listCalendar(
		botId: string,
		from: string,
		to: string,
	): Promise<ICalendarRange> {
		return expectCalendarRange(
			await apiGet<unknown>(
				`${botPath(botId)}/calendar/events?${new URLSearchParams({ from, to })}`,
				this.backend.auth,
			),
			`list the calendar of bot ${botId}`,
		);
	}

	async listSkills(botId: string): Promise<IBotSkill[]> {
		const response = await apiGet<{ skills?: IBotSkill[] }>(
			`${botPath(botId)}/skills`,
			this.backend.auth,
		);
		return asArray(response?.skills);
	}

	async createSkill(
		botId: string,
		request: ICreateBotSkillRequest,
	): Promise<IBotSkill> {
		return expectSkill(
			await apiPost<IBotSkill>(
				`${botPath(botId)}/skills`,
				request,
				this.backend.auth,
			),
		);
	}

	async updateSkill(
		botId: string,
		skillId: string,
		request: IUpdateBotSkillRequest,
	): Promise<IBotSkill> {
		return expectSkill(
			await apiPatch<IBotSkill>(
				`${botPath(botId)}/skills/${encodeURIComponent(skillId)}`,
				request,
				this.backend.auth,
			),
		);
	}

	async approveSkill(botId: string, skillId: string): Promise<IBotSkill> {
		return expectSkill(
			await apiPost<IBotSkill>(
				`${botPath(botId)}/skills/${encodeURIComponent(skillId)}/approve`,
				undefined,
				this.backend.auth,
			),
		);
	}

	async disableSkill(botId: string, skillId: string): Promise<IBotSkill> {
		return expectSkill(
			await apiPost<IBotSkill>(
				`${botPath(botId)}/skills/${encodeURIComponent(skillId)}/disable`,
				undefined,
				this.backend.auth,
			),
		);
	}

	async deleteSkill(botId: string, skillId: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/skills/${encodeURIComponent(skillId)}`,
			this.backend.auth,
		);
	}

	async installSkillPackage(
		botId: string,
		packageId: string,
		version?: string,
	): Promise<IBotSkill[]> {
		const response = await apiPost<{ skills?: IBotSkill[] }>(
			`${botPath(botId)}/skills/package`,
			{ package_id: packageId, version },
			this.backend.auth,
		);
		return asArray(response?.skills);
	}

	async importSkill(botId: string, zip: Uint8Array): Promise<IBotSkill> {
		return expectSkill(
			await apiPost<IBotSkill>(
				`${botPath(botId)}/skills/import`,
				{ zip_base64: base64Of(zip) },
				this.backend.auth,
			),
		);
	}

	async listBots(): Promise<IBot[]> {
		const response = await apiGet<{ bots?: IBot[] }>("bots", this.backend.auth);
		return asArray(response?.bots);
	}

	async getBot(botId: string): Promise<IBot> {
		return expectBot(
			await apiGet<IBot>(botPath(botId), this.backend.auth),
			`load bot ${botId}`,
		);
	}

	async createBot(request: ICreateBotRequest): Promise<IBot> {
		return expectBot(
			await apiPost<IBot>("bots", request, this.backend.auth),
			"create a bot",
		);
	}

	async cloneBot(botId: string): Promise<IBot> {
		return expectBot(
			await apiPost<IBot>(
				`${botPath(botId)}/clone`,
				undefined,
				this.backend.auth,
			),
			`duplicate bot ${botId}`,
		);
	}

	async updateBot(botId: string, request: IUpdateBotRequest): Promise<IBot> {
		return expectBot(
			await apiPatch<IBot>(botPath(botId), request, this.backend.auth),
			`update bot ${botId}`,
		);
	}

	async deleteBot(botId: string): Promise<void> {
		await apiDelete(botPath(botId), this.backend.auth);
	}

	async listBotApps(botId: string): Promise<IBotApp[]> {
		const response = await apiGet<{ apps?: IBotApp[] }>(
			`${botPath(botId)}/apps`,
			this.backend.auth,
		);
		return asArray(response?.apps);
	}

	async attachBotApp(botId: string, appId: string): Promise<void> {
		await apiPut(
			`${botPath(botId)}/apps/${encodeURIComponent(appId)}`,
			undefined,
			this.backend.auth,
		);
	}

	async setBotAppRestrictions(
		botId: string,
		appId: string,
		restrictions: IBotRestrictions,
	): Promise<IBotRestrictions> {
		return apiPut<IBotRestrictions>(
			`${botPath(botId)}/apps/${encodeURIComponent(appId)}/restrictions`,
			restrictions,
			this.backend.auth,
		);
	}

	async detachBotApp(botId: string, appId: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/apps/${encodeURIComponent(appId)}`,
			this.backend.auth,
		);
	}

	async listBotSecrets(botId: string): Promise<IBotSecretInfo[]> {
		const response = await apiGet<{ secrets?: IBotSecretInfo[] }>(
			`${botPath(botId)}/secrets`,
			this.backend.auth,
		);
		return asArray(response?.secrets);
	}

	async upsertBotSecret(
		botId: string,
		name: string,
		request: IUpsertBotSecretRequest,
	): Promise<IBotSecretInfo> {
		const response = await apiPut<IBotSecretInfo>(
			`${botPath(botId)}/secrets/${encodeURIComponent(name)}`,
			request,
			this.backend.auth,
		);
		if (!isRecord(response)) {
			throw new Error(
				`Unexpected response while saving secret ${name} of bot ${botId}`,
			);
		}
		return response as unknown as IBotSecretInfo;
	}

	async deleteBotSecret(botId: string, name: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/secrets/${encodeURIComponent(name)}`,
			this.backend.auth,
		);
	}

	async listConnectors(botId: string): Promise<IBotConnector[]> {
		const response = await apiGet<{ connectors?: IBotConnector[] }>(
			`${botPath(botId)}/connectors`,
			this.backend.auth,
		);
		return asArray(response?.connectors);
	}

	async createConnector(
		botId: string,
		request: ICreateBotConnectorRequest,
	): Promise<IBotConnector> {
		return expectConnector(
			await apiPost<IBotConnector>(
				`${botPath(botId)}/connectors`,
				request,
				this.backend.auth,
			),
		);
	}

	async updateConnector(
		botId: string,
		connectorId: string,
		request: IUpdateBotConnectorRequest,
	): Promise<IBotConnector> {
		return expectConnector(
			await apiPatch<IBotConnector>(
				`${botPath(botId)}/connectors/${encodeURIComponent(connectorId)}`,
				request,
				this.backend.auth,
			),
		);
	}

	async deleteConnector(botId: string, connectorId: string): Promise<void> {
		await apiDelete(
			`${botPath(botId)}/connectors/${encodeURIComponent(connectorId)}`,
			this.backend.auth,
		);
	}

	async refreshConnector(
		botId: string,
		connectorId: string,
	): Promise<IBotConnector> {
		return expectConnector(
			await apiPost<IBotConnector>(
				`${botPath(botId)}/connectors/${encodeURIComponent(connectorId)}/refresh`,
				undefined,
				this.backend.auth,
			),
		);
	}

	async signInConnector(
		botId: string,
		request: IConnectorSignInRequest,
	): Promise<IConnectorSignIn> {
		return getOAuthService().startConnectorSignIn(
			botId,
			({ state, redirectUri }) =>
				apiPost<IConnectorSignIn>(
					`${botPath(botId)}/connectors/sign-in`,
					{ ...request, state, redirect_uri: redirectUri },
					this.backend.auth,
				),
		);
	}

	async finishConnectorSignIn(
		botId: string,
		pending: string,
		state: string,
		code: string,
	): Promise<IBotConnector> {
		return expectConnector(
			await apiPost<IBotConnector>(
				`${botPath(botId)}/connectors/sign-in/finish`,
				{ pending, state, code },
				this.backend.auth,
			),
		);
	}

	async listConnectedAccounts(): Promise<IConnectedAccount[]> {
		const response = await apiGet<{
			connections?: {
				handle: string;
				provider_id?: string | null;
				state: string;
				scopes?: string[];
			}[];
		}>("oauth/connections", this.backend.auth);
		return asArray(response?.connections).map((connection) => ({
			handle: connection.handle,
			provider_id: connection.provider_id ?? null,
			state: connection.state,
			scopes: connection.scopes ?? [],
		}));
	}
}
