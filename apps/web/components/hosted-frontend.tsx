"use client";

import { ChatInterface } from "@flow-like/flow-like-ui/components/interfaces/chat-default";
import { ChatFeedbackEnabledContext } from "@flow-like/flow-like-ui/components/interfaces/chat-default/message";
import { Container } from "@flow-like/flow-like-ui/components/interfaces/container";
import { FormWorkbenchInterface } from "@flow-like/flow-like-ui/components/interfaces/form-workbench";
import type {
	ISidebarActions,
	IToolBarActions,
} from "@flow-like/flow-like-ui/components/interfaces/interfaces";
import { PageInterface } from "@flow-like/flow-like-ui/components/interfaces/page-interface";
import { ScopedCustomCss } from "@flow-like/flow-like-ui/components/scoped-custom-css";
import { ThemeProvider } from "@flow-like/flow-like-ui/components/theme-provider";
import { Toaster } from "@flow-like/flow-like-ui/components/ui/sonner";
import { TooltipProvider } from "@flow-like/flow-like-ui/components/ui/tooltip";
import { getApiUrl } from "@flow-like/flow-like-ui/lib/api-url";
import { coordinateOidcRenewal } from "@flow-like/flow-like-ui/lib/auth/oidc-renewal";
import { QueryParamNavigationContext } from "@flow-like/flow-like-ui/lib/set-query-params";
import { parseUint8ArrayToJson } from "@flow-like/flow-like-ui/lib/uint8";
import { useBackendStore } from "@flow-like/flow-like-ui/state/backend-state";
import { ExecutionEngineProviderComponent } from "@flow-like/flow-like-ui/state/execution-engine-context";
import { InterfaceApprovalContext } from "@flow-like/flow-like-ui/state/interface-approval";
import { I18nProvider } from "@flow-like/locales";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useSearchParams } from "next/navigation";
import { UserManager, type UserManagerSettings } from "oidc-client-ts";
import {
	type ReactElement,
	type RefObject,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import {
	type AuthContextProps,
	AuthProvider,
	useAuth,
} from "react-oidc-context";
import { toast } from "sonner";
import {
	type HostedAccessToken,
	type HostedBootstrap,
	HostedHttpError,
	type HostedRoute,
	createHostedBackend,
	createHostedRequest,
} from "../lib/hosted-backend";
import { HostedOAuth } from "../lib/hosted-oauth";
import {
	type HostedTarget,
	hostedNavigationPath,
	isHostedQueryPath,
	parseHostedTarget,
	subscribeHostedSession,
} from "../lib/hosted-route";

import { getWebOidcSettings } from "../lib/oidc-settings";
import { saveReturnUrl } from "../lib/return-url";
import { HostedLegalMenu } from "./hosted-legal-menu";
import { HostedOAuthPrompt } from "./hosted-oauth-prompt";
import { useSessionRecovery } from "./use-session-recovery";

function Status({
	error,
	children,
}: { error?: boolean; children: React.ReactNode }) {
	return (
		<main className="grid min-h-dvh place-items-center p-8">
			<div className="max-w-md space-y-4" role={error ? "alert" : "status"}>
				<p>{children}</p>
				{error && (
					<button
						type="button"
						className="rounded-md border px-4 py-2"
						onClick={() => window.location.reload()}
					>
						Try again
					</button>
				)}
			</div>
		</main>
	);
}

export function HostedFrontend() {
	const [settings, setSettings] = useState<UserManagerSettings>();
	const [publicBootstrap, setPublicBootstrap] = useState<HostedBootstrap>();
	const [error, setError] = useState<string>();
	useEffect(() => {
		const controller = new AbortController();
		(async () => {
			try {
				const target = parseHostedTarget(new URL(window.location.href));
				const anonymousSettings: UserManagerSettings = {
					authority: window.location.origin,
					client_id: "flow-like-hosted-anonymous",
					redirect_uri: new URL("/callback", window.location.origin).href,
					automaticSilentRenew: false,
				};
				if (!target) {
					setSettings(anonymousSettings);
					return;
				}
				try {
					const response = await createHostedRequest(target)("", {
						signal: controller.signal,
					});
					setPublicBootstrap((await response.json()) as HostedBootstrap);
					// getUser only reads browser storage. Anonymous interfaces never request OIDC metadata.
					setSettings(anonymousSettings);
					return;
				} catch (cause) {
					if (!(cause instanceof HostedHttpError) || cause.status !== 401)
						throw cause;
				}
				const response = await fetch(getApiUrl(undefined, "auth/openid"), {
					signal: controller.signal,
					credentials: "omit",
				});
				if (!response.ok)
					throw new Error("Sign-in configuration could not be loaded.");
				setSettings(
					getWebOidcSettings((await response.json()) as UserManagerSettings),
				);
			} catch (cause) {
				if (!controller.signal.aborted)
					setError(
						cause instanceof Error
							? cause.message
							: "The interface could not be loaded.",
					);
			}
		})();
		return () => controller.abort();
	}, []);
	if (error) return <Status error>{error}</Status>;
	if (!settings) return <Status>Loading…</Status>;
	return <HostedAuth settings={settings} initialData={publicBootstrap} />;
}

function HostedAuth({
	settings,
	initialData,
}: {
	settings: UserManagerSettings;
	initialData?: HostedBootstrap;
}) {
	const [manager] = useState(() => {
		const manager = new UserManager(settings);
		coordinateOidcRenewal(manager);
		return manager;
	});
	useEffect(() => {
		if (settings.automaticSilentRenew !== false) manager.startSilentRenew();
		return () => manager.stopSilentRenew();
	}, [manager, settings.automaticSilentRenew]);
	return (
		<AuthProvider userManager={manager} skipSigninCallback>
			<HostedRecovery isPublic={Boolean(initialData)}>
				<HostedSession initialData={initialData} />
			</HostedRecovery>
		</AuthProvider>
	);
}

function HostedRecovery({
	isPublic,
	children,
}: {
	isPublic: boolean;
	children: React.ReactNode;
}) {
	const state = useSessionRecovery(useAuth(), isPublic);
	if (state === "retry-required")
		return (
			<Status error>
				Your session could not be renewed. Check your connection and try again.
			</Status>
		);
	if (state === "sign-in-required")
		return <Status error>Sign in again to continue.</Status>;
	if (state === "redirecting") return <Status>Renewing your session…</Status>;
	return children;
}

type HostedRequest = ReturnType<typeof createHostedRequest>;

function tokenBoundRequest(
	target: HostedTarget,
	token: RefObject<string | undefined>,
	auth: RefObject<AuthContextProps>,
	useViewer = true,
): HostedRequest {
	const current = () =>
		createHostedRequest(
			target,
			useViewer ? token.current : undefined,
			useViewer ? auth.current : undefined,
		);
	return Object.assign(
		(suffix?: string, init?: RequestInit) => current()(suffix, init),
		{
			prepareExecution: (body: string) => current().prepareExecution(body),
			executionScope: () => current().executionScope(),
		},
	);
}

export function HostedSession({
	initialData,
}: { initialData?: HostedBootstrap }) {
	const auth = useAuth();
	const searchParams = useSearchParams();
	const [target] = useState<HostedTarget | null>(() =>
		typeof window === "undefined"
			? null
			: parseHostedTarget(new URL(window.location.href)),
	);
	const [loaded, setLoaded] = useState<{
		session: string | null;
		data: HostedBootstrap;
	}>();
	const [error, setError] = useState<string>();
	const redirecting = useRef(false);
	const token = auth.user?.access_token;
	const tokenRef = useRef(token);
	const authRef = useRef(auth);
	useLayoutEffect(() => {
		tokenRef.current = token;
		authRef.current = auth;
	}, [token, auth]);
	const accessToken = useCallback(() => tokenRef.current, []);
	const authContext = useCallback(() => authRef.current, []);
	const session = auth.isAuthenticated ? (auth.user?.profile.sub ?? "") : null;
	const data =
		initialData ?? (loaded?.session === session ? loaded.data : undefined);
	const hasData = data !== undefined;
	const settled = !auth.isLoading && !auth.activeNavigator;
	const request = useMemo(
		() => (target ? tokenBoundRequest(target, tokenRef, authRef) : null),
		[target],
	);
	useEffect(() => {
		if (initialData || hasData || !request || !settled) return;
		const controller = new AbortController();
		setError(undefined);
		(async () => {
			try {
				const response = await request("", { signal: controller.signal });
				setLoaded({
					session,
					data: (await response.json()) as HostedBootstrap,
				});
			} catch (cause) {
				if (controller.signal.aborted) return;
				if (
					cause instanceof HostedHttpError &&
					cause.status === 401 &&
					session === null &&
					!redirecting.current
				) {
					redirecting.current = true;
					const returnPath =
						window.location.pathname +
						window.location.search +
						window.location.hash;
					saveReturnUrl(returnPath);
					try {
						await auth.signinRedirect({ url_state: returnPath });
					} catch (signInError) {
						setError(
							signInError instanceof Error
								? signInError.message
								: "Sign-in could not be started.",
						);
					}
					return;
				}
				setError(
					cause instanceof Error
						? cause.message
						: "This interface is unavailable.",
				);
			}
		})();
		return () => controller.abort();
	}, [initialData, hasData, request, settled, session, auth.signinRedirect]);
	const variant = data?.bootstrap.servedVariant ?? "stable";
	const runtimeRequest = useMemo(
		() =>
			target
				? tokenBoundRequest(
						{ ...target, variant },
						tokenRef,
						authRef,
						data?.auth_proxy ?? true,
					)
				: null,
		[target, variant, data?.auth_proxy],
	);
	if (auth.error) return <Status error>{auth.error.message}</Status>;
	if (error) return <Status error>{error}</Status>;
	if (auth.isLoading || auth.activeNavigator)
		return <Status>Completing sign-in…</Status>;
	if (!target)
		return (
			<Status>
				Open a published chat, form, or page using its shared link.
			</Status>
		);
	if (!data || !runtimeRequest)
		return (
			<Status>
				{redirecting.current ? "Redirecting to sign in…" : "Loading…"}
			</Status>
		);
	return (
		<HostedRuntime
			data={data}
			target={target}
			request={runtimeRequest}
			accessToken={accessToken}
			authContext={authContext}
			queryParams={Object.fromEntries(searchParams.entries())}
		/>
	);
}

function HostedRuntime({
	data,
	target,
	request,
	accessToken,
	authContext,
	queryParams,
}: {
	data: HostedBootstrap;
	target: HostedTarget;
	request: HostedRequest;
	accessToken: HostedAccessToken;
	authContext: () => AuthContextProps;
	queryParams: Record<string, string>;
}) {
	const executionScope = useSyncExternalStore(
		subscribeHostedSession,
		request.executionScope,
		() => undefined,
	);
	// Only a sign-in interface knows its visitor, so only it offers their own sign-ins.
	const oauth = useMemo(
		() =>
			data.auth_proxy ? new HostedOAuth(data.app_id, authContext) : undefined,
		[data.auth_proxy, data.app_id, authContext],
	);
	const backend = useMemo(
		() =>
			createHostedBackend(
				data,
				request,
				accessToken,
				authContext,
				oauth?.tokensFor,
			),
		[data, request, accessToken, authContext, oauth],
	);
	useEffect(() => oauth?.open(), [oauth]);
	const config = useMemo(
		() => parseUint8ArrayToJson(data.bootstrap.event.config) ?? {},
		[data.bootstrap.event.config],
	);
	const [ready, setReady] = useState(false);
	const updateQueryParams = useCallback((href: string, replace: boolean) => {
		window.history[replace ? "replaceState" : "pushState"](
			null,
			"",
			href + window.location.hash,
		);
	}, []);
	const [queryClient] = useState(
		() =>
			new QueryClient({
				defaultOptions: {
					queries: { retry: false, refetchOnWindowFocus: false },
				},
			}),
	);
	const [toolbar, setToolbar] = useState<ReactElement[]>([]);
	const [navigation, setNavigation] = useState<ReactElement[]>([]);
	const toolbarRef = useRef<IToolBarActions>({
		pushToolbarElements: setToolbar,
		pushNavElements: setNavigation,
	});
	const sidebarRef = useRef<ISidebarActions>(
		null,
	) as React.RefObject<ISidebarActions>;
	const onNavigate = useCallback(
		async (
			route: string,
			replace: boolean,
			params?: Record<string, string>,
		) => {
			try {
				const routes = (await (
					await request("/routes")
				).json()) as HostedRoute[];
				const path = hostedNavigationPath(
					target.app,
					route,
					routes,
					params,
					isHostedQueryPath(window.location.pathname),
				);
				if (replace) window.location.replace(path);
				else window.location.assign(path);
			} catch (cause) {
				toast.error(
					cause instanceof Error
						? cause.message
						: "The page could not be opened.",
				);
			}
		},
		[request, target.app],
	);
	useEffect(() => {
		const previousBackend = useBackendStore.getState().backend;
		useBackendStore.getState().setBackend(backend);
		setReady(true);
		return () => {
			queryClient.clear();
			if (useBackendStore.getState().backend === backend) {
				useBackendStore.setState({ backend: previousBackend });
			}
		};
	}, [backend, queryClient]);
	if (!ready) return <Status>Loading…</Status>;
	const { bootstrap, app_id: appId } = data;
	const event = bootstrap.event;
	const props = { appId, event, config, toolbarRef, sidebarRef, onNavigate };
	return (
		<I18nProvider>
			<QueryClientProvider client={queryClient}>
				<ThemeProvider
					attribute="class"
					defaultTheme={config?.color_scheme ?? "system"}
					enableSystem
				>
					<TooltipProvider>
						<QueryParamNavigationContext.Provider value={updateQueryParams}>
							<ExecutionEngineProviderComponent executionScope={executionScope}>
								<main
									id="hosted-interface"
									className="flex h-dvh min-h-0 flex-col overflow-hidden"
								>
									<ScopedCustomCss
										css={bootstrap.appCustomCss}
										scopeSelector="#hosted-interface"
									/>
									{data.kind !== "u" && (
										<header className="flex min-h-14 shrink-0 items-center gap-2 border-b px-4">
											<span className="truncate font-medium">{event.name}</span>
											<nav className="flex flex-1 items-center gap-2">
												{navigation}
											</nav>
											<div className="flex items-center gap-1">
												{toolbar}
												<HostedLegalMenu legal={data.legal} floating={false} />
											</div>
										</header>
									)}
									{data.kind === "u" && (
										<HostedLegalMenu legal={data.legal} floating />
									)}
									<InterfaceApprovalContext.Provider
										value={{ appId, approved: data.interfaceApproved === true }}
									>
										<Container ref={sidebarRef}>
											{data.kind === "c" ? (
												<ChatFeedbackEnabledContext.Provider value={false}>
													<ChatInterface {...props} />
												</ChatFeedbackEnabledContext.Provider>
											) : data.kind === "f" ? (
												<FormWorkbenchInterface {...props} host="hosted" />
											) : bootstrap.page ? (
												<PageInterface
													{...props}
													page={bootstrap.page}
													pageRevision={bootstrap.revision ?? undefined}
													pageExecutionRevision={
														bootstrap.executionRevision ?? undefined
													}
													pageElementDemand={
														bootstrap.elementDemand ?? undefined
													}
													route={bootstrap.canonicalRoute ?? undefined}
													queryParams={queryParams}
													onNavigationMessage={(message) => {
														if (message.type === "navigateTo") {
															void onNavigate(
																message.route,
																message.replace,
																message.queryParams,
															);
															return;
														}
														const next = new URL(window.location.href);
														if (message.value === undefined)
															next.searchParams.delete(message.key);
														else
															next.searchParams.set(message.key, message.value);
														window.history[
															message.replace ? "replaceState" : "pushState"
														](
															null,
															"",
															next.pathname + next.search + next.hash,
														);
													}}
												/>
											) : (
												<Status error>
													This event does not have a published page.
												</Status>
											)}
										</Container>
									</InterfaceApprovalContext.Provider>
								</main>
								<Toaster />
								{oauth && <HostedOAuthPrompt oauth={oauth} />}
							</ExecutionEngineProviderComponent>
						</QueryParamNavigationContext.Provider>
					</TooltipProvider>
				</ThemeProvider>
			</QueryClientProvider>
		</I18nProvider>
	);
}
