import type { IBackendState, IRegistryState } from "../../state/backend-state";
import { getApiOrigin } from "../api-url";
import { type AppRoomAccess, openAppRoom } from "./app-room";
import {
	type RealtimeGrant,
	backoff,
	parseRealtimeGrant,
	refusesCleartextGrant,
} from "./provider-session";
import {
	type RealtimeProviderConnection,
	openRealtimeProvider,
} from "./providers";

type Emit = (event: string, data: unknown) => void;

interface WidgetRealtimeOptions {
	backend: IBackendState;
	appId: string;
	accountId: string;
	packageId: string;
	packageVersion: string;
	bundleHash: string;
	widgetId: string;
	name: string;
	kind: "channel" | "room";
	publish: boolean;
}

export interface WidgetRealtimeHandle {
	readonly peerId?: string;
	publish?(data: unknown): Promise<void>;
	send?(peerId: string, data: unknown): void;
	broadcast?(data: unknown): void;
	setPresence?(data: unknown): void;
	close(): void;
}

interface Subscription {
	channel: string;
	grant: string;
	expiresAt: number;
	serverTime: number;
	connection: Record<string, unknown>;
}

interface Page {
	messages: unknown[];
	cursor: string;
	more: boolean;
	reset: boolean;
}

function requestScope({
	accountId,
	name,
	packageId,
	packageVersion,
	widgetId,
	bundleHash,
}: WidgetRealtimeOptions) {
	return {
		accountId,
		name,
		widget: { packageId, packageVersion, widgetId, bundleHash },
	};
}

function denied(error: unknown) {
	const status = (error as { status?: number } | null)?.status;
	return status === 401 || status === 403 || status === 404 || status === 400;
}

// Share only wakeups. Each document must obtain its own grant and replay its own cursor.
const sockets = new WeakMap<IRegistryState, Map<string, Wakeups>>();

class Wakeups {
	private connection?: RealtimeProviderConnection;
	private readonly controller = new AbortController();
	private timer?: ReturnType<typeof setTimeout>;
	private failures = 0;
	private readonly listeners = new Set<() => void>();

	constructor(readonly grant: RealtimeGrant) {}

	get live() {
		return Boolean(this.connection);
	}

	listen(listener: () => void) {
		this.listeners.add(listener);
		if (this.listeners.size === 1) void this.open();
		return () => {
			this.listeners.delete(listener);
			if (this.listeners.size) return false;
			this.controller.abort();
			clearTimeout(this.timer);
			this.connection?.close();
			return true;
		};
	}

	private notify = () => {
		for (const listener of this.listeners) listener();
	};

	private retry = () => {
		if (this.controller.signal.aborted || this.timer) return;
		this.connection = undefined;
		this.notify();
		this.timer = setTimeout(
			() => {
				this.timer = undefined;
				void this.open();
			},
			backoff(2000, this.failures++, 30_000),
		);
	};

	private async open() {
		const { transport, deadline, clockOffsetMs } = this.grant;
		if (
			transport.type === "http" ||
			Date.now() >= deadline ||
			this.controller.signal.aborted
		)
			return;
		try {
			const socket = await openRealtimeProvider(
				transport,
				{
					wakeup: this.notify,
					disconnected: this.retry,
				},
				this.controller.signal,
				{ clockOffsetMs },
			);
			if (this.controller.signal.aborted || this.timer) return socket.close();
			this.connection = socket;
			this.failures = 0;
			this.notify();
		} catch {
			this.retry();
		}
	}
}

function subscribeWakeups(
	options: WidgetRealtimeOptions,
	channel: string,
	grant: RealtimeGrant,
	wake: () => void,
) {
	const { backend, accountId, appId } = options;
	const registry = backend.registryState;
	const origin = getApiOrigin(backend.profile);
	if (
		grant.transport.type === "http" ||
		refusesCleartextGrant(new URL(origin), grant.transport)
	)
		return;
	const key = JSON.stringify([
		origin,
		accountId,
		appId,
		channel,
		grant.transport.type,
	]);
	let pool = sockets.get(registry);
	if (!pool) {
		pool = new Map();
		sockets.set(registry, pool);
	}
	let shared = pool.get(key);
	if (!shared || Date.now() >= shared.grant.renewAt) {
		shared = new Wakeups(grant);
		pool.set(key, shared);
	}
	const unsubscribe = shared.listen(wake);
	return {
		shared,
		release: () => {
			if (unsubscribe() && pool.get(key) === shared) pool.delete(key);
		},
	};
}

class Channel {
	private readonly controller = new AbortController();
	private wakeups?: ReturnType<typeof subscribeWakeups>;
	private subscription?: Subscription;
	private cursor?: string;
	private renewAt = 0;
	private deadline = 0;
	private timer?: ReturnType<typeof setTimeout>;
	private pending = false;
	private busy = false;
	private failures = 0;
	private readonly registry: IRegistryState;
	private readonly origin: string;

	constructor(
		private readonly options: WidgetRealtimeOptions,
		private readonly request: NonNullable<IRegistryState["appRealtime"]>,
		private readonly emit: Emit,
		private readonly caller: AbortSignal,
	) {
		this.registry = options.backend.registryState;
		this.origin = getApiOrigin(options.backend.profile);
	}

