"use client";
import {
	ExecutionEngineProviderComponent,
	ExecutionServiceProvider,
	QueryClient,
	QueryClientProvider,
} from "@flow-like/flow-like-ui";
import { GlobalSignInPrompt } from "@flow-like/flow-like-ui/components/account/sign-in-prompt";
import { GuideProvider } from "@flow-like/flow-like-ui/components/guide/guide-provider";
import { UseKeepAliveHost } from "@flow-like/flow-like-ui/components/interfaces/use-keep-alive";
import { ThemeProvider } from "@flow-like/flow-like-ui/components/theme-provider";
import { NetworkStatusIndicator } from "@flow-like/flow-like-ui/components/ui/network-status-indicator";
import { Toaster } from "@flow-like/flow-like-ui/components/ui/sonner";
import { TooltipProvider } from "@flow-like/flow-like-ui/components/ui/tooltip";
import { GlobalUpgradeDialog } from "@flow-like/flow-like-ui/components/upgrade/upgrade-dialog";
import { useNetworkStatus } from "@flow-like/flow-like-ui/hooks/use-network-status";
import { shareQueryData } from "@flow-like/flow-like-ui/lib/board-sync/query";
import { applyCatalogQueryDefaults } from "@flow-like/flow-like-ui/lib/catalog-query";
import { runIDBCleanup } from "@flow-like/flow-like-ui/lib/idb-cleanup";
import {
	cleanupLegacyQueryCacheBlob,
	createSmartQueryPersister,
} from "@flow-like/flow-like-ui/lib/query-persister";
import { trackTabActivity } from "@flow-like/flow-like-ui/lib/tab-dormancy";
import { I18nProvider } from "@flow-like/locales";
import dynamic from "next/dynamic";
import { usePathname } from "next/navigation";
import { useEffect } from "react";
import { AppSidebar } from "../components/app-sidebar";
import { WebAuthProvider } from "../components/auth-provider";
import { OAuthCallbackHandler } from "../components/oauth-callback-handler";
import { OAuthExecutionProvider } from "../components/oauth-execution-provider";
import { RuntimeVariablesProviderComponent } from "../components/runtime-variables-provider";
import { SpotlightWrapper } from "../components/spotlight-wrapper";
import { TelemetryProvider } from "../components/telemetry-provider";
import { ThemeLoader } from "../components/theme-loader";
import { WebProvider } from "../components/web-provider";
import { getPlatformBranding } from "../lib/public-config";
import { isOnboardingPath } from "../lib/return-url";

// Keep the always-mounted chat surfaces out of the synchronous root-layout chunk. The bridge is
// still rendered unconditionally once its client chunk loads, so it keeps listening independently
// of whether the overlay is open.
const ChatActivityProvider = dynamic(
	() =>
		import("@flow-like/flow-like-ui/components/global-chat/chat-activity").then(
			(module) => module.ChatActivityProvider,
		),
	{ ssr: false },
);
const GlobalChatOverlay = dynamic(
	() =>
		import(
			"@flow-like/flow-like-ui/components/global-chat/global-chat-overlay"
		).then((module) => module.GlobalChatOverlay),
	{ ssr: false },
);
const GlobalToolBridge = dynamic(
	() =>
		import(
			"@flow-like/flow-like-ui/components/global-chat/global-tool-bridge"
		).then((module) => module.GlobalToolBridge),
	{ ssr: false },
);
const BotDen = dynamic(
	() =>
		import("@flow-like/flow-like-ui/components/bot-den/bot-den").then(
			(module) => module.BotDen,
		),
	{ ssr: false },
);

// Per-query persistence: each query is written individually as it
// resolves and restored lazily on first mount. There is no whole-client blob.
// Retention policy (denylist + size cap) lives in query-persister.ts.
const queryPersister = createSmartQueryPersister();
const queryClient = new QueryClient({
	defaultOptions: {
		queries: {
			networkMode: "always",
			staleTime: 30 * 1000,
			gcTime: 24 * 60 * 60 * 1000,
			refetchOnWindowFocus: false,
			refetchOnReconnect: false,
			refetchOnMount: true,
			structuralSharing: shareQueryData,
			retry: 1,
			retryDelay: (attemptIndex) => Math.min(1000 * 2 ** attemptIndex, 30000),
			persister: queryPersister.persisterFn,
		},
	},
});
applyCatalogQueryDefaults(queryClient);

function NetworkAwareProvider({ children }: { children: React.ReactNode }) {
	const isOnline = useNetworkStatus();

	useEffect(() => {
		if (isOnline) {
			console.log("Network reconnected - refetching stale queries");
			queryClient.refetchQueries({
				type: "active",
				stale: true,
			});
		}
	}, [isOnline]);

	return <>{children}</>;
}

function BrandDocumentSync() {
	const pathname = usePathname();

	// biome-ignore lint/correctness/useExhaustiveDependencies: Next re-applies the metadata title on every navigation.
	useEffect(() => {
		const branding = getPlatformBranding();
		const targetTitle = branding.title ?? branding.name;
		if (targetTitle && typeof document !== "undefined") {
			document.title = targetTitle;
		}
	}, [pathname]);

	return null;
}

function WorkspaceProviders({ children }: { children: React.ReactNode }) {
	// Profile-bound queries start only after the user has chosen a workspace.
	if (isOnboardingPath(usePathname())) return children;

	return (
		<>
			<ThemeLoader />
			<OAuthCallbackHandler>
				<OAuthExecutionProvider>
					<RuntimeVariablesProviderComponent>
						<ExecutionServiceProvider>
							<ExecutionEngineProviderComponent>
								<SpotlightWrapper>
									<TelemetryProvider>
										<AppSidebar>
											<UseKeepAliveHost>{children}</UseKeepAliveHost>
										</AppSidebar>
										<ChatActivityProvider />
										<GlobalToolBridge />
										<GlobalChatOverlay />
										<BotDen />
										<GlobalUpgradeDialog />
										<GlobalSignInPrompt />
										<GuideProvider />
									</TelemetryProvider>
								</SpotlightWrapper>
							</ExecutionEngineProviderComponent>
						</ExecutionServiceProvider>
					</RuntimeVariablesProviderComponent>
				</OAuthExecutionProvider>
			</OAuthCallbackHandler>
		</>
	);
}

export function AppProviders({ children }: { children: React.ReactNode }) {
	useEffect(() => {
		const timer = setTimeout(() => {
			runIDBCleanup().catch(() => {});
			void queryPersister.persisterGc();
			void cleanupLegacyQueryCacheBlob();
		}, 5_000);
		return () => clearTimeout(timer);
	}, []);
	// Every page announces when it is shown, so a hidden board tab knows it was left for another.
	useEffect(() => trackTabActivity(), []);

	return (
		<QueryClientProvider client={queryClient}>
			<NetworkAwareProvider>
				<NetworkStatusIndicator />
				<I18nProvider>
					<ThemeProvider
						attribute="class"
						defaultTheme="system"
						enableSystem
						storageKey="theme"
						disableTransitionOnChange
					>
						<TooltipProvider>
							<Toaster />
							<WebProvider>
								<WebAuthProvider>
									<BrandDocumentSync />
									<WorkspaceProviders>{children}</WorkspaceProviders>
								</WebAuthProvider>
							</WebProvider>
						</TooltipProvider>
					</ThemeProvider>
				</I18nProvider>
			</NetworkAwareProvider>
		</QueryClientProvider>
	);
}
