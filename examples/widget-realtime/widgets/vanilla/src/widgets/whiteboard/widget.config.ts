import { defineWidget } from "@flow-like/widget-sdk";

export default defineWidget({
	id: "whiteboard",
	name: "Shared whiteboard",
	description:
		"Draw with other viewers in the whiteboard room. Each person shares a live cursor and their ten most recent strokes until they leave.",
	capabilities: { realtimePeers: true },
	sizing: { defaultHeight: 440, resizable: true },
});
