"use client";

import { Trans, i18n as i18next, useTranslation } from "@flow-like/locales";
import {
	CheckIcon,
	CopyIcon,
	CornerRightUpIcon,
	ExternalLinkIcon,
	InfoIcon,
} from "lucide-react";
import {
	type RefObject,
	forwardRef,
	memo,
	useCallback,
	useImperativeHandle,
	useMemo,
	useState,
} from "react";
import { type IBoard, cn } from "../../../lib";
import { buildNodeDocsUrl } from "../../../lib/node-docs-url";
import { NODE_PERMISSION_LABELS } from "../../../lib/permission/node-permission";
import type { INode } from "../../../lib/schema/flow/node";
import { type IPin, IPinType } from "../../../lib/schema/flow/pin";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import { DynamicImage } from "../../ui/dynamic-image";
import { Separator } from "../../ui/separator";
import { Sheet, SheetContent, SheetHeader } from "../../ui/sheet";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../ui/tooltip";
import { NodeEffectChips } from "../node-effects";
import { typeToColor } from "../utils";

export interface FlowNodeInfoOverlayHandle {
	openNodeInfo: (node: INode) => void;
	close: () => void;
}

type FlowNodeInfoOverlayProps = {
	className?: string;
	refs:
		| {
				[key: string]: string;
		  }
		| undefined;
	boardRef: RefObject<IBoard | undefined>;
	onFocusNode: (nodeId: string) => void;
};

const HeroSection = memo(
	({
		node,
		unrefValue,
	}: { node: INode; unrefValue: (key: string) => string }) => {
		const category = node.category
			.split("/")
			.map(
				(segment) =>
					segment.charAt(0).toUpperCase() + segment.slice(1).toLowerCase(),
			)
			.join(" / ");

		return (
			<div className="rounded-xl md:rounded-2xl bg-linear-to-br from-primary/15 via-primary/5 to-transparent p-3 md:p-5 border border-primary/20">
				<div className="flex items-start gap-3 md:gap-4">
					{node.icon ? (
						<div className="flex items-center justify-center w-10 h-10 md:w-12 md:h-12 rounded-xl md:rounded-2xl bg-background/50 border border-primary/20 shrink-0">
							<DynamicImage
								className="w-6 h-6 md:w-7 md:h-7 bg-foreground"
								url={node.icon}
							/>
						</div>
					) : (
						<div className="flex items-center justify-center w-10 h-10 md:w-12 md:h-12 rounded-xl md:rounded-2xl bg-primary/10 border border-primary/20 text-primary shrink-0">
							<InfoIcon className="w-5 h-5 md:w-6 md:h-6" />
						</div>
					)}
					<div className="flex-1 min-w-0 space-y-1.5 md:space-y-2">
						<div className="flex items-center gap-1.5 md:gap-2 flex-wrap">
							<Badge
								variant="secondary"
								className="text-[10px] md:text-xs uppercase tracking-wide"
							>
								{category}
							</Badge>
							{node.layer && (
								<Badge variant="outline" className="text-[10px] md:text-xs">
									{i18next.t("layerLayer", "Layer: {{layer}}", {
										layer: node.layer,
									})}
								</Badge>
							)}
						</div>
						<div>
							<h2 className="text-lg md:text-2xl font-semibold leading-tight">
								{node.friendly_name}
							</h2>
							<p className="text-[10px] md:text-xs text-muted-foreground font-mono break-all">
								{node.name}
							</p>
						</div>
						<p className="text-xs md:text-sm text-muted-foreground leading-relaxed">
							{unrefValue(node.description)}
						</p>
					</div>
				</div>
			</div>
		);
	},
);
HeroSection.displayName = "HeroSection";

const KeyFactCard = memo(
	({ label, value }: { label: string; value: string | number | boolean }) => {
		return (
			<div className="rounded-lg md:rounded-xl border bg-card/80 p-2.5 md:p-3 shadow-sm">
				<p className="text-[10px] md:text-[11px] uppercase tracking-wide text-muted-foreground">
					{label}
				</p>
				<p className="mt-0.5 md:mt-1 text-sm md:text-base font-medium wrap-break-word">
					{value ?? "—"}
				</p>
			</div>
		);
	},
);
KeyFactCard.displayName = "KeyFactCard";

