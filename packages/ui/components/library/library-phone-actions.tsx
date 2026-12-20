"use client";

import { useTranslation } from "@flow-like/locales";
import { Check, Eye, Import, Plus } from "lucide-react";
import { useState } from "react";
import { PHONE_HEADER_ACTION } from "../app-shell/mobile/phone-header";
import {
	PHONE_ROW,
	PhoneSheet,
	PhoneSheetLabel,
	PhoneSheetSeparator,
} from "../app-shell/mobile/phone-sheet";
import { JoinInlineExpanded } from "./library-sub-components";

export interface LibraryPhoneActionsProps {
	visibilityMode: boolean;
	onVisibilityModeChange: (on: boolean) => void;
	onCreate: () => void;
	/** The host's file import; left out where apps can't be imported from a file. */
	onImport?: () => void;
}

/**
 * My Apps' one header button on a phone: a sheet to create, import or join an app, and to show or
 * hide apps, so the page keeps a single bar over its search field.
 */
export function LibraryPhoneActions({
	visibilityMode,
	onVisibilityModeChange,
	onCreate,
	onImport,
}: Readonly<LibraryPhoneActionsProps>) {
	const { t } = useTranslation("common");
	const [open, setOpen] = useState(false);
	const run = (action: () => void) => {
		setOpen(false);
		action();
	};
	const title = t("addApps", "Add apps");
	return (
		<>
			<button
				type="button"
				aria-label={title}
				aria-haspopup="dialog"
				data-guide="library-new-app"
				onClick={() => setOpen(true)}
				className={PHONE_HEADER_ACTION}
			>
				<Plus aria-hidden />
			</button>
			<PhoneSheet open={open} onOpenChange={setOpen} title={title} showTitle>
				<button
					type="button"
					onClick={() => run(onCreate)}
					className={PHONE_ROW}
				>
					<Plus aria-hidden />
					<span className="flex-1">{t("newApp", "New app")}</span>
				</button>
				{onImport && (
					<button
						type="button"
						onClick={() => run(onImport)}
						className={PHONE_ROW}
					>
						<Import aria-hidden />
						<span className="flex-1">{t("importApp", "Import app")}</span>
					</button>
				)}
				<PhoneSheetLabel className="pt-3">
					{t("joinWithInviteLink", "Join with invite link")}
				</PhoneSheetLabel>
				<div className="px-2 pb-1">
					<JoinInlineExpanded />
				</div>
				<PhoneSheetSeparator />
				<button
					type="button"
					aria-pressed={visibilityMode}
					onClick={() => run(() => onVisibilityModeChange(!visibilityMode))}
					className={PHONE_ROW}
				>
					<Eye aria-hidden />
					<span className="flex-1">
						{t("showHideApps", "Show / hide apps")}
					</span>
					{visibilityMode && <Check aria-hidden />}
				</button>
			</PhoneSheet>
		</>
	);
}
