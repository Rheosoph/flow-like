"use client";

import NextLink from "next/link";
import type { ComponentProps, MouseEvent } from "react";
import { useClientHref, useClientRouter } from "../../lib/client-navigation";
import { isUsePathname } from "../../lib/use-route-url";
import { useSidebar } from "../ui/sidebar";

type ShellLinkProps = Omit<ComponentProps<typeof NextLink>, "href"> & {
	href: string;
};

function opensElsewhere(
	event: MouseEvent<HTMLAnchorElement>,
	target?: string,
): boolean {
	return (
		event.defaultPrevented ||
		event.button !== 0 ||
		event.metaKey ||
		event.ctrlKey ||
		event.shiftKey ||
		event.altKey ||
		Boolean(target && target !== "_self")
	);
}

/**
 * A sidebar link: resolves the host's client href, pushes `/use` routes through the client router
 * (they are not prefetchable) and closes the phone sheet once a destination is picked.
 */
export function ShellLink({ href, onClick, ...props }: ShellLinkProps) {
	const resolveHref = useClientHref();
	const router = useClientRouter();
	const { isMobile, setOpenMobile } = useSidebar();
	const destination = resolveHref(href);
	const usePath = isUsePathname(destination.split(/[?#]/, 1)[0]);
	return (
		<NextLink
			{...props}
			href={destination}
			prefetch={usePath ? false : props.prefetch}
			onClick={(event) => {
				onClick?.(event);
				if (opensElsewhere(event, props.target)) return;
				if (isMobile) setOpenMobile(false);
				if (!usePath) return;
				event.preventDefault();
				router.push(destination);
			}}
		/>
	);
}