const OverviewSection = memo(({ node }: { node: INode }) => {
	const facts = useMemo(
		() => [
			{ label: i18next.t("category", "Category"), value: node.category },
			{ label: i18next.t("layer2", "Layer"), value: node.layer ?? "Global" },
			{
				label: i18next.t("entryPoint", "Entry point"),
				value: node.start
					? i18next.t("startsFlows", "Starts flows")
					: "Utility",
			},
			{
				label: i18next.t("longRunning", "Long running"),
				value: node.long_running ? "Yes" : "No",
			},
			{
				label: i18next.t("eventCallback", "Event callback"),
				value: node.event_callback ? "Enabled" : "Disabled",
			},
		],
		[
			node.category,
			node.layer,
			node.start,
			node.long_running,
			node.event_callback,
		],
	);

	return (
		<div className="space-y-3 md:space-y-4">
			<h3 className="text-xs md:text-sm font-semibold tracking-wide text-muted-foreground uppercase">
				{i18next.t("overview", "Overview")}
			</h3>
			<div className="grid grid-cols-1 gap-2 md:gap-3 sm:grid-cols-2">
				{facts.map((fact) => (
					<KeyFactCard key={fact.label} label={fact.label} value={fact.value} />
				))}
			</div>
		</div>
	);
});
OverviewSection.displayName = "OverviewSection";

function formatPermission(perm: string): { label: string; icon: string } {
	return (
		NODE_PERMISSION_LABELS[perm as keyof typeof NODE_PERMISSION_LABELS] ?? {
			label: perm,
			icon: "🔒",
		}
	);
}

const PermissionsSection = memo(({ node }: { node: INode }) => {
	const permissions = node.wasm?.permissions;
	if (!permissions?.length && !node.wasm?.package_id) return null;

	return (
		<div className="space-y-3 md:space-y-4">
			<h3 className="text-xs md:text-sm font-semibold tracking-wide text-muted-foreground uppercase">
				{i18next.t("wasmNode", "WASM Node")}
			</h3>
			{node.wasm?.package_id && (
				<div className="flex items-center gap-2 text-xs text-muted-foreground font-mono">
					<span className="shrink-0">{i18next.t("package", "Package:")}</span>
					<span className="truncate">{node.wasm.package_id}</span>
				</div>
			)}
			{permissions && permissions.length > 0 ? (
				<div className="flex flex-wrap gap-1.5">
					{permissions.map((perm) => {
						const { label, icon } = formatPermission(perm);
						return (
							<Badge key={perm} variant="secondary" className="text-xs gap-1">
								<span>{icon}</span>
								{label}
							</Badge>
						);
					})}
				</div>
			) : (
				<p className="text-xs text-muted-foreground">
					{i18next.t(
						"noAdditionalPermissionsRequired",
						"No additional permissions required.",
					)}
				</p>
			)}
		</div>
	);
});
PermissionsSection.displayName = "PermissionsSection";

const DocsPreview = memo(({ url }: { url: string }) => {
	return (
		<div className="h-[70vh] min-h-[360px] overflow-hidden rounded-xl border bg-card md:h-full md:min-h-0">
			<iframe
				title={i18next.t("nodeDocsPreview", "Node docs preview")}
				src={url}
				className="h-full w-full"
				loading="lazy"
				sandbox="allow-scripts"
			/>
		</div>
	);
});
DocsPreview.displayName = "DocsPreview";

const CopySchemaButton = memo(
	({
		schema,
		unrefValue,
	}: { schema: string; unrefValue: (key: string) => string }) => {
		const [copied, setCopied] = useState(false);

		const handleCopy = useCallback(() => {
			const resolved = unrefValue(schema);
			navigator.clipboard.writeText(resolved).then(() => {
				setCopied(true);
				setTimeout(() => setCopied(false), 2000);
			});
		}, [schema, unrefValue]);

		return (
			<Tooltip>
				<TooltipTrigger asChild>
					<Button
						variant="ghost"
						size="icon"
						className="h-5 w-5 md:h-6 md:w-6"
						onClick={handleCopy}
					>
						{copied ? (
							<CheckIcon className="w-3 h-3 text-emerald-500" />
						) : (
							<CopyIcon className="w-3 h-3" />
						)}
					</Button>
				</TooltipTrigger>
				<TooltipContent>
					<p className="text-xs">{copied ? "Copied!" : "Copy Schema"}</p>
				</TooltipContent>
			</Tooltip>
		);
	},
);
CopySchemaButton.displayName = "CopySchemaButton";

