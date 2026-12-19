"use client";

import { useTranslation } from "@flow-like/locales";
import {
	type ComponentType,
	type RefObject,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { useBotApps, useBotLabels } from "../../../hooks/use-bots";
import { observeResize } from "../../../lib/observe-resize";
import { cn } from "../../../lib/utils";
import { useBackend, useSignedIn } from "../../../state/backend-state";
import type { IBot } from "../../../state/backend-state/bot-state";
import { useGlobalChatStore } from "../../../state/global-chat/global-chat-store";
import { ChatMemorySettings } from "../../global-chat/chat-memory-settings";
import { ChatModelSettings } from "../../global-chat/chat-model-settings";
import { DialogDescription, DialogTitle } from "../../ui/dialog";
import { hasBotWorkspace } from "../bot-panel-tabs";
import { BotMemoryPane } from "../bot-workspace-panes";
import type { BotDraft } from "./bot-draft";
import { useBotPresetTexts } from "./bot-editor-copy";
import { type BotDiscardPrompt, BotEditorFooter } from "./bot-editor-footer";
import type { BotEditorMode, BotEditorStep } from "./bot-editor-steps";
import { findBotPreset } from "./bot-presets";
import { BotPreviewPanel } from "./bot-preview-panel";
import { BotStepNav } from "./bot-step-nav";
import { AbilitiesStep, FlowPilotAbilityStep } from "./steps/abilities-step";
import { BrainStep } from "./steps/brain-step";
import { DescribeStep } from "./steps/describe-step";
import { LocationStep } from "./steps/location-step";
import { LookStep } from "./steps/look-step";
import { BotMemoryModelField } from "./steps/memory-model-field";
import { BotModelPinsField } from "./steps/model-pins-field";
import { SafetyStep } from "./steps/safety-step";
import { SecretsStep } from "./steps/secrets-step";
import { type BotEditor, useBotEditor } from "./use-bot-editor";
import { useBotEditorSubmit } from "./use-bot-editor-submit";

export interface BotEditorSuiteProps {
	mode: BotEditorMode;
	bot: IBot | null;
	onSaved?: (bot: IBot) => void;
	onDuplicated?: (bot: IBot) => void;
	/** A new bot starts on this managed device. */
	initialDeviceId?: string;
	/** Closes without asking; used after a save, a duplicate or a confirmed discard. */
	close: () => void;
	discard: BotDiscardPrompt;
	onDirtyChange: (dirty: boolean) => void;
}

type StepViewProps = Readonly<{ editor: BotEditor }>;

/** Signed out on the desktop every new bot is local, and a local bot stays local until it moves. */
function useLivesOnThisComputer(bot: IBot | null): boolean {
	const signedIn = useSignedIn();
	const keepsLocalBots = Boolean(useBackend().botState?.local);
	return bot?.local === true || (!signedIn && keepsLocalBots);
}

/** The whole creation suite: step navigation, a live preview beside each step, and the footer. */
export function BotEditorSuite({
	mode,
	bot,
	onSaved,
	onDuplicated,
	initialDeviceId,
	close,
	discard,
	onDirtyChange,
}: Readonly<BotEditorSuiteProps>) {
	const { t } = useTranslation("bots");
	const labels = useBotLabels();
	const localOnly = useLivesOnThisComputer(bot);
	const attached = useBotApps(bot?.id);
	const editor = useBotEditor(mode, bot, {
		localOnly,
		initialDeviceId,
		savedApps: attached.data,
	});
	const submit = useBotEditorSubmit(editor, { onSaved, onDuplicated, close });
	const body = useRef<HTMLFieldSetElement>(null);
	const sideBySide = useSideBySide(body);
	useEffect(() => onDirtyChange(editor.dirty), [editor.dirty, onDirtyChange]);
	useEffect(() => () => onDirtyChange(false), [onDirtyChange]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: each step opens at its top, wherever the last one was scrolled to
	useLayoutEffect(() => {
		if (body.current) body.current.scrollTop = 0;
	}, [editor.step]);
	return (
		<>
			<header className="flex shrink-0 flex-col gap-3 border-b border-border px-4 pt-3.5 pb-3 sm:gap-4 sm:px-6 sm:pt-5">
				<div className="flex min-h-9 min-w-0 flex-col justify-center gap-1 pr-10">
					<DialogTitle className="truncate">
						{editor.original
							? t("editor.title.edit")
							: t("editor.title.create")}
					</DialogTitle>
					<DialogDescription className="text-xs max-sm:sr-only">
						{editor.original
							? t("editor.subtitle.edit", {
									name: labels(editor.original).name,
								})
							: t("editor.subtitle.create")}
					</DialogDescription>
				</div>
				<BotStepNav
					steps={editor.steps}
					current={editor.step}
					flagged={editor.flaggedSteps}
					onSelect={editor.goTo}
				/>
			</header>
			<fieldset
				ref={body}
				disabled={submit.saving || submit.deleting || submit.duplicating}
				className="@container min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain px-4 py-4 sm:px-6 sm:py-6"
			>
				<BotEditorStepBody editor={editor} sideBySide={sideBySide} />
			</fieldset>
			<BotEditorFooter editor={editor} submit={submit} discard={discard} />
		</>
	);
}

/** The body width (padding included) from which the preview sits beside the step instead of above it. */
const SIDE_BY_SIDE_MIN_WIDTH = 720;

function useSideBySide(ref: RefObject<HTMLElement | null>): boolean {
	const [sideBySide, setSideBySide] = useState(false);
	useLayoutEffect(() => {
		const element = ref.current;
		if (!element) return;
		const measure = () =>
			setSideBySide(element.clientWidth >= SIDE_BY_SIDE_MIN_WIDTH);
		measure();
		return observeResize([element], measure);
	}, [ref]);
	return sideBySide;
}

/** A missing name is flagged once the user is about to create or save, not while they explore. */
function isNameInvalid(editor: BotEditor): boolean {
	const finishing =
		editor.mode === "edit" || editor.step === editor.steps.at(-1);
	for (const problem of editor.problems) {
		if (problem.code === "name_too_long") return true;
		if (problem.code === "name_required" && finishing) return true;
	}
	return false;
}

function usePreviewBadge(editor: BotEditor, shown: BotDraft) {
	const { t } = useTranslation("bots");
	const presetTexts = useBotPresetTexts();
	const preset = findBotPreset(shown.presetId);
	if (preset) return presetTexts(preset).name;
	return editor.step === "describe" ? t("editor.preview.blank") : undefined;
}

function BotEditorStepBody({
	editor,
	sideBySide,
}: Readonly<{ editor: BotEditor; sideBySide: boolean }>) {
	const system = editor.original?.system ?? null;
	const nameInvalid = isNameInvalid(editor);
	const describing = editor.step === "describe";
	const shown = describing ? editor.candidate : editor.draft;
	const badge = usePreviewBadge(editor, shown);
	if (editor.step === "look")
		return (
			<LookStep
				draft={editor.draft}
				system={system}
				nameInvalid={nameInvalid}
				onIdentityChange={editor.setIdentity}
				onAppearanceChange={editor.setAppearance}
			/>
		);
	const StepView = STEP_VIEWS[editor.step];
	return (
		<div
			className={cn(
				"grid items-start",
				sideBySide
					? "grid-cols-[minmax(220px,0.85fr)_minmax(0,2fr)] gap-7"
					: "gap-6",
			)}
		>
			<BotPreviewPanel
				draft={shown}
				system={system}
				readOnly={describing}
				compact={!sideBySide}
				badge={badge}
				nameInvalid={nameInvalid}
				onChange={editor.setIdentity}
				className={sideBySide ? "sticky top-0" : undefined}
			/>
			<div className="@container min-w-0">
				<StepView editor={editor} />
			</div>
		</div>
	);
}

function DescribeView({ editor }: StepViewProps) {
	return (
		<DescribeStep
			text={editor.describeText}
			matches={editor.matches}
			choice={editor.choice}
			onTextChange={editor.setDescribeText}
			onPick={editor.pickPreset}
			onScratch={editor.startFromScratch}
		/>
	);
}

function AbilitiesView({ editor }: StepViewProps) {
	if (editor.flowPilot) return <FlowPilotAbilityStep />;
	return (
		<AbilitiesStep
			draft={editor.draft}
			botId={editor.original?.id ?? null}
			localOnly={editor.localOnly}
			appAccess={editor.appAccess}
			pendingAppIds={editor.pendingAppIds}
			onPendingAppIdsChange={editor.setPendingAppIds}
			pendingEmailAlias={editor.pendingEmailAlias}
			onPendingEmailAliasChange={editor.setPendingEmailAlias}
			onToggle={editor.toggleCapability}
			onProfileChange={editor.setProfileId}
			onEmbeddingModelChange={editor.setEmbeddingModel}
		/>
	);
}

/**
 * Memory model changes stay in the bot's draft. Flux manages FlowPilot's memories per profile;
 * every other bot manages its own saved entries.
 */
function BrainView({ editor }: StepViewProps) {
	const { draft, original } = editor;
	const labels = useBotLabels();
	const chatEmbeddingModel = useGlobalChatStore(
		(state) => state.embeddingModelId,
	);
	const remembers = editor.flowPilot || draft.capabilities.includes("memory");
	return (
		<div className="flex flex-col gap-5">
			<BrainStep
				instructions={draft.instructions}
				model={draft.model}
				location={draft.location}
				onInstructionsChange={editor.setInstructions}
				onModelChange={editor.setModel}
			>
				{!draft.model.primary && <ChatModelSettings />}
				{remembers && (
					<BotMemoryModelField
						value={draft.embeddingModel}
						onChange={editor.setEmbeddingModel}
					/>
				)}
				<BotModelPinsField
					values={{
						sttModel: draft.sttModel,
						ttsModel: draft.ttsModel,
						imageModel: draft.imageModel,
						visionModel: draft.visionModel,
						subtaskModel: draft.subtaskModel,
					}}
					onChange={editor.setModelPin}
				/>
			</BrainStep>
			{original && (
				<ChatMemorySettings
					botId={original.system === "flux" ? null : original.id}
					showModelPicker={false}
					memoryEnabled={
						remembers && Boolean(draft.embeddingModel || chatEmbeddingModel)
					}
					memoryContent={
						hasBotWorkspace(original) ? (
							<BotMemoryPane
								botId={original.id}
								bot={original}
								embeddingModel={original.embedding_model}
								name={labels(original).name}
							/>
						) : undefined
					}
				/>
			)}
		</div>
	);
}

function LocationView({ editor }: StepViewProps) {
	return (
		<LocationStep
			location={editor.draft.location}
			localOnly={editor.localOnly}
			deviceId={editor.draft.deviceId}
			executionMode={editor.draft.executionMode}
			removed={editor.removedCapabilities}
			restored={editor.restoredCapabilities}
			onLocationChange={editor.setLocation}
			onDeviceChange={editor.setDeviceId}
			onExecutionModeChange={editor.setExecutionMode}
		/>
	);
}

function SafetyView({ editor }: StepViewProps) {
	return (
		<SafetyStep
			draft={editor.draft}
			locked={editor.flowPilot}
			localOnly={editor.localOnly}
			onClassificationChange={editor.setClassification}
			onToggle={editor.toggleCapability}
			onOthersCanInviteChange={editor.setOthersCanInvite}
			onOthersDailyTurnsChange={editor.setOthersDailyTurns}
		/>
	);
}

function SecretsView({ editor }: StepViewProps) {
	return editor.original ? <SecretsStep botId={editor.original.id} /> : null;
}

const STEP_VIEWS: Readonly<
	Record<Exclude<BotEditorStep, "look">, ComponentType<StepViewProps>>
> = {
	describe: DescribeView,
	abilities: AbilitiesView,
	brain: BrainView,
	location: LocationView,
	safety: SafetyView,
	secrets: SecretsView,
};
