"use client";
import { LegacyBoardRuntimeScope } from "./board-runtime";

import { useTranslation } from "@flow-like/locales";
import {
	Background,
	BackgroundVariant,
	type NodeProps,
	ReactFlow,
	type ReactFlowInstance,
	type Node as ReactFlowNode,
	ReactFlowProvider,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import {
	ChevronRight,
	Crosshair,
	Info,
	Layers,
	type LucideIcon,
	ShieldIcon,
	Variable,
} from "lucide-react";
import { useTheme } from "next-themes";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { resolveLayerChain } from "../../hooks/use-layer-navigation";
import { type IBoard, type INode, type IVariable, parseBoard } from "../../lib";
import {
	type IBoardAssessment,
	openFindings,
} from "../../lib/board-assessment";
import { acceptedCount } from "../../lib/board-assessment-view";
import { isRecord } from "../../lib/response-shape";
import type { ILayer, ILayerType } from "../../lib/schema/flow/board";
import {
	Badge,
	ScrollArea,
	Separator,
	Tabs,
	TabsContent,
	TabsList,
	TabsTrigger,
} from "../ui";
import {
	AssessmentFindingItem,
	DimensionGrades,
	GradeBadge,
	type IFindingNodeTarget,
	ProfileChips,
} from "./assessment/assessment-parts";
import { CallFunctionNode } from "./call-function-node";
import {
	CommentNode,
	type CommentNode as CommentNodeType,
} from "./comment-node";
import { FlowBreadCrumb } from "./flow-breadcrumb";
import { FlowNode, type FlowNode as FlowNodeType } from "./flow-node";
import { type ILayerInnerNode, LayerInnerNode } from "./layer-inner-node";
import { LayerNode, type LayerNode as LayerNodeType } from "./layer-node";
import { NodeEffectChips } from "./node-effects";

function normalizedLayerId(layerId?: string | null) {
	return layerId && layerId !== "" ? layerId : undefined;
}

// Read-only wrapped node types – pointer-events disabled on flow/comment
// nodes to prevent editing, but layer nodes keep events for double-click.
const PreviewFlowNode = memo((props: NodeProps<FlowNodeType>) => (
	<div className="pointer-events-none">
		<FlowNode {...props} />
	</div>
));
PreviewFlowNode.displayName = "PreviewFlowNode";

const PreviewLayerNode = memo((props: NodeProps<LayerNodeType>) => (
	<LayerNode {...props} />
));
PreviewLayerNode.displayName = "PreviewLayerNode";

const PreviewCallFunctionNode = memo((props: NodeProps<FlowNodeType>) => (
	<div className="pointer-events-none">
		<CallFunctionNode {...props} />
	</div>
));
PreviewCallFunctionNode.displayName = "PreviewCallFunctionNode";

const PreviewLayerInnerNode = memo((props: NodeProps<ILayerInnerNode>) => (
	<div className="pointer-events-none">
		<LayerInnerNode {...props} />
	</div>
));
PreviewLayerInnerNode.displayName = "PreviewLayerInnerNode";

const PreviewCommentNode = memo((props: NodeProps<CommentNodeType>) => (
	<div className="pointer-events-none">
		<CommentNode {...props} />
	</div>
));
PreviewCommentNode.displayName = "PreviewCommentNode";

const DATA_TYPE_LABELS: Record<string, string> = {
	Boolean: "Bool",
	Byte: "Byte",
	Date: "Date",
	Execution: "Exec",
	Float: "Float",
	Generic: "Any",
	Integer: "Int",
	PathBuf: "Path",
	String: "String",
	Struct: "Struct",
};

function formatDataType(dt: string, vt?: string) {
	const base = DATA_TYPE_LABELS[dt] ?? dt;
	if (vt && vt !== "Normal") return `${base}[]`;
	return base;
}

function VariablesPanel({
	variables,
}: { variables: Record<string, IVariable> }) {
	const { t } = useTranslation("flow");
	const vars = Object.values(variables);
	if (vars.length === 0) {
		return (
			<p className="text-xs text-muted-foreground p-2">
				{t("noVariablesDefined", "No variables defined.")}
			</p>
		);
	}

	return (
		<div className="divide-y">
			{vars.map((v) => (
				<div key={v.id} className="px-2 py-1.5">
					<div className="flex items-center gap-2">
						<span className="text-xs font-medium truncate flex-1">
							{v.name}
						</span>
						<Badge
							variant="outline"
							className="text-[10px] px-1.5 py-0 shrink-0"
						>
							{formatDataType(v.data_type, v.value_type)}
						</Badge>
					</div>
					<div className="flex items-center gap-2 mt-0.5">
						{v.exposed && (
							<Badge variant="secondary" className="text-[9px] px-1 py-0">
								exposed
							</Badge>
						)}
						{v.secret && (
							<Badge variant="destructive" className="text-[9px] px-1 py-0">
								secret
							</Badge>
						)}
						{v.editable && (
							<Badge variant="secondary" className="text-[9px] px-1 py-0">
								editable
							</Badge>
						)}
						{v.description && (
							<span className="text-[10px] text-muted-foreground truncate">
								{v.description}
							</span>
						)}
					</div>
				</div>
			))}
		</div>
	);
}

function LayerIcon({ type }: { type?: ILayerType | string }) {
	const label = type === "Function" ? "fn" : type === "Macro" ? "M" : "L";
	return (
		<span className="inline-flex items-center justify-center h-5 w-5 rounded bg-muted text-[10px] font-bold shrink-0">
			{label}
		</span>
	);
}

function AssessmentSummaryStrip({
	assessment,
}: {
	assessment?: IBoardAssessment;
}) {
	const { t } = useTranslation("flow");
	if (!assessment) return null;
	return (
		<div className="flex shrink-0 items-center gap-1.5">
			<span className="text-[11px] text-muted-foreground">
				{t("countFindings", {
					defaultValue_one: "1 finding",
					defaultValue_other: "{{count}} findings",
					count: openFindings(assessment).length,
				})}
			</span>
			<GradeBadge
				grade={assessment.grade}
				title={t("qualityGovernanceGrade", "Grade {{grade}}", {
					grade: assessment.grade,
				})}
			/>
		</div>
	);
}

function SelectedNodeInspector({
	node,
	onFocusNode,
}: {
	node?: INode;
	onFocusNode: (nodeId: string) => void;
}) {
	const { t } = useTranslation("flow");
	if (!node) {
		return (
			<div className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
				<div className="flex items-start gap-2">
					<Info className="mt-0.5 h-3.5 w-3.5 shrink-0" />
					<span>{t("noNodeSelected", "No node selected.")}</span>
				</div>
			</div>
		);
	}

	return (
		<div className="space-y-3 rounded-md border bg-card/60 p-3">
			<div className="flex items-start justify-between gap-2">
				<div className="min-w-0">
					<p className="truncate text-xs font-semibold">
						{node.friendly_name || node.name}
					</p>
					<p className="truncate font-mono text-[10px] text-muted-foreground">
						{node.name}
					</p>
				</div>
				<button
					type="button"
					className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
					onClick={() => onFocusNode(node.id)}
					title={t("focusNode", "Focus node")}
				>
					<Crosshair className="h-3.5 w-3.5" />
				</button>
			</div>
			<NodeEffectChips effects={node.effects} showNone />
		</div>
	);
}

function GovernancePanel({
	board,
	assessment,
	selectedNode,
	onFocusNode,
}: {
	board: IBoard;
	assessment?: IBoardAssessment;
	selectedNode?: INode;
	onFocusNode: (nodeId: string) => void;
}) {
	const { t } = useTranslation("flow");
	const target = useMemo<IFindingNodeTarget>(
		() => ({
			nodeLabel: (nodeId) => {
				const node = board.nodes[nodeId];
				return node ? node.friendly_name || node.name : undefined;
			},
			onSelectNode: onFocusNode,
		}),
		[board.nodes, onFocusNode],
	);
	const findings = openFindings(assessment);
	const accepted = acceptedCount(assessment);
	return (
		<div className="space-y-4 p-3">
			{assessment ? (
				<div className="space-y-3 rounded-md border bg-card/60 p-3">
					<div className="flex items-center justify-between gap-3">
						<p className="text-xs font-semibold">
							{t("qualityRuleGovernance", "Governance")}
						</p>
						<GradeBadge grade={assessment.grade} />
					</div>
					<DimensionGrades assessment={assessment} />
					<ProfileChips profile={assessment.profile} />
				</div>
			) : (
				<p className="text-xs text-muted-foreground">
					{t(
						"assessmentNotAvailableForBoard",
						"No assessment is available for this board.",
					)}
				</p>
			)}

			<SelectedNodeInspector node={selectedNode} onFocusNode={onFocusNode} />

			{assessment ? (
				<div className="space-y-2">
					<h4 className="text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
						{t("assessmentFindings", "Findings")}
					</h4>
					{findings.length === 0 ? (
						<p className="text-xs text-muted-foreground">
							{t("assessmentNoOpenFindingsShort", "No open findings")}
						</p>
					) : (
						<ul className="space-y-2">
							{findings.map((finding) => (
								<li
									key={finding.fingerprint}
									className="rounded-md border px-2 py-1.5"
								>
									<AssessmentFindingItem finding={finding} target={target} />
								</li>
							))}
						</ul>
					)}
					{accepted > 0 ? (
						<p className="text-[10px] text-muted-foreground">
							{t("assessmentAcceptedCount", {
								defaultValue_one:
									"{{count}} accepted finding no longer counts toward the grade.",
								defaultValue_other:
									"{{count}} accepted findings no longer count toward the grade.",
								count: accepted,
							})}
						</p>
					) : null}
				</div>
			) : null}
		</div>
	);
}

function LayersPanel({
	layers,
	layerNodeCounts,
	onNavigate,
}: {
	layers: Record<string, ILayer>;
	layerNodeCounts: Record<string, number>;
	onNavigate: (layerId: string) => void;
}) {
	const { t } = useTranslation("flow");
	const layerList = Object.values(layers);
	if (layerList.length === 0) {
		return (
			<p className="text-xs text-muted-foreground p-2">
				{t("noLayersDefined", "No layers defined.")}
			</p>
		);
	}

	// Group by type
	const functions = layerList.filter((l) => l.type === "Function");
	const macros = layerList.filter((l) => l.type === "Macro");
	const collapsed = layerList.filter(
		(l) => l.type !== "Function" && l.type !== "Macro",
	);

	const renderGroup = (title: string, items: ILayer[]) => {
		if (items.length === 0) return null;
		return (
			<div className="space-y-1">
				<h4 className="text-[10px] font-semibold text-muted-foreground uppercase tracking-wider px-2 pt-2">{`${title} (${items.length})`}</h4>
				{items.map((layer) => (
					<button
						key={layer.id}
						type="button"
						className="flex items-center gap-2 w-full px-2 py-1.5 text-left hover:bg-muted/50 rounded-sm transition-colors"
						onClick={() => onNavigate(layer.id)}
					>
						<LayerIcon type={layer.type} />
						<span className="text-xs font-medium truncate flex-1">
							{layer.name || layer.id}
						</span>
						<span className="text-[10px] text-muted-foreground">
							{Math.max(
								Object.keys(layer.nodes).length,
								layerNodeCounts[layer.id] ?? 0,
							)}{" "}
							nodes
						</span>
						<ChevronRight className="h-3 w-3 text-muted-foreground shrink-0" />
					</button>
				))}
			</div>
		);
	};

	return (
		<div className="space-y-1">
			{renderGroup("Functions", functions)}
			{renderGroup("Macros", macros)}
			{renderGroup("Layers", collapsed)}
		</div>
	);
}

function SidebarSection({
	icon: Icon,
	title,
	count,
	children,
}: {
	icon: LucideIcon;
	title: string;
	count: number;
	children: React.ReactNode;
}) {
	const { t } = useTranslation("flow");
	return (
		<div>
			<div className="flex items-center gap-1.5 px-2 py-1.5 text-xs font-medium text-muted-foreground">
				<Icon className="h-3.5 w-3.5" />
				{`${title} (${count})`}
			</div>
			<Separator />
			{children}
		</div>
	);
}

function BoardPreviewInner({
	board,
	assessment,
}: {
	board: IBoard;
	assessment?: IBoardAssessment;
}) {
	const { t } = useTranslation("flow");
	const { resolvedTheme } = useTheme();
	const instanceRef = useRef<ReactFlowInstance | null>(null);
	const boardRef = useRef<IBoard | undefined>(board);
	boardRef.current = board;
	const pendingFocusNodeIdRef = useRef<string | undefined>(undefined);
	const [currentLayer, setCurrentLayer] = useState<string | undefined>();
	const [layerPath, setLayerPath] = useState<string | undefined>();
	const [selectedNodeId, setSelectedNodeId] = useState<string | undefined>();

	const colorMode = useMemo(
		() => (resolvedTheme === "dark" ? "dark" : "light"),
		[resolvedTheme],
	);

	const allNodes = useMemo(() => Object.values(board.nodes), [board.nodes]);
	const visibleNodes = useMemo(
		() =>
			allNodes.filter((node) => normalizedLayerId(node.layer) === currentLayer),
		[allNodes, currentLayer],
	);
	const selectedNode = selectedNodeId ? board.nodes[selectedNodeId] : undefined;
	const selectedNodeSet = useMemo(
		() => new Set(selectedNodeId ? [selectedNodeId] : []),
		[selectedNodeId],
	);
	const layerNodeCounts = useMemo(() => {
		const counts: Record<string, number> = {};
		for (const node of allNodes) {
			const layerId = normalizedLayerId(node.layer);
			if (!layerId || node.name === "reroute") continue;
			counts[layerId] = (counts[layerId] ?? 0) + 1;
		}
		return counts;
	}, [allNodes]);
	const nodeTypes = useMemo(
		() => ({
			flowNode: PreviewFlowNode,
			commentNode: PreviewCommentNode,
			layerNode: PreviewLayerNode,
			layerInnerNode: PreviewLayerInnerNode,
			callFunctionNode: PreviewCallFunctionNode,
			node: PreviewFlowNode,
		}),
		[],
	);

	const pushLayer = useCallback(
		(layer: ILayer) => {
			setSelectedNodeId(undefined);
			setCurrentLayer(layer.id);

			// Resolved from the layer's own ancestry: a function body is opened from wherever
			// its Call Function node sits, which is rarely the layer currently on screen.
			const chain = resolveLayerChain(board.layers, layer.id);
			if (chain.length > 0) {
				setLayerPath(chain.join("/"));
				return;
			}
			setLayerPath((prev) => (prev ? `${prev}/${layer.id}` : layer.id));
		},
		[board.layers],
	);

	const handleBreadcrumbNav = useCallback((path?: string) => {
		setSelectedNodeId(undefined);
		if (!path) {
			setCurrentLayer(undefined);
			setLayerPath(undefined);
		} else {
			const segments = path.split("/");
			setCurrentLayer(segments[segments.length - 1]);
			setLayerPath(path);
		}
	}, []);

	const focusRenderedNode = useCallback((nodeId: string, attempt = 0) => {
		const instance = instanceRef.current;
		if (!instance) return;

		if (instance.getNodes().some((node) => node.id === nodeId)) {
			pendingFocusNodeIdRef.current = undefined;
			instance.fitView({
				nodes: [{ id: nodeId }],
				padding: 0.45,
				duration: 450,
				maxZoom: 1.2,
			});
			return;
		}

		if (attempt >= 12) {
			pendingFocusNodeIdRef.current = undefined;
			return;
		}

		requestAnimationFrame(() => focusRenderedNode(nodeId, attempt + 1));
	}, []);

	const focusNode = useCallback(
		(nodeId: string) => {
			const node = board.nodes[nodeId];
			if (!node) return;

			setSelectedNodeId(nodeId);
			pendingFocusNodeIdRef.current = nodeId;

			const chain = resolveLayerChain(
				board.layers,
				normalizedLayerId(node.layer),
			);

			if (chain.length > 0) {
				setCurrentLayer(chain[chain.length - 1]);
				setLayerPath(chain.join("/"));
			} else {
				setCurrentLayer(undefined);
				setLayerPath(undefined);
			}

			requestAnimationFrame(() => focusRenderedNode(nodeId));
		},
		[board.layers, board.nodes, focusRenderedNode],
	);

	const navigateToLayer = useCallback(
		(layerId: string) => {
			setSelectedNodeId(undefined);
			const chain = resolveLayerChain(board.layers, layerId);
			setLayerPath(chain.length > 0 ? chain.join("/") : layerId);
			setCurrentLayer(layerId);
		},
		[board.layers],
	);

	const { boardNodes, edges } = useMemo(() => {
		const parsed = parseBoard(
			board,
			"",
			async () => {},
			pushLayer,
			async () => {},
			async () => {},
			selectedNodeSet,
			undefined,
			undefined,
			undefined,
			currentLayer,
			boardRef,
		);
		return { boardNodes: parsed.nodes, edges: parsed.edges };
	}, [board, currentLayer, pushLayer, selectedNodeSet]);

	const handleInit = useCallback((instance: ReactFlowInstance) => {
		instanceRef.current = instance;
		instance.fitView({ padding: 0.3 });
	}, []);

	const onNodeClick = useCallback(
		(_event: React.MouseEvent, node: ReactFlowNode) => {
			const nodeData = node.data as { node?: INode };
			const nodeId = nodeData.node?.id;
			if (nodeId) setSelectedNodeId(nodeId);
		},
		[],
	);

	const onNodeDoubleClick = useCallback(
		(_event: React.MouseEvent, node: ReactFlowNode) => {
			if (node?.type === "layerNode") {
				const layerData = node.data as { layer?: ILayer };
				if (layerData.layer) pushLayer(layerData.layer);
			}
		},
		[pushLayer],
	);

	// Re-fit on layer change
	// biome-ignore lint/correctness/useExhaustiveDependencies: need to re-fit when layer changes
	useEffect(() => {
		const timer = setTimeout(() => {
			const pendingNodeId = pendingFocusNodeIdRef.current;
			if (pendingNodeId) {
				focusRenderedNode(pendingNodeId);
				return;
			}
			instanceRef.current?.fitView({ padding: 0.25 });
		}, 100);
		return () => clearTimeout(timer);
	}, [currentLayer, focusRenderedNode]);

	// Current variables: board-level or layer-level
	const currentVariables = useMemo(() => {
		if (currentLayer && board.layers[currentLayer]) {
			return board.layers[currentLayer].variables;
		}
		return board.variables;
	}, [board, currentLayer]);

	const currentTitle = currentLayer
		? board.layers[currentLayer]?.name ||
			board.layers[currentLayer]?.id ||
			currentLayer
		: board.name || "Untitled board";
	const currentNodeCount = visibleNodes.filter(
		(node) => node.name !== "reroute",
	).length;

	return (
		<div className="flex h-full min-h-0 w-full overflow-hidden bg-background">
			{/* Main flow view */}
			<div className="flex min-w-0 flex-1 flex-col">
				<div className="shrink-0 border-b bg-background/95 px-3 py-2">
					<div className="flex items-start justify-between gap-3">
						<div className="min-w-0">
							<p className="truncate text-sm font-semibold">{currentTitle}</p>
							<p className="mt-0.5 text-xs text-muted-foreground">
								{currentLayer
									? t("countNodesInLayer", {
											defaultValue_one: "{{count}} Node in Layer",
											defaultValue_other: "{{count}} Nodes in Layer",
											count: currentNodeCount,
										})
									: t("countNodes", {
											defaultValue_one: "{{count}} Node",
											defaultValue_other: "{{count}} Nodes",
											count: Object.keys(board.nodes).length,
										})}
								{" · "}
								{t("countLayers", {
									defaultValue_one: "{{count}} Layer",
									defaultValue_other: "{{count}} Layers",
									count: Object.keys(board.layers).length,
								})}
								{" · "}
								{t("countVariables", {
									defaultValue_one: "{{count}} variable",
									defaultValue_other: "{{count}} variables",
									count: Object.keys(currentVariables).length,
								})}
							</p>
						</div>
						<AssessmentSummaryStrip assessment={assessment} />
					</div>
					<div className="mt-2">
						<FlowBreadCrumb
							currentPath={layerPath}
							layers={board.layers}
							onAdjustPath={handleBreadcrumbNav}
						/>
					</div>
				</div>

				{/* ReactFlow */}
				<div className="min-h-0 flex-1">
					<ReactFlow
						suppressHydrationWarning
						className="w-full h-full"
						colorMode={colorMode}
						elementsSelectable
						nodesDraggable={false}
						nodesConnectable={false}
						panOnDrag
						zoomOnScroll
						zoomOnPinch
						zoomOnDoubleClick={false}
						nodes={boardNodes}
						nodeTypes={nodeTypes}
						edges={edges}
						onInit={handleInit}
						onNodeClick={onNodeClick}
						onNodeDoubleClick={onNodeDoubleClick}
						fitView
						fitViewOptions={{ padding: 0.25 }}
						proOptions={{ hideAttribution: true }}
					>
						<Background
							variant={
								currentLayer ? BackgroundVariant.Lines : BackgroundVariant.Dots
							}
							color={
								currentLayer
									? "color-mix(in oklch, var(--foreground) 5%, transparent)"
									: "color-mix(in oklch, var(--foreground) 20%, transparent)"
							}
							bgColor="color-mix(in oklch, var(--background) 80%, transparent)"
							gap={12}
							size={1}
						/>
					</ReactFlow>
				</div>
			</div>

			{/* Sidebar */}
			<div className="flex w-80 shrink-0 flex-col border-l bg-background xl:w-96">
				<Tabs defaultValue="layers" className="flex flex-col h-full">
					<TabsList className="grid w-full grid-cols-3 shrink-0 rounded-none border-b">
						<TabsTrigger value="layers" className="text-xs">
							<Layers className="h-3 w-3 mr-1" />
							{t("layers", "Layers")}
						</TabsTrigger>
						<TabsTrigger value="governance" className="text-xs">
							<ShieldIcon className="h-3 w-3 mr-1" />
							{t("qualityRuleGovernance", "Governance")}
						</TabsTrigger>
						<TabsTrigger value="variables" className="text-xs">
							<Variable className="h-3 w-3 mr-1" />
							{t("variables", "Variables")}
						</TabsTrigger>
					</TabsList>
					<ScrollArea className="min-h-0 flex-1">
						<TabsContent value="layers" className="mt-0">
							<LayersPanel
								layers={board.layers}
								layerNodeCounts={layerNodeCounts}
								onNavigate={navigateToLayer}
							/>
						</TabsContent>
						<TabsContent value="governance" className="mt-0">
							<GovernancePanel
								board={board}
								assessment={assessment}
								selectedNode={selectedNode}
								onFocusNode={focusNode}
							/>
						</TabsContent>
						<TabsContent value="variables" className="mt-0">
							<SidebarSection
								icon={Variable}
								title="Variables"
								count={Object.keys(currentVariables).length}
							>
								<VariablesPanel variables={currentVariables} />
							</SidebarSection>
						</TabsContent>
					</ScrollArea>
				</Tabs>
			</div>
		</div>
	);
}

export interface AdminBoardPreviewProps {
	board: IBoard;
	assessment?: IBoardAssessment;
}

export function AdminBoardPreview({
	board,
	assessment,
}: AdminBoardPreviewProps) {
	const { t } = useTranslation("flow");
	// The caller hands over the raw admin response body; anything but a board reads as empty.
	const wellFormed = isRecord(board.nodes) && isRecord(board.layers);
	const hasNodes = wellFormed && Object.keys(board.nodes).length > 0;

	if (!wellFormed || (!hasNodes && Object.keys(board.layers).length === 0)) {
		return (
			<div className="flex items-center justify-center h-full">
				<p className="text-sm text-muted-foreground">
					{t("thisBoardIsEmpty", "This board is empty.")}
				</p>
			</div>
		);
	}

	return (
		<LegacyBoardRuntimeScope>
			<ReactFlowProvider>
				<BoardPreviewInner board={board} assessment={assessment} />
			</ReactFlowProvider>
		</LegacyBoardRuntimeScope>
	);
}