const PinInfo = memo(
	({ pin, unrefValue }: { pin: IPin; unrefValue: (key: string) => string }) => {
		const color = typeToColor(pin.data_type);

		return (
			<div className="group relative p-2.5 md:p-3 rounded-lg border bg-card hover:bg-accent/50 hover:border-accent transition-all">
				<div className="flex items-start gap-2 md:gap-3">
					<div className="shrink-0 mt-0.5">
						<div
							className="w-2.5 h-2.5 md:w-3 md:h-3 rounded-full border-2 border-background shadow-sm"
							style={{ backgroundColor: color }}
						/>
					</div>
					<div className="flex-1 min-w-0 space-y-1.5 md:space-y-2">
						<div className="flex items-start justify-between gap-2">
							<h4 className="text-xs md:text-sm font-medium leading-tight">
								{pin.friendly_name}
							</h4>
							<div className="flex items-center gap-1 shrink-0">
								{pin.schema && (
									<CopySchemaButton
										schema={pin.schema}
										unrefValue={unrefValue}
									/>
								)}
								<Badge
									variant="outline"
									className="text-[9px] md:text-[10px] px-1 md:px-1.5 py-0 h-4 md:h-5"
									style={{ borderColor: color, color }}
								>
									{pin.data_type}
								</Badge>
							</div>
						</div>
						<p className="text-[10px] md:text-xs text-muted-foreground leading-relaxed">
							{unrefValue(pin.description)}
						</p>
						<div className="flex items-center gap-2 md:gap-3 text-[9px] md:text-[10px] text-muted-foreground">
							<span className="flex items-center gap-1">
								<span className="font-medium">
									{i18next.t("type", "Type:")}
								</span>
								<code className="px-1 py-0.5 rounded bg-muted">
									{pin.value_type}
								</code>
							</span>
						</div>
					</div>
				</div>
			</div>
		);
	},
);
PinInfo.displayName = "PinInfo";

const PinsSection = memo(
	({
		inputPins,
		outputPins,
		unrefValue,
	}: {
		inputPins: IPin[];
		outputPins: IPin[];
		unrefValue: (key: string) => string;
	}) => {
		return (
			<div className="space-y-3 md:space-y-4">
				<h3 className="text-xs md:text-sm font-semibold flex items-center gap-2">
					<Trans i18nKey="divClassnamew05Mdw1H3Mdh4BgprimaryRoundedfullPins">
						<div className="w-0.5 md:w-1 h-3 md:h-4 bg-primary rounded-full" />
						Pins
					</Trans>
				</h3>

				{inputPins.length > 0 && (
					<div className="space-y-2 md:space-y-3">
						<div className="flex items-center gap-1.5 md:gap-2">
							<Badge variant="outline" className="text-[10px] md:text-xs">
								{i18next.t("input", "Input")}
							</Badge>
							<span className="text-[10px] md:text-xs text-muted-foreground">
								{inputPins.length} {inputPins.length === 1 ? "pin" : "pins"}
							</span>
						</div>
						<div className="space-y-1.5 md:space-y-2">
							{inputPins.map((pin) => (
								<PinInfo key={pin.id} pin={pin} unrefValue={unrefValue} />
							))}
						</div>
					</div>
				)}

				{outputPins.length > 0 && (
					<div className="space-y-2 md:space-y-3">
						<div className="flex items-center gap-1.5 md:gap-2">
							<Badge variant="outline" className="text-[10px] md:text-xs">
								{i18next.t("output", "Output")}
							</Badge>
							<span className="text-[10px] md:text-xs text-muted-foreground">
								{outputPins.length} {outputPins.length === 1 ? "pin" : "pins"}
							</span>
						</div>
						<div className="space-y-1.5 md:space-y-2">
							{outputPins.map((pin) => (
								<PinInfo key={pin.id} pin={pin} unrefValue={unrefValue} />
							))}
						</div>
					</div>
				)}
			</div>
		);
	},
);
PinsSection.displayName = "PinsSection";

