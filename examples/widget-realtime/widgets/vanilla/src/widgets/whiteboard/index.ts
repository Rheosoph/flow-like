import {
	type WidgetRoom,
	type WidgetRoomEvent,
	mountFlowWidget,
} from "@flow-like/widget-sdk";
import { connect, element } from "../../session";
import widget from "./widget.config";

type Point = [number, number];
type Layer = Point[][];
const colors = ["#3754c6", "#b5336c", "#087864", "#b55316", "#733fbe"];
const color = (id: string) =>
	colors[Number.parseInt(id.slice(0, 6), 16) % colors.length];
const bridge = mountFlowWidget(widget);
const board = element<SVGSVGElement>("svg");
const layers = element("#layers");
const cursors = element("#cursors");
const undo = element<HTMLButtonElement>("#undo");
const clear = element<HTMLButtonElement>("#clear");
const notice = element<HTMLElement>("#notice");
const others = new Map<string, Layer>();
const positions = new Map<string, Point>();
let room: WidgetRoom | undefined;
let mine: Layer = [];
let drawing: Point[] | undefined;
let lastCursor = 0;

function isPoint(p: unknown): p is Point {
	return (
		Array.isArray(p) &&
		p.length === 2 &&
		p.every(Number.isInteger) &&
		p[0] >= 0 &&
		p[0] <= 1000 &&
		p[1] >= 0 &&
		p[1] <= 500
	);
}
function isLayer(value: unknown): value is Layer {
	return (
		Array.isArray(value) &&
		value.length <= 10 &&
		value.every(
			(line) =>
				Array.isArray(line) && line.length <= 100 && line.every(isPoint),
		)
	);
}

function showCursors() {
	cursors.replaceChildren();
	for (const [id, [x, y]] of positions) {
		const marker = document.createElementNS(
			"http://www.w3.org/2000/svg",
			"path",
		);
		marker.setAttribute("d", "M0,0 L7,28 L13,17 L25,14 Z");
		marker.setAttribute("fill", color(id));
		marker.setAttribute("stroke", "white");
		marker.setAttribute("transform", `translate(${x} ${y})`);
		cursors.append(marker);
	}
}

function render() {
	const ownId = room?.peerId ?? "000000";
	element<HTMLElement>("#ink").style.background = color(ownId);
	element("#people").textContent = others.size
		? `You and ${others.size} more`
		: "Only you";
	clear.disabled = undo.disabled = !mine.length;
	layers.replaceChildren();
	const all = new Map(others);
	all.set(ownId, drawing ? [...mine, drawing] : mine);
	for (const id of [...all.keys()].sort()) {
		for (const line of all.get(id) ?? []) {
			const stroke = document.createElementNS(
				"http://www.w3.org/2000/svg",
				"polyline",
			);
			stroke.setAttribute("points", line.join(" "));
			stroke.setAttribute("stroke", color(id));
			layers.append(stroke);
		}
	}
}

// A bounded snapshot on each edit also initializes new peers. Each sender
// owns one layer, so clearing a drawing never erases someone else's work.
function share(peerId?: string) {
	render();
	if (!room) return;
	const sent = peerId ? room.send(peerId, mine) : room.broadcast(mine);
	void sent.catch(() => {
		notice.textContent =
			"Some viewers missed this edit. Draw again to share the latest strokes.";
	});
}

function receive(event: WidgetRoomEvent) {
	if (event.type === "closed") return;
	const id = event.peerId;
	if (event.type === "joined") {
		others.set(id, []);
		share(id);
	} else if (event.type === "left") {
		others.delete(id);
		positions.delete(id);
		showCursors();
		render();
	} else if (event.type === "message" && isLayer(event.data)) {
		others.set(id, event.data);
		render();
	} else if (event.type === "presence") {
		if (isPoint(event.data)) positions.set(id, event.data);
		else positions.delete(id);
		showCursors();
	}
}

function point(event: PointerEvent): Point {
	const rect = board.getBoundingClientRect();
	const axis = (value: number, max: number) =>
		Math.round(max * Math.min(1, Math.max(0, value)));
	return [
		axis((event.clientX - rect.left) / rect.width, 1000),
		axis((event.clientY - rect.top) / rect.height, 500),
	];
}
board.onpointerdown = (event) => {
	if (!event.isPrimary || event.button !== 0) return;
	board.setPointerCapture(event.pointerId);
	drawing = [point(event)];
};
board.onpointermove = (event) => {
	if (!event.isPrimary) return;
	const p = point(event);
	if (drawing) {
		drawing.push(p);
		if (drawing.length >= 100) drawing = drawing.filter((_, i) => i % 2 === 0);
		render();
	}
	if (room && event.timeStamp > lastCursor + 70) {
		lastCursor = event.timeStamp;
		void room.setPresence(p).catch(() => {});
	}
};
board.onpointerup = (event) => {
	if (!event.isPrimary || !drawing) return;
	drawing.push(point(event));
	mine = [...mine.slice(-9), drawing];
	drawing = undefined;
	share();
};
board.onpointercancel = () => {
	drawing = undefined;
	render();
};
board.onpointerleave = () => void room?.setPresence(null).catch(() => {});
undo.onclick = () => {
	mine.pop();
	share();
};
clear.onclick = () => {
	mine = [];
	share();
};

connect(
	bridge,
	"realtimePeers",
	(closed) =>
		bridge.realtime.join("whiteboard", (event) => {
			if (event.type === "closed") closed();
			else receive(event);
		}),
	(session) => {
		room = session;
		others.clear();
		positions.clear();
		if (room) mine = [];
		drawing = undefined;
		notice.textContent = room
			? "Your last ten strokes stay visible until you leave. Lift your pointer to share."
			: "Draw locally. Joining a room starts a fresh board.";
		showCursors();
		render();
	},
);
