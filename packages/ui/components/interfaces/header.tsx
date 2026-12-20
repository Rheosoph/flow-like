"use client";
import { InfoIcon } from "lucide-react";
import Link from "next/link";
import {
	type ReactNode,
	memo,
	useEffect,
	useImperativeHandle,
	useState,
} from "react";
import { useIsMobile } from "../../hooks/use-mobile";
import type { IMetadata } from "../../lib/schema/bit/bit";
import type { IEvent } from "../../lib/schema/flow/event";
import type { IRouteMapping } from "../../state/backend-state/route-state";
import {
	Button,
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
	useMobileHeader,
} from "../ui";
import type { IToolBarActions } from "./interfaces";
import { PhoneAppTitle } from "./phone-app-title";

interface HeaderProps {
	routes?: IRouteMapping[];
	currentRoutePath?: string;
	onNavigateRoute?: (path: string) => void;
	usableEvents: Set<string>;
	currentEvent?: IEvent | null;
	sortedEvents: IEvent[];
	metadata?: IMetadata;
	appId: string;
	switchEvent: (eventId: string) => void;
	/** Name the app in the phone's app bar; off for a page embedded in another surface. */
	phoneTitle?: boolean;
}

function ToolbarSlots({ elements }: Readonly<{ elements: ReactNode[] }>) {
	return elements.map((element, index) => (
		// biome-ignore lint/suspicious/noArrayIndexKey: pushed toolbar elements have no ids and keep their order.
		<div key={index}>{element}</div>
	));
}

const HeaderInner = ({
	ref,
	routes,
	currentRoutePath,
	onNavigateRoute,
	usableEvents,
	currentEvent,
	sortedEvents,
	metadata,
	appId,
	switchEvent,
	phoneTitle = false,
}: HeaderProps & {
	ref: React.RefObject<IToolBarActions>;
}) => {
	const [toolbarElements, setToolbarElements] = useState<ReactNode[]>([]);
	const [navElements, setNavElements] = useState<ReactNode[]>([]);

	useImperativeHandle(ref, () => ({
		pushToolbarElements: (elements: ReactNode[]) => {
			setToolbarElements(elements);
		},
		pushNavElements: (elements: ReactNode[]) => {
			setNavElements(elements);
		},
	}));

	const { update } = useMobileHeader();
	const isMobile = useIsMobile();
	const hasRoutes = (routes?.length ?? 0) > 0;

	useEffect(() => {
		const right: ReactNode[] = [];
		if (appId && currentEvent && !(isMobile && phoneTitle)) {
			right.push(
				<Link
					key="info"
					href={`/store?id=${appId}&eventId=${currentEvent?.id}`}
				>
					<Button
						variant="ghost"
						size="icon"
						onClick={() => {
							console.log("Open chat history");
						}}
						className="h-8 w-8 p-0"
					>
						<InfoIcon className="h-4 w-4" />
					</Button>
				</Link>,
			);
		}

		// Route navigation is handled by interface toolbar elements (chat, page, etc.)
		// Only show event selector when there are no routes configured
		if (!hasRoutes && appId && currentEvent && sortedEvents.length > 1) {
			right.push(
				<Select
					key="events"
					value={currentEvent.id}
					onValueChange={switchEvent}
				>
					<SelectTrigger className="max-w-[200px] flex flex-row justify-between h-8 bg-muted/20 border-transparent">
						<SelectValue />
					</SelectTrigger>
					<SelectContent>
						{sortedEvents
							.filter((event) => usableEvents.has(event.event_type))
							.map((event) => (
								<SelectItem key={event.id} value={event.id}>
									{event.name ?? event.event_type}
								</SelectItem>
							))}
					</SelectContent>
				</Select>,
			);
		}

		const rightWithNav = [...navElements, ...right];

		update({
			title:
				appId && phoneTitle ? (
					<PhoneAppTitle
						appId={appId}
						routes={routes}
						currentRoutePath={currentRoutePath}
						onNavigateRoute={onNavigateRoute}
					/>
				) : undefined,
			right: rightWithNav.length > 0 ? rightWithNav : undefined,
			left: toolbarElements.length > 0 ? toolbarElements : undefined,
		});
	}, [
		update,
		isMobile,
		phoneTitle,
		routes,
		currentRoutePath,
		onNavigateRoute,
		appId,
		currentEvent,
		sortedEvents,
		switchEvent,
		usableEvents,
		toolbarElements,
		navElements,
		hasRoutes,
	]);

	if (!appId) return null;
	if (!currentEvent && !hasRoutes) return null;

	const header = (
		<div className="hidden h-0 items-center justify-between p-4 bg-background backdrop-blur-xs md:flex md:h-fit">
			<div className="flex items-center gap-1">
				{!hasRoutes && currentEvent && sortedEvents.length > 1 && (
					<Select value={currentEvent.id} onValueChange={switchEvent}>
						<SelectTrigger className="max-w-[200px] flex flex-row justify-between h-8 bg-muted/20 border-transparent">
							<SelectValue />
						</SelectTrigger>
						<SelectContent>
							{sortedEvents
								.filter((event) => usableEvents.has(event.event_type))
								.map((event) => (
									<SelectItem key={event.id} value={event.id}>
										{event.name ?? event.event_type}
									</SelectItem>
								))}
						</SelectContent>
					</Select>
				)}
				<div className="flex items-center gap-1">
					<ToolbarSlots elements={toolbarElements} />
				</div>
				{navElements.length > 0 && (
					<div className="flex items-center gap-1">
						<ToolbarSlots elements={navElements} />
					</div>
				)}
			</div>
			<div className="flex items-center gap-2">
				<h1 className="text-lg font-semibold">{metadata?.name}</h1>
				{currentEvent && (
					<Link href={`/store?id=${appId}&eventId=${currentEvent.id}`}>
						<Button
							variant="ghost"
							size="icon"
							onClick={() => {
								console.log("Open chat history");
							}}
							className="h-8 w-8 p-0"
						>
							<InfoIcon className="h-4 w-4" />
						</Button>
					</Link>
				)}
			</div>
		</div>
	);

	return header;
};

export const Header = memo(HeaderInner);
Header.displayName = "Header";
