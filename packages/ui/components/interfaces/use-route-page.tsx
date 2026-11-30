"use client";

import { usePathname, useSearchParams } from "next/navigation";
import {
	useContext,
	useEffect,
	useLayoutEffect,
	useMemo,
	useState,
} from "react";
import { useClientHref, useClientRouter } from "../../lib/client-navigation";
import { readUseRoutePath } from "../../lib/use-route-url";
import {
	UseKeepAliveContext,
	type UseRuntimeRenderer,
	keptAppId,
} from "./use-keep-alive";
import { UsePageContent, type UsePageContentProps } from "./use-page-content";

type UseRouteProps = Pick<UsePageContentProps, "eventConfig" | "notFound">;

/** The app a `/use` address names, resolved from the router's location. */
export function UseRouteRuntime({
	eventConfig,
	notFound,
	active = true,
}: UseRouteProps & {
	/** False while a host keeps this app mounted behind another route. */
	active?: boolean;
}) {
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const clientHref = useClientHref();
	const router = useClientRouter();
	const query = searchParams.toString();
	const [ready, setReady] = useState(false);
	useEffect(() => {
		try {
			const current = new URL(window.location.href);
			const canonical = clientHref(
				current.pathname + current.search + current.hash,
			);
			if (
				canonical !== current.pathname + current.search + current.hash ||
				pathname !== current.pathname ||
				query !== current.searchParams.toString()
			) {
				// Development rewrites can inject their path parameter into Next's
				// search params. The browser URL owns the app's actual query data.
				router.replace(canonical, {
					scroll: window.history.state?.flowLikeUseScroll !== false,
				});
				return;
			}
		} catch {
			// Invalid path encodings render the existing not-found screen below.
		}
		setReady(true);
	}, [pathname, query, clientHref, router]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a different app or query can replace the fragment target without changing the path.
	useEffect(() => {
		if (
			!pathname ||
			!window.location.hash ||
			window.history.state?.flowLikeUseScroll === false
		)
			return;
		let id: string;
		try {
			id = decodeURIComponent(window.location.hash.slice(1));
		} catch {
			return;
		}
		// Page content arrives from the API after the route changes. Wait for a
		// fragment target instead of losing anchor scrolling while it loads.
		const scrollToTarget = () => {
			const target =
				document.getElementById(id) ?? document.getElementsByName(id)[0];
			if (!target) return false;
			target.scrollIntoView();
			return true;
		};
		if (scrollToTarget()) return;
		const observer = new MutationObserver(() => {
			if (scrollToTarget()) observer.disconnect();
		});
		observer.observe(document.body, { childList: true, subtree: true });
		const timeout = window.setTimeout(() => observer.disconnect(), 10_000);
		return () => {
			observer.disconnect();
			window.clearTimeout(timeout);
		};
	}, [pathname, query]);
	// The exported HTML is shared by every app path. Resolve the browser URL
	// after hydration so an initial deep link cannot fetch the default route first.
	if (!ready) return null;
	let routePath: string | undefined;
	try {
		// The router's path, not the window's: a kept app renders while another route owns the
		// address bar, and the router commits a navigation before the browser shows it.
		routePath = readUseRoutePath(pathname ?? "");
	} catch {
		return notFound ?? null;
	}
	return (
		<UsePageContent
			eventConfig={eventConfig}
			routePath={routePath}
			notFound={notFound}
			active={active}
		/>
	);
}

/**
 * The `/use` route. Under a keep-alive host it only says what to render: the host owns the
 * app's page, so the page outlives this route. Without a host it renders the app itself.
 */
export function UseRoutePage({ eventConfig, notFound }: UseRouteProps) {
	const host = useContext(UseKeepAliveContext);
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const appId = keptAppId({ pathname: pathname ?? "", searchParams });
	const renderer = useMemo<UseRuntimeRenderer>(
		() =>
			({ active }) => (
				<UseRouteRuntime
					eventConfig={eventConfig}
					notFound={notFound}
					active={active}
				/>
			),
		[eventConfig, notFound],
	);
	const claim = host?.claim;
	useLayoutEffect(() => {
		claim?.(renderer);
	}, [claim, renderer]);

	// A crash in the hosted page belongs to this route's error boundary. The failure this
	// instance mounted with is the one its retry is for: asking again clears it.
	const failure = host?.failure ?? null;
	const retry = host?.retry;
	const [mountedWith] = useState(failure);
	useLayoutEffect(() => {
		if (mountedWith) retry?.(mountedWith);
	}, [mountedWith, retry]);
	if (failure && failure !== mountedWith) throw failure.error;

	if (!host) {
		return <UseRouteRuntime eventConfig={eventConfig} notFound={notFound} />;
	}
	// The host renders an app only when the address names one.
	if (!appId) return <>{notFound ?? null}</>;
	return null;
}
