"use client";
import { useReactFlow } from "./board-runtime";

import { useTranslation } from "@flow-like/locales";
import type { Node, NodeProps } from "@xyflow/react";
import { ZapIcon } from "lucide-react";
import {
	type RefObject,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import {
	type IBoard,
	type ILayer,
	IPinType,
} from "../../lib/schema/flow/board";
import { CommentDialog } from "./comment-dialog";
import { FlowPin } from "./flow-pin";
import { PIN_LABEL_CAP_SOLO } from "./flow-pin/pin-label-caps";
import type { FlowSelectorDataRef } from "./flow-selector-data";
import { LayerEditMenu } from "./layer-editing-menu";
import { InnerLayerNodeType } from "./layer-inner-node-type";
import { NameDialog } from "./name-dialog";

export { InnerLayerNodeType };

export type ILayerInnerNode = Node<
	{
		layer: ILayer;
		type: InnerLayerNodeType;
		boardId: string;
		hash: string;
		appId: string;
		boardRef?: RefObject<IBoard | undefined>;
		boardDataVersion?: string;
		version?: [number, number, number];
		selectorDataRef?: FlowSelectorDataRef;
		selectorDataVersion?: number;
		pushLayer(layer: ILayer): Promise<void>;
		onLayerUpdate(layer: ILayer): Promise<void>;
		onLayerRemove(layer: ILayer, preserve_nodes: boolean): Promise<void>;
	},
	"layerInnerNode"
>;

export function LayerInnerNode(props: NodeProps<ILayerInnerNode>) {
	const { t } = useTranslation("flow");
	const divRef = useRef<HTMLDivElement>(null);
	const { getNodes } = useReactFlow();
	const [comment, setComment] = useState<string | undefined>();
	const [name, setName] = useState<string | undefined>();
	const [editing, setEditing] = useState(false);
	const readOnly = props.data.version !== undefined;
	useEffect(() => {
		if (!readOnly) return;
		setComment(undefined);
		setName(undefined);
		setEditing(false);
	}, [readOnly]);

	useEffect(() => {
		const height = Math.max(
			Object.values(props.data.layer.pins).filter(
				(pin) => pin.pin_type === IPinType.Input,
			).length,
			Object.values(props.data.layer.pins).filter(
				(pin) => pin.pin_type === IPinType.Output,
			).length,
		);

		if (divRef.current) {
			divRef.current.style.height = `calc(${height * 15}px + 1.25rem + 0.5rem)`;
			divRef.current.style.minHeight = `calc(15px + 1.25rem + 0.5rem)`;
		}
	}, [props.data.hash, props.data.layer.pins]);

	const saveComment = useCallback(async () => {
		if (readOnly) return;
		const node = getNodes().find((n) => n.id === props.id);
		if (!node) return;
		const layer = node.data.layer as ILayer;
		props.data.onLayerUpdate({ ...layer, comment: comment ?? "" });
		setComment(undefined);
	}, [props.id, props.data.onLayerUpdate, getNodes, comment, readOnly]);

	const saveName = useCallback(async () => {
		if (readOnly) return;
		const node = getNodes().find((n) => n.id === props.id);
		if (!node) return;
		const layer = node.data.layer as ILayer;
		props.data.onLayerUpdate({ ...layer, name: name ?? "Collapsed" });
		setName(undefined);
	}, [props.id, props.data.onLayerUpdate, getNodes, name, readOnly]);

	return (
		<>
			{!readOnly && typeof comment === "string" && (
				<CommentDialog
					onOpenChange={(open) => {
						if (!open) {
							saveComment();
						}
					}}
					comment={comment}
					open={typeof comment === "string"}
					onUpsert={(comment) => setComment(comment)}
				/>
			)}
			{!readOnly && typeof name === "string" && (
				<NameDialog
					onOpenChange={(open) => {
						if (!open) {
							saveName();
						}
					}}
					name={name}
					open={typeof name === "string"}
					onUpsert={(name) => setName(name)}
				/>
			)}
			<div
				ref={divRef}
				key={`${props.data.hash}__node`}
				className={`p-1 flex flex-col justify-center items-center react-flow__node-default selectable focus:ring-2 relative bg-card! border-border! rounded-md! group ${props.selected && "border-primary! border-2"}`}
			>
				{props.data.layer.comment && props.data.layer.comment !== "" && (
					<div className="absolute top-0 translate-y-[calc(-100%-0.5rem)] left-3 right-3 mb-2 text-center bg-foreground/70 text-background p-1 rounded-md">
						<small className="font-normal text-extra-small leading-extra-small">
							{props.data.layer.comment}
						</small>
						<div
							className="
                                            absolute
                                            -bottom-1
                                            left-1/2
                                            transform -translate-x-1/2
                                            w-0 h-0
                                            border-l-4 border-l-transparent
                                            border-r-4 border-r-transparent
                                            border-t-4 border-t-foreground/70
                                        "
						/>
					</div>
				)}
				<div className="header absolute top-0 left-0 right-0 h-4 gap-1 flex flex-row items-center border-b p-1 justify-start rounded-t-md bg-accent! text-accent-foreground!">
					<ZapIcon className="w-2 h-2" />
					<small className="font-medium leading-none">
						{`"${props.data.layer.name}"`}{" "}
						{props.data.type === InnerLayerNodeType.INPUT ? "Start" : "Return"}
					</small>
				</div>
				{Object.values(props.data.layer.pins)
					.filter(
						(pin) =>
							pin.pin_type === IPinType.Output &&
							props.data.type === InnerLayerNodeType.INPUT,
					)
					.toSorted((a, b) => a.index - b.index)
					.map((pin) => (
						<FlowPin
							appId={props.data.appId}
							node={props.data.layer}
							boardId={props.data.boardId}
							boardRef={props.data.boardRef}
							boardDataVersion={props.data.boardDataVersion}
							version={props.data.version}
							pin={pin}
							key={pin.id}
							skipOffset={true}
							labelMaxWidth={PIN_LABEL_CAP_SOLO}
							onPinRemove={async () => {}}
							selectorDataRef={props.data.selectorDataRef}
							selectorDataVersion={props.data.selectorDataVersion}
						/>
					))}
				{Object.values(props.data.layer.pins)
					.filter(
						(pin) =>
							pin.pin_type === IPinType.Input &&
							props.data.type === InnerLayerNodeType.RETURN,
					)
					.toSorted((a, b) => a.index - b.index)
					.map((pin) => (
						<FlowPin
							appId={props.data.appId}
							node={props.data.layer}
							boardId={props.data.boardId}
							boardRef={props.data.boardRef}
							boardDataVersion={props.data.boardDataVersion}
							version={props.data.version}
							pin={pin}
							key={pin.id}
							skipOffset={true}
							labelMaxWidth={PIN_LABEL_CAP_SOLO}
							onPinRemove={async () => {}}
							selectorDataRef={props.data.selectorDataRef}
							selectorDataVersion={props.data.selectorDataVersion}
						/>
					))}
			</div>

			{!readOnly && (
				<LayerEditMenu
					appId={props.data.appId}
					open={editing}
					layer={props.data.layer}
					boardRef={props.data.boardRef}
					onOpenChange={setEditing}
					onApply={async (updated) => {
						if (readOnly) return;
						const newLayer = {
							...props.data.layer,
							pins: updated.pins,
							cache: (updated as ILayer).cache,
						};
						try {
							await props.data.onLayerUpdate(newLayer);
						} catch (error) {
							console.error(error);
							toast.error("Failed to update layer");
						}
						setEditing(false);
					}}
				/>
			)}
		</>
	);
}
