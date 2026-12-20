"use client";

import { useTranslation } from "@flow-like/locales";
import { Menu, SquarePen } from "lucide-react";
import { usePathname } from "next/navigation";
import { Fragment, type ReactNode, useEffect, useRef } from "react";
import { ownsWindowChrome } from "../../../lib/chrome-route";
import { cn } from "../../../lib/utils";
import { newChatRoute } from "../../../state/global-chat/bot-chats";
import { RunningTasksIndicator } from "../../execution-indicator";
import { useMobileHeaderControls } from "../../ui/mobile-header";
import { useSidebar } from "../../ui/sidebar";
import { useOpenChatBot } from "../shell-header";
import { ShellLink } from "../shell-link";
import { isPhoneTabRoute } from "./phone-tab-routes";

const HEADER_HEIGHT_VAR = "--mobile-header-height";
/** The round surface of the menu button and of the actions' capsule. */
const ROUND_SURFACE =
	"bg-card text-foreground shadow-xs ring-1 ring-border/70 dark:bg-muted/60 dark:shadow-none dark:ring-border/40";
const MENU_BUTTON = `inline-flex size-11 shrink-0 items-center justify-center rounded-full outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring ${ROUND_SURFACE}`;
/**
 * One icon in the header's actions capsule. Pages put plain buttons in `right`; the capsule draws
 * the surface and evens out the size of whatever buttons they bring.
 */
export const PHONE_HEADER_ACTION =
	"inline-flex size-10 shrink-0 items-center justify-center rounded-full text-foreground outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring [&_svg]:size-5";
const CAPSULE = `flex h-11 shrink-0 items-center rounded-full p-0.5 ${ROUND_SURFACE} [&_a]:size-10 [&_a]:rounded-full [&_a]:text-foreground [&_button]:size-10 [&_button]:rounded-full [&_button]:text-foreground [&_svg]:size-5`;

function asList(nodes: ReactNode | ReactNode[] | undefined): ReactNode[] {
	if (nodes === undefined || nodes === null) return [];
	return Array.isArray(nodes) ? nodes : [nodes];
}

function Nodes({ nodes }: Readonly<{ nodes: ReactNode[] }>) {
	return nodes.map((node, index) => (
		// biome-ignore lint/suspicious/noArrayIndexKey: registered controls have no ids and keep their order.
		<Fragment key={index}>{node}</Fragment>
	));
}

function MenuButton() {
	const { t } = useTranslation("nav");
	const { toggleSidebar, openMobile } = useSidebar();
	return (
		<button
			type="button"
			onClick={toggleSidebar}
			aria-label={t("mobile.openMenu", "Open menu")}
			aria-expanded={openMobile}
			className={MENU_BUTTON}
		>
			<Menu aria-hidden className="size-5.5" />
		</button>
	);
}

function NewChatLink() {
	const { t } = useTranslation("nav");
	const botId = useOpenChatBot();
	return (
		<ShellLink
			href={newChatRoute(botId)}
			aria-label={t("shell.newChat", "New chat")}
			className={PHONE_HEADER_ACTION}
		>
			<SquarePen aria-hidden />
		</ShellLink>
	);
}

function PhoneHeaderBar() {
	const controls = useMobileHeaderControls();
	const pathname = usePathname();
	const newChat = !ownsWindowChrome(pathname) && !isPhoneTabRoute(pathname);
	const ref = useRef<HTMLElement | null>(null);
	const title = controls?.title;
	const left = asList(controls?.left);
	const right = asList(controls?.right);

	useEffect(() => {
		const element = ref.current;
		if (!element) return;
		const root = document.documentElement;
		const measure = () =>
			root.style.setProperty(HEADER_HEIGHT_VAR, `${element.offsetHeight}px`);
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(element);
		return () => {
			observer.disconnect();
			root.style.setProperty(HEADER_HEIGHT_VAR, "0px");
		};
	}, []);

	return (
		<header
			ref={ref}
			data-fl-phone-header
			className="relative z-40 flex h-15 shrink-0 items-center gap-2 bg-background px-3"
		>
			<MenuButton />
			{left.length > 0 && (
				<div className="flex shrink-0 items-center gap-1">
					<Nodes nodes={left} />
				</div>
			)}
			<div className="flex min-w-0 flex-1 items-center justify-center">
				{typeof title === "string" ? (
					<h1 className="truncate px-1 text-[17px] font-semibold">{title}</h1>
				) : (
					title
				)}
			</div>
			<div data-fl-header-actions className={cn(CAPSULE, "peer empty:hidden")}>
				<Nodes nodes={right} />
				<RunningTasksIndicator placement="header" />
				{newChat && <NewChatLink />}
			</div>
			<span aria-hidden className="hidden size-11 shrink-0 peer-empty:block" />
		</header>
	);
}

/**
 * The phone's app bar: a round ☰ on the left, what the page puts in the middle (Home its bot and
 * model picker, a chat its bot, an app its name), and one capsule on the right with the page's
 * actions, run activity while there is any, and New chat. Home and My Apps, which carry the
 * bottom tabs, and the board editor, which owns the window, get no New chat. A page that fills
 * the screen, as an app page does, registers a `handle` that is drawn in place of the bar.
 */
export function PhoneHeader() {
	const { isMobile } = useSidebar();
	const handle = useMobileHeaderControls()?.handle;
	if (!isMobile) return null;
	if (handle) return handle;
	return <PhoneHeaderBar />;
}
