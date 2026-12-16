import { defineWidget } from "@flow-like/widget-sdk";

export default defineWidget({
	id: "live-orders",
	name: "Live orders",
	description:
		'Tracks the last 50 orders from workflows on the orders channel. Publish an update such as {"orderId":"A-1042","amount":64.5,"status":"paid"}. Amounts are in USD. Use paid, pending or refunded.',
	capabilities: { realtime: true },
	sizing: { defaultHeight: 420, resizable: true },
});
