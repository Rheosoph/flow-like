import type { WidgetBridge } from "@flow-like/widget-sdk";

export function element<T extends Element = HTMLElement>(selector: string): T {
	const node = document.querySelector<T>(selector);
	if (!node) throw new Error(`The widget is missing ${selector}`);
	return node;
}

// Only start a session once the handshake and consent are complete. A replaced
// grant can arrive while a previous join is still waiting for the host.
export function connect<T extends { close(): void }>(
	bridge: WidgetBridge,
	capability: "realtime" | "realtimePeers",
	open: (closed: () => void) => Promise<T>,
	update: (session?: T) => void,
) {
	const status = element<HTMLElement>("#status");
	const retry = element<HTMLButtonElement>("#retry");
	let current: T | undefined;
	let generation = 0;
	function reset() {
		generation++;
		current?.close();
		current = undefined;
		status.classList.remove("live");
		retry.hidden = true;
		update();
	}
	function start() {
		reset();
		const caps = bridge.$capabilities.get();
		if (bridge.$mode.get() === "connecting") return;
		if (caps.preview || !caps[capability]) {
			status.textContent =
				capability === "realtime" ? "No live access" : "Local drawing";
			return;
		}
		status.textContent = "Connecting…";
		const ticket = generation;
		function disconnected() {
			if (generation !== ticket) return;
			reset();
			status.textContent = "Disconnected";
			retry.hidden = false;
		}
		void open(disconnected).then((session) => {
			if (generation !== ticket) return session.close();
			current = session;
			status.classList.add("live");
			status.textContent = "Live";
			update(session);
		}, disconnected);
	}
	const stopMode = bridge.$mode.listen(start);
	const stopAccess = bridge.$capabilities.listen(() => {
		if (bridge.$mode.get() === "hosted") start();
	});
	retry.onclick = start;
	window.addEventListener(
		"pagehide",
		() => {
			stopMode();
			stopAccess();
			reset();
			bridge.dispose();
		},
		{ once: true },
	);
	start();
}