const EffectsSection = memo(({ effects }: { effects: INode["effects"] }) => {
	const { t } = useTranslation("flow");
	return (
		<div className="space-y-3 md:space-y-4">
			<h3 className="text-xs md:text-sm font-semibold flex items-center gap-2">
				<div className="w-0.5 md:w-1 h-3 md:h-4 bg-primary rounded-full" />
				{t("effects", "Effects")}
			</h3>
			<p className="text-[10px] md:text-xs text-muted-foreground">
				{t(
					"effectsExplanation",
					"What this node does outside the board. Governance checks judge these effects against your data and models.",
				)}
			</p>
			<NodeEffectChips effects={effects} showNone />
		</div>
	);
});
EffectsSection.displayName = "EffectsSection";

const FnRefsSection = memo(
	({
		fnRefs,
		boardRef,
		onFocusNode,
	}: {
		fnRefs: NonNullable<INode["fn_refs"]>;
		boardRef: RefObject<IBoard | undefined>;
		onFocusNode: (nodeId: string) => void;
	}) => {
		return (
			<div className="space-y-3 md:space-y-4">
				<h3 className="text-xs md:text-sm font-semibold flex items-center gap-2">
					<Trans i18nKey="divClassnamew05Mdw1H3Mdh4BgprimaryRoundedfullFunctionReferences">
						<div className="w-0.5 md:w-1 h-3 md:h-4 bg-primary rounded-full" />
						Function References
					</Trans>
				</h3>
				<div className="space-y-2 md:space-y-3">
					{fnRefs.can_reference_fns && (
						<div className="flex items-start gap-2 md:gap-3 p-2.5 md:p-3 rounded-lg bg-muted/50 border">
							<div className="flex items-center justify-center w-5 h-5 md:w-6 md:h-6 rounded-full bg-primary/10 text-primary shrink-0 mt-0.5">
								<span className="text-[10px] md:text-xs font-semibold">→</span>
							</div>
							<div className="flex-1 min-w-0">
								<p className="text-xs md:text-sm font-medium">
									{i18next.t(
										"canReferenceFunctions",
										"Can reference functions",
									)}
								</p>
								<p className="text-[10px] md:text-xs text-muted-foreground mt-0.5">
									{i18next.t(
										"thisNodeCanCallOtherFunctionsInTheFlow",
										"This node can call other functions in the flow",
									)}
								</p>
							</div>
						</div>
					)}
					{fnRefs.can_be_referenced_by_fns && (
						<div className="flex items-start gap-2 md:gap-3 p-2.5 md:p-3 rounded-lg bg-muted/50 border">
							<div className="flex items-center justify-center w-5 h-5 md:w-6 md:h-6 rounded-full bg-primary/10 text-primary shrink-0 mt-0.5">
								<span className="text-[10px] md:text-xs font-semibold">←</span>
							</div>
							<div className="flex-1 min-w-0">
								<p className="text-xs md:text-sm font-medium">
									{i18next.t("canBeReferenced", "Can be referenced")}
								</p>
								<p className="text-[10px] md:text-xs text-muted-foreground mt-0.5">
									{i18next.t(
										"otherFunctionsCanCallThisNode",
										"Other functions can call this node",
									)}
								</p>
							</div>
						</div>
					)}
					{fnRefs.fn_refs.length > 0 && (
						<div className="space-y-1.5 md:space-y-2">
							<p className="text-[10px] md:text-xs font-medium text-muted-foreground">
								{i18next.t("activeReferences", "Active References")}
							</p>
							<div className="space-y-1.5 md:space-y-2">
								{fnRefs.fn_refs.map((ref) => (
									<div
										key={ref}
										className="flex items-center gap-2 md:gap-3 rounded-lg md:rounded-xl border bg-card/70 px-2.5 py-1.5 md:px-3 md:py-2"
									>
										<code className="text-[10px] md:text-xs font-mono wrap-break-word flex-1">
											{boardRef.current?.nodes[ref]?.friendly_name || ref}
										</code>
										<Button
											variant="outline"
											size="icon"
											className="h-5 w-5 md:h-6 md:w-6 p-1"
											onClick={() => onFocusNode(ref)}
											title={i18next.t("goToNode", "Go to node")}
										>
											<CornerRightUpIcon className="w-3 h-3 md:w-3.5 md:h-3.5" />
										</Button>
									</div>
								))}
							</div>
						</div>
					)}
				</div>
			</div>
		);
	},
);
FnRefsSection.displayName = "FnRefsSection";

export const FlowNodeInfoOverlay = forwardRef<
	FlowNodeInfoOverlayHandle,
	FlowNodeInfoOverlayProps
