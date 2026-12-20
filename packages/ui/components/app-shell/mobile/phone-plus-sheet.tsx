"use client";

import { useTranslation } from "@flow-like/locales";
import { BrainCircuit, ChevronRight, Paperclip } from "lucide-react";
import { type RefObject, useCallback, useRef } from "react";
import type {
	ComposerAttachKind,
	ComposerAttachSource,
} from "../../../state/composer-capture";
import type { ChatBoxRef } from "../../interfaces/chat-default/chatbox";
import {
	ATTACH_SOURCE_ICONS,
	useAttachSources,
} from "../../interfaces/chat-default/chatbox/attach-menu";
import { useChatModelModes } from "../../models";
import { usePhoneModelCatalog } from "./phone-picker";
import { PHONE_ROW, PhoneSheet } from "./phone-sheet";

/** Sources big enough for a tile at the top of the sheet; the rest are rows under it. */
const TILE_KINDS: ReadonlySet<ComposerAttachKind> = new Set([
	"take_photo",
	"scan_document",
]);
const TILE =
	"flex min-h-21 flex-col items-center justify-center gap-2 rounded-2xl bg-muted/70 px-2 text-center text-[13px] font-medium text-foreground outline-none transition-colors hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring [&_svg]:size-5.5";

export interface PhonePlusSheetProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	composer: RefObject<ChatBoxRef | null>;
	/** Offers "Choose a model" for a bot that takes a model choice. */
	chooseModel?: boolean;
}

function ChooseModelRow({ onOpen }: Readonly<{ onOpen: () => void }>) {
	const { t } = useTranslation("nav");
	const { label } = useChatModelModes();
	return (
		<button type="button" onClick={onOpen} className={PHONE_ROW}>
			<BrainCircuit />
			<span className="min-w-0 flex-1 truncate">
				{t("mobile.plus.model", "Choose a model")}
			</span>
			<span className="max-w-[40%] truncate text-[13px] text-muted-foreground">
				{label}
			</span>
			<ChevronRight className="text-muted-foreground" />
		</button>
	);
}

/** The phone composer's "+": files and photos, the device's capture sources, and the model. */
export function PhonePlusSheet({
	open,
	onOpenChange,
	composer,
	chooseModel = false,
}: Readonly<PhonePlusSheetProps>) {
	const { t } = useTranslation("nav");
	const fileInput = useRef<HTMLInputElement>(null);
	const openCatalog = usePhoneModelCatalog((state) => state.setOpen);
	const addFiles = useCallback(
		(files: File[]) => composer.current?.addFiles?.(files),
		[composer],
	);
	const insertText = useCallback(
		(text: string) => composer.current?.insertText?.(text),
		[composer],
	);
	const { available, label, run } = useAttachSources({
		fileUpload: true,
		onAddFiles: addFiles,
		onInsertText: insertText,
	});
	const tiles = available.filter((source) => TILE_KINDS.has(source.kind));
	const rows = available.filter((source) => !TILE_KINDS.has(source.kind));
	const runSource = (source: ComposerAttachSource) => {
		onOpenChange(false);
		void run(source);
	};

	return (
		<>
			<input
				ref={fileInput}
				type="file"
				multiple
				hidden
				tabIndex={-1}
				aria-hidden
				onChange={(event) => {
					const files = Array.from(event.target.files ?? []);
					if (files.length > 0) addFiles(files);
					event.target.value = "";
				}}
			/>
			<PhoneSheet
				open={open}
				onOpenChange={onOpenChange}
				title={t("mobile.plus.title", "Add to your message")}
			>
				<div className="grid grid-cols-3 gap-2 pt-1 pb-2">
					{tiles.map((source) => {
						const Icon = ATTACH_SOURCE_ICONS[source.kind];
						return (
							<button
								key={source.kind}
								type="button"
								onClick={() => runSource(source)}
								className={TILE}
							>
								<Icon />
								{label(source.kind)}
							</button>
						);
					})}
					<button
						type="button"
						onClick={() => {
							fileInput.current?.click();
							onOpenChange(false);
						}}
						className={TILE}
					>
						<Paperclip />
						{t("mobile.plus.files", "Photos and files")}
					</button>
				</div>
				{rows.map((source) => {
					const Icon = ATTACH_SOURCE_ICONS[source.kind];
					return (
						<button
							key={source.kind}
							type="button"
							onClick={() => runSource(source)}
							className={PHONE_ROW}
						>
							<Icon />
							<span className="flex-1">{label(source.kind)}</span>
						</button>
					);
				})}
				{chooseModel && (
					<ChooseModelRow
						onOpen={() => {
							onOpenChange(false);
							openCatalog(true);
						}}
					/>
				)}
			</PhoneSheet>
		</>
	);
}
