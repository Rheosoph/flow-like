"use client";

import { useTranslation } from "@flow-like/locales";
import { MapPin, ShieldCheck } from "lucide-react";
import { FLOW_LIKE_LEGAL_URLS } from "../../lib/legal-links";
import { Button } from "./button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "./dialog";

export interface LocationDisclosureDialogProps {
	open: boolean;
	mode: "foreground" | "background";
	onConfirm: () => void;
	onCancel: () => void;
}

export function LocationDisclosureDialog({
	open,
	mode,
	onConfirm,
	onCancel,
}: Readonly<LocationDisclosureDialogProps>) {
	const { t } = useTranslation(["interfaces", "common"]);
	const isBackground = mode === "background";

	const title = isBackground
		? t(
				"interfaces:locationDisclosure.backgroundTitle",
				"Allow background location access",
			)
		: t(
				"interfaces:locationDisclosure.foregroundTitle",
				"Allow location access",
			);

	const lead = isBackground
		? t(
				"interfaces:locationDisclosure.backgroundLead",
				"Flow-Like collects location data to enable Location Events and bot place reminders, even when the app is closed or not in use.",
			)
		: t(
				"interfaces:locationDisclosure.foregroundLead",
				"Flow-Like accesses your location only when you use location features such as a workflow location node, locating yourself on a map, or sharing location in a bot chat.",
			);

	const bullets = isBackground
		? [
				t(
					"interfaces:locationDisclosure.backgroundBullet1",
					"Monitors arrival and departure for the regions and bot place reminders you enable, including after a device restart.",
				),
				t(
					"interfaces:locationDisclosure.backgroundBullet2",
					"For remote Events and bots, sends the region center, radius, enter or exit transition, and timestamp to your hub. Raw GPS tracks are not uploaded.",
				),
				t(
					"interfaces:locationDisclosure.backgroundBullet3",
					"Never used for advertising or included in diagnostics. You can disable Events or revoke location access anytime in system settings.",
				),
			]
		: [
				t(
					"interfaces:locationDisclosure.foregroundBullet1",
					"Reads your current coordinates and accuracy only when requested.",
				),
				t(
					"interfaces:locationDisclosure.foregroundBullet2",
					"Stays on your device for local workflows, or is sent to your hub or bot when you run a cloud workflow or share in chat.",
				),
				t(
					"interfaces:locationDisclosure.foregroundBullet3",
					"Never used for advertising or included in diagnostics. You can revoke location access anytime in system settings.",
				),
			];

	return (
		<Dialog
			open={open}
			onOpenChange={(nextOpen) => {
				if (!nextOpen) onCancel();
			}}
		>
			<DialogContent className="sm:max-w-md" showCloseButton={false}>
				<DialogHeader>
					<div className="mb-1 flex items-center gap-3">
						<div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-primary/10 text-primary">
							<MapPin className="size-5" />
						</div>
						<DialogTitle>{title}</DialogTitle>
					</div>
					<DialogDescription className="text-left leading-relaxed text-foreground/90">
						{lead}
					</DialogDescription>
				</DialogHeader>

				<div className="space-y-3 rounded-lg border bg-muted/30 p-3.5 text-sm text-muted-foreground">
					<ul className="list-disc space-y-2 pl-4">
						{bullets.map((item) => (
							<li key={item} className="leading-snug">
								{item}
							</li>
						))}
					</ul>
					<div className="flex items-center gap-1.5 border-t border-border/60 pt-2.5 text-xs">
						<ShieldCheck className="size-3.5 shrink-0 text-primary" />
						<a
							href={FLOW_LIKE_LEGAL_URLS.privacy}
							target="_blank"
							rel="noopener noreferrer"
							className="font-medium text-primary underline underline-offset-4 hover:opacity-85"
						>
							{t(
								"interfaces:locationDisclosure.privacyPolicy",
								"Read our Privacy Policy",
							)}
						</a>
					</div>
				</div>

				<DialogFooter>
					<Button type="button" variant="outline" onClick={onCancel}>
						{t("common:notNow", "Not now")}
					</Button>
					<Button type="button" onClick={onConfirm}>
						{t("common:continue", "Continue")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
