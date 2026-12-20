"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useAuth } from "react-oidc-context";
import { useBackend } from "../../../state/backend-state";
import { useHomeScope } from "../home-content/shared";
import {
	type HomeDayPart,
	homeDayPart,
	homeGreetingName,
} from "../home-greeting";

/** The person's first name as Home greets them; shares the greeting widget's account query. */
function useGreetingName(): string | undefined {
	const auth = useAuth();
	const backend = useBackend();
	const scope = useHomeScope();
	const account = useQuery({
		queryKey: [backend.userState.getInfo.name, ...scope],
		queryFn: () => backend.userState.getInfo(),
		enabled: auth.isAuthenticated && Boolean(auth.user?.access_token),
		staleTime: 60_000,
		retry: false,
	});
	return homeGreetingName(undefined, account.data, auth.user?.profile);
}

function useDayPart(): HomeDayPart | null {
	const [part, setPart] = useState<HomeDayPart | null>(null);
	useEffect(() => {
		const update = () => setPart(homeDayPart(new Date().getHours()));
		update();
		const timer = setInterval(update, 60_000);
		return () => clearInterval(timer);
	}, []);
	return part;
}

function DayGreeting({
	part,
	name,
}: Readonly<{ part: HomeDayPart; name?: string }>) {
	const { t } = useTranslation("chat");
	if (!name) {
		if (part === "morning") return t("start.greeting.morning", "Good morning");
		if (part === "afternoon")
			return t("start.greeting.afternoon", "Good afternoon");
		return t("start.greeting.evening", "Good evening");
	}
	if (part === "morning")
		return t("start.greeting.morningName", "Good morning, {{name}}", { name });
	if (part === "afternoon")
		return t("start.greeting.afternoonName", "Good afternoon, {{name}}", {
			name,
		});
	return t("start.greeting.eveningName", "Good evening, {{name}}", { name });
}

/** "Good morning, Felix" over the start page's question. */
export function StartGreeting() {
	const { t } = useTranslation("chat");
	const name = useGreetingName();
	const part = useDayPart();
	return (
		<div className="flex flex-col items-center gap-1.5 text-center">
			<p className="min-h-5 text-sm text-muted-foreground">
				{part && <DayGreeting part={part} name={name} />}
			</p>
			<h1 className="text-balance text-2xl font-semibold tracking-tight sm:text-[30px]">
				{name
					? t("start.question.named", "What should we work on, {{name}}?", {
							name,
						})
					: t("start.question.plain", "What should we work on?")}
			</h1>
		</div>
	);
}

/** A phone's quieter greeting: "Good afternoon, Felix" and the question under it in grey. */
export function PhoneGreeting() {
	const { t } = useTranslation("nav");
	const name = useGreetingName();
	const part = useDayPart();
	return (
		<div className="flex flex-col items-center gap-0.5 text-center text-[21px] leading-snug">
			<p className="m-0 min-h-7 font-normal text-foreground">
				{part && <DayGreeting part={part} name={name} />}
			</p>
			<h1 className="m-0 text-balance text-[21px] font-normal text-muted-foreground">
				{t("mobile.launchpad.title", "What can I take off your plate?")}
			</h1>
		</div>
	);
}
