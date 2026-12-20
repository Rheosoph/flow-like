"use client";

import { useTranslation } from "@flow-like/locales";
import { useInvoke } from "../../../../hooks/use-invoke";
import { GlobalPermission } from "../../../../lib/permission/global-permission";
import { useBackend } from "../../../../state/backend-state";
import {
	AlertDialog,
	AlertDialogAction,
	AlertDialogCancel,
	AlertDialogContent,
	AlertDialogDescription,
	AlertDialogFooter,
	AlertDialogHeader,
	AlertDialogTitle,
	AlertDialogTrigger,
} from "../../../ui/alert-dialog";
import { Button } from "../../../ui/button";
import { useGovInterfaceApproval } from "./api";
import { StatusChip } from "./chips";
import { SectionHeading } from "./project-shared";
import { GovCard } from "./shell";

export function ProjectInterfaceApproval({
	appId,
	name,
	approved,
}: {
	appId: string;
	name: string;
	approved: boolean;
}) {
	const { t } = useTranslation("admin");
	const { userState } = useBackend();
	const info = useInvoke(userState.getInfo, userState, []);
	const save = useGovInterfaceApproval(appId);
	if (
		typeof approved !== "boolean" ||
		!info.isSuccess ||
		!new GlobalPermission(info.data?.permission ?? 0).hasPermission(
			GlobalPermission.Admin,
		)
	)
		return null;

	const action = approved
		? t("govInterfaceRevoke", "Revoke approval")
		: t("govInterfaceApprove", "Approve for everyone");

	return (
		<GovCard
			aria-labelledby="gov-project-interface"
			className="space-y-3 px-5 py-4"
		>
			<SectionHeading
				id="gov-project-interface"
				title={t("govInterfaceTitle", "Interface permissions")}
			>
				<StatusChip tone={approved ? "ok" : "muted"}>
					{approved
						? t("govApprovalApproved", "Approved")
						: t("govInterfaceAsk", "Ask users")}
				</StatusChip>
			</SectionHeading>
			<p className="text-sm leading-relaxed text-muted-foreground">
				{t(
					"govInterfaceScope",
					"These permissions cover widget access to browser features and the network, as well as running WASM nodes.",
				)}
			</p>
			<AlertDialog key={String(approved)}>
				<AlertDialogTrigger asChild>
					<Button
						type="button"
						variant="outline"
						size="sm"
						disabled={save.isPending}
					>
						{save.isPending ? t("govReviewsSaving", "Saving…") : action}
					</Button>
				</AlertDialogTrigger>
				<AlertDialogContent>
					<AlertDialogHeader>
						<AlertDialogTitle className="break-words">
							{approved
								? t(
										"govInterfaceRevokeTitle",
										"Revoke approval for “{{name}}”?",
										{ name },
									)
								: t(
										"govInterfaceApproveTitle",
										"Approve the interfaces in “{{name}}”?",
										{ name },
									)}
						</AlertDialogTitle>
						<AlertDialogDescription>
							{approved
								? t(
										"govInterfaceRevokeHint",
										"Flow-Like will ask users for permission again. Choices they saved on their devices still apply.",
									)
								: t(
										"govInterfaceApproveHint",
										"Flow-Like will skip prompts for everyone when widgets use browser features or access the network and when WASM nodes run. Approval also covers future changes to this app.",
									)}
						</AlertDialogDescription>
					</AlertDialogHeader>
					<AlertDialogFooter>
						<AlertDialogCancel>{t("cancel", "Cancel")}</AlertDialogCancel>
						<AlertDialogAction
							disabled={save.isPending}
							onClick={() => save.mutate({ approved: !approved })}
						>
							{action}
						</AlertDialogAction>
					</AlertDialogFooter>
				</AlertDialogContent>
			</AlertDialog>
			{save.isError ? (
				<p role="alert" className="text-sm text-critical">
					{t(
						"govInterfaceSaveError",
						"Couldn’t save interface permissions. Try again.",
					)}
				</p>
			) : null}
		</GovCard>
	);
}
