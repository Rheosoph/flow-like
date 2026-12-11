"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowRight, Link2, X } from "lucide-react";
import { useRouter } from "next/navigation";
import { useCallback, useRef, useState } from "react";
import { toast } from "sonner";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Skeleton } from "../ui/skeleton";
import { Tooltip, TooltipContent, TooltipTrigger } from "../ui/tooltip";

function useJoinLink(onJoined?: () => void) {
	const { t } = useTranslation("common");
	const router = useRouter();
	const [value, setValue] = useState("");

	const join = useCallback(() => {
		try {
			const url = new URL(value);
			const appId = url.searchParams.get("appId");
			const token = url.searchParams.get("token");
			if (!appId || !token) {
				toast.error(t("invalidInviteLink", "Invalid invite link"));
				return;
			}
			router.push(`/join?appId=${appId}&token=${token}`);
			setValue("");
			onJoined?.();
		} catch {
			toast.error(t("invalidInviteLink", "Invalid invite link"));
		}
	}, [value, router, onJoined, t]);

	return { value, setValue, join };
}

export function JoinInline() {
	const { t } = useTranslation("common");
	const [expanded, setExpanded] = useState(false);
	const inputRef = useRef<HTMLInputElement>(null);
	const collapse = useCallback(() => setExpanded(false), []);
	const { value, setValue, join } = useJoinLink(collapse);

	if (!expanded) {
		return (
			<Tooltip>
				<TooltipTrigger asChild>
					<Button
						variant="ghost"
						size="icon"
						aria-label={t("joinWithInviteLink", "Join with invite link")}
						className="h-10 w-10 rounded-full text-muted-foreground hover:bg-muted hover:text-foreground"
						onClick={() => {
							setExpanded(true);
							setTimeout(() => inputRef.current?.focus(), 50);
						}}
					>
						<Link2 className="h-[17px] w-[17px]" />
					</Button>
				</TooltipTrigger>
				<TooltipContent>
					{t("joinWithInviteLink", "Join with invite link")}
				</TooltipContent>
			</Tooltip>
		);
	}

	return (
		<div className="flex items-center gap-1.5 animate-in fade-in-0 slide-in-from-right-4 duration-200">
			<Input
				ref={inputRef}
				placeholder={t("pasteInviteLink", "Paste invite link…")}
				value={value}
				onChange={(e) => setValue(e.target.value)}
				onKeyDown={(e) => {
					if (e.key === "Enter" && value.trim()) join();
					if (e.key === "Escape") {
						setExpanded(false);
						setValue("");
					}
				}}
				className="h-10 w-48 rounded-full text-sm sm:w-56"
			/>
			<Button
				size="icon"
				className="h-10 w-10 rounded-full"
				aria-label={t("join", "Join")}
				disabled={!value.trim()}
				onClick={join}
			>
				<ArrowRight className="h-4 w-4" />
			</Button>
			<Button
				variant="ghost"
				size="icon"
				aria-label={t("close", "Close")}
				className="h-10 w-10 rounded-full text-muted-foreground"
				onClick={() => {
					setExpanded(false);
					setValue("");
				}}
			>
				<X className="h-4 w-4" />
			</Button>
		</div>
	);
}

export function JoinInlineExpanded() {
	const { t } = useTranslation("common");
	const { value, setValue, join } = useJoinLink();

	return (
		<div className="flex gap-2">
			<Input
				placeholder={t("pasteInviteLink", "Paste invite link…")}
				value={value}
				onChange={(e) => setValue(e.target.value)}
				onKeyDown={(e) => {
					if (e.key === "Enter" && value.trim()) join();
				}}
				className="flex-1"
			/>
			<Button onClick={join} disabled={!value.trim()} className="shrink-0">
				<Link2 className="mr-2 h-4 w-4" />
				{t("join", "Join")}
			</Button>
		</div>
	);
}

export function LibrarySkeleton({ compact = false }: { compact?: boolean }) {
	return (
		<div className={compact ? "space-y-5 px-4 pt-5" : "space-y-8 px-8 pt-5"}>
			<div className="flex items-center gap-2">
				<Skeleton className="h-10 w-full max-w-[520px] rounded-full" />
				{!compact && <Skeleton className="h-10 w-28 rounded-full" />}
			</div>
			<div className="flex gap-2">
				{Array.from({ length: compact ? 3 : 5 }).map((_, i) => (
					<Skeleton
						key={`chip-${i.toString()}`}
						className="h-[34px] w-24 rounded-full"
					/>
				))}
			</div>
			<div
				className={
					compact
						? "grid grid-cols-2 gap-3"
						: "grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-4"
				}
			>
				{Array.from({ length: compact ? 6 : 10 }).map((_, i) => (
					<Skeleton
						key={`card-${i.toString()}`}
						className={
							compact ? "h-[170px] rounded-[18px]" : "h-[266px] rounded-[20px]"
						}
					/>
				))}
			</div>
		</div>
	);
}
