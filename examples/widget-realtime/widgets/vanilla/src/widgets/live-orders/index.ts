import {
	type WidgetChannelEvent,
	mountFlowWidget,
} from "@flow-like/widget-sdk";
import { connect, element } from "../../session";
import widget from "./widget.config";

type Order = {
	orderId: string;
	amount: number;
	status: "pending" | "paid" | "refunded";
};
const bridge = mountFlowWidget(widget);
const orders = new Map<string, Order & { timestamp: number }>();
const money = new Intl.NumberFormat("en-US", {
	style: "currency",
	currency: "USD",
});
const clock = new Intl.DateTimeFormat(undefined, {
	hour: "numeric",
	minute: "2-digit",
});
const body = element<HTMLTableSectionElement>("tbody");
const note = element<HTMLElement>("#note");
const empty = element<HTMLElement>("#empty");
const sample = element<HTMLButtonElement>("#sample");

function validOrder(value: unknown): value is Order {
	if (!value || typeof value !== "object") return false;
	const { orderId, amount, status } = value as Partial<Order>;
	return (
		typeof orderId === "string" &&
		orderId.trim().length > 0 &&
		orderId.length <= 40 &&
		typeof amount === "number" &&
		amount >= 0 &&
		amount <= 1_000_000 &&
		(status === "paid" || status === "pending" || status === "refunded")
	);
}

function render() {
	const recent = [...orders.values()].reverse();
	const cents = recent.reduce(
		(sum, order) =>
			order.status === "paid" ? sum + Math.round(order.amount * 100) : sum,
		0,
	);
	element("#paid").textContent = money.format(cents / 100);
	element("#count").textContent = String(orders.size);
	empty.hidden = orders.size > 0;
	body.replaceChildren();
	for (const order of recent.slice(0, 5)) {
		const row = body.insertRow();
		row.insertCell().textContent = order.orderId;
		const state = row.insertCell();
		state.dataset.state = order.status;
		state.textContent = order.status;
		row.insertCell().textContent = clock.format(order.timestamp);
		row.insertCell().textContent = money.format(order.amount);
	}
}

function upsert(data: Order, timestamp: number) {
	// A repeated order ID updates its status without counting a second sale.
	orders.delete(data.orderId);
	orders.set(data.orderId, { ...data, timestamp });
	const oldest = orders.keys().next().value;
	if (orders.size > 50 && oldest) orders.delete(oldest);
	render();
}

function receive(event: WidgetChannelEvent) {
	if (event.type === "reset") {
		orders.clear();
		note.textContent =
			"Some updates expired. Totals restart with the next order.";
		render();
	} else if (
		event.type === "message" &&
		event.sender.type === "workflow" &&
		validOrder(event.data)
	) {
		upsert(event.data, event.timestamp);
	}
}

sample.onclick = () => {
	sample.hidden = true;
	note.textContent = "Sample orders · Local preview";
	upsert(
		{ orderId: "A-1040", amount: 85, status: "refunded" },
		Date.now() - 150_000,
	);
	upsert(
		{ orderId: "A-1041", amount: 32.75, status: "pending" },
		Date.now() - 60_000,
	);
	upsert({ orderId: "A-1042", amount: 64.5, status: "paid" }, Date.now());
};

connect(
	bridge,
	"realtime",
	(closed) =>
		bridge.realtime.subscribe("orders", (event) => {
			if (event.type === "closed") closed();
			else receive(event);
		}),
	(session) => {
		if (!session) orders.clear();
		empty.textContent = session
			? "Waiting for a workflow to publish an order."
			: "Open this widget in an app with access to the orders channel.";
		note.textContent = "Totals cover up to 50 recent orders.";
		sample.hidden = !!session || bridge.$mode.get() !== "standalone";
		render();
	},
);