>(({ className, refs, boardRef, onFocusNode }, ref) => {
	const [isOpen, setIsOpen] = useState(false);
	const [selectedNode, setSelectedNode] = useState<INode | null>(null);

	useImperativeHandle(ref, () => ({
		openNodeInfo: (node: INode) => {
			setSelectedNode(node);
			setIsOpen(true);
		},
		close: () => {
			setIsOpen(false);
		},
	}));

	const unrefValue = useCallback(
		(key: string): string => {
			return refs?.[key] ?? key;
		},
		[refs],
	);

	const inputPins = useMemo(
		() =>
			selectedNode
				? Object.values(selectedNode.pins)
						.filter((pin) => pin.pin_type === IPinType.Input)
						.sort((a, b) => a.index - b.index)
				: [],
		[selectedNode],
	);

	const outputPins = useMemo(
		() =>
			selectedNode
				? Object.values(selectedNode.pins)
						.filter((pin) => pin.pin_type === IPinType.Output)
						.sort((a, b) => a.index - b.index)
				: [],
		[selectedNode],
	);

	const docsUrl = useMemo(
		() => (selectedNode ? buildNodeDocsUrl(selectedNode) : ""),
		[selectedNode],
	);

	const hasFnRefs =
		selectedNode?.fn_refs &&
		(selectedNode.fn_refs.can_reference_fns ||
			selectedNode.fn_refs.can_be_referenced_by_fns);

	if (!selectedNode) return null;

	return (
		<Sheet open={isOpen} onOpenChange={setIsOpen}>
			<SheetContent
				side="bottom"
				className={cn(
					"max-h-[92vh] overflow-hidden flex flex-col p-0 md:inset-y-0 md:right-0 md:left-auto md:h-full md:max-h-full md:w-[90vw] lg:w-[80vw] xl:w-[75vw] md:border-l md:data-[state=closed]:slide-out-to-right md:data-[state=open]:slide-in-from-right",
					className,
				)}
			>
				<SheetHeader className="shrink-0 border-b pb-3 pt-4 px-4 md:px-6 md:pb-4">
					<HeroSection node={selectedNode} unrefValue={unrefValue} />
				</SheetHeader>

				<div className="flex-1 overflow-hidden flex flex-col md:flex-row gap-0 md:gap-4">
					{/* Left side - Node info */}
					<div className="flex-1 overflow-y-auto space-y-6 md:space-y-8 py-4 px-4 md:py-6 md:px-6 min-w-0">
						<OverviewSection node={selectedNode} />

						{selectedNode.wasm && (
							<>
								<Separator />
								<PermissionsSection node={selectedNode} />
							</>
						)}

						<Separator />
						<PinsSection
							inputPins={inputPins}
							outputPins={outputPins}
							unrefValue={unrefValue}
						/>

						{Array.isArray(selectedNode.effects) && (
							<>
								<Separator />
								<EffectsSection effects={selectedNode.effects} />
							</>
						)}

						{hasFnRefs && selectedNode.fn_refs && (
							<>
								<Separator />
								<FnRefsSection
									fnRefs={selectedNode.fn_refs}
									boardRef={boardRef}
									onFocusNode={onFocusNode}
								/>
							</>
						)}

						{/* Documentation section on mobile */}
						{docsUrl && (
							<>
								<Separator className="md:hidden" />
								<div className="md:hidden space-y-3">
									<DocsPreview url={docsUrl} />
								</div>
							</>
						)}
					</div>

					{/* Right side - Documentation (desktop only) */}
					{docsUrl && (
						<div className="hidden md:flex md:border-l md:flex-1 md:min-w-0 md:overflow-hidden md:flex-col py-6 px-6">
							<DocsPreview url={docsUrl} />
						</div>
					)}
				</div>

				<div className="shrink-0 border-t pt-3 pb-3 px-4 md:hidden">
					<Button variant="outline" size="sm" className="w-full" asChild>
						<a
							href={docsUrl}
							target="_blank"
							rel="noopener noreferrer"
							className="inline-flex items-center justify-center gap-2"
						>
							<ExternalLinkIcon className="w-4 h-4" />
							{i18next.t("openFullDocumentation", "Open full documentation")}
						</a>
					</Button>
				</div>
			</SheetContent>
		</Sheet>
	);
});

FlowNodeInfoOverlay.displayName = "FlowNodeInfoOverlay";