	private check() {
		this.controller.signal.throwIfAborted();
		const backend = this.options.backend;
		if (
			this.registry !== backend.registryState ||
			this.origin !== getApiOrigin(backend.profile)
		) {
			this.stop();
			throw new Error("Realtime session changed");
		}
	}

	async start(): Promise<WidgetRealtimeHandle> {
		this.caller.addEventListener("abort", this.close, { once: true });
		try {
			await this.renew();
			this.schedule(0);
			return {
				close: this.close,
				...(this.options.publish ? { publish: this.publish } : {}),
			};
		} catch (error) {
			this.close();
			throw error;
		}
	}

	private async renew() {
		this.check();
		const started = Date.now();
		const next = await this.request<Subscription>(
			this.options.appId,
			"channels/subscribe",
			{ ...requestScope(this.options), publish: this.options.publish },
			this.controller.signal,
		);
		this.check();
		const lifetime = (next.expiresAt - next.serverTime) * 1000;
		if (
			!next.grant ||
			!/^[a-f0-9]{32}$/.test(next.channel) ||
			!Number.isSafeInteger(lifetime) ||
			lifetime <= 0 ||
			lifetime > 300_000 ||
			(this.subscription && next.channel !== this.subscription.channel)
		) {
			this.stop();
			throw new Error("Invalid or changed channel grant");
		}
		const grant = parseRealtimeGrant(next.connection, started);
		this.subscription = next;
		this.deadline = started + lifetime;
		this.renewAt = Math.min(
			this.deadline - Math.min(60_000, lifetime / 5),
			grant.renewAt,
		);
		this.wakeups?.release();
		this.wakeups = subscribeWakeups(
			this.options,
			next.channel,
			grant,
			this.wake,
		);
	}

	private schedule(delay: number) {
		if (this.controller.signal.aborted) return;
		clearTimeout(this.timer);
		this.timer = setTimeout(() => void this.poll(), delay);
	}

	private wake = () => {
		if (this.busy) this.pending = true;
		else this.schedule(0);
	};

	private async poll() {
		if (this.busy || this.controller.signal.aborted) return;
		this.busy = true;
		this.pending = false;
		try {
			this.check();
			if (Date.now() >= this.renewAt) await this.renew();
			if (!this.subscription) return this.stop();
			const page = await this.request<Page>(
				this.options.appId,
				"channels/poll",
				{ grant: this.subscription.grant, after: this.cursor },
				this.controller.signal,
			);
			this.check();
			if (Date.now() >= this.deadline) {
				this.schedule(0);
				return;
			}
			if (
				!Array.isArray(page.messages) ||
				page.messages.length > 32 ||
				typeof page.cursor !== "string" ||
				(page.more && this.cursor === page.cursor)
			)
				return this.stop();
			if (page.reset) this.emit("reset", {});
			for (const message of page.messages) {
				this.check();
				this.emit("message", message);
			}
			this.cursor = page.cursor;
			this.failures = 0;
			const fallback = this.wakeups?.shared.live ? 15_000 : 2_000;
			this.schedule(
				this.pending || page.more
					? 0
					: Math.min(fallback, Math.max(0, this.renewAt - Date.now())),
			);
		} catch (error) {
			if (denied(error) || Date.now() >= this.deadline) this.stop();
			else this.schedule(backoff(1000, this.failures++, 15_000));
		} finally {
			this.busy = false;
		}
	}

	private publish = async (data: unknown) => {
		this.check();
		if (!this.subscription || Date.now() >= this.deadline)
			throw new Error("Channel access expired");
		try {
			await this.request(
				this.options.appId,
				"channels/publish",
				{ grant: this.subscription.grant, data },
				this.controller.signal,
			);
			this.check();
			this.wake();
		} catch (error) {
			if (denied(error)) this.stop();
			throw error;
		}
	};

	private stop() {
		if (this.controller.signal.aborted) return;
		this.close();
		this.emit("closed", { reason: "closed" });
	}

	private close = () => {
		this.caller.removeEventListener("abort", this.close);
		this.controller.abort();
		clearTimeout(this.timer);
		this.wakeups?.release();
		this.wakeups = undefined;
		this.subscription = undefined;
	};
}

export async function openWidgetRealtime(
	options: WidgetRealtimeOptions,
	emit: Emit,
	signal: AbortSignal,
): Promise<WidgetRealtimeHandle> {
	signal.throwIfAborted();
	const { backend, appId, accountId, name } = options;
	const registry = backend.registryState;
	if (
		!registry.appRealtime ||
		!accountId ||
		!/^[A-Za-z0-9_-]{1,64}$/.test(appId) ||
		!/^[A-Za-z0-9_-]{1,64}$/.test(name)
	)
		throw new Error("App realtime is unavailable");
	const request = registry.appRealtime.bind(registry);
	if (options.kind === "channel")
		return new Channel(options, request, emit, signal).start();
	const origin = getApiOrigin(backend.profile);
	return openAppRoom(
		(fingerprint, requestSignal) => {
			if (
				registry !== backend.registryState ||
				getApiOrigin(backend.profile) !== origin
			)
				throw new Error("Room session changed");
			return request<AppRoomAccess>(
				appId,
				"rooms/join",
				{ ...requestScope(options), fingerprint },
				requestSignal,
			);
		},
		emit,
		signal,
	);
}
