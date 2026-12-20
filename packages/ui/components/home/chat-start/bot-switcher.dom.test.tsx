import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BotSwitcher } from "./bot-switcher";
import type { StartBot } from "./use-start-bots";

vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({
		t: (_key: string, fallback: string) =>
			typeof fallback === "string" ? fallback : _key,
	}),
}));
vi.mock("next/link", () => ({
	default: ({
		href,
		children,
		...rest
	}: { href: string; children: React.ReactNode }) => (
		<a href={href} {...rest}>
			{children}
		</a>
	),
}));
vi.mock("next/dynamic", () => ({ default: () => () => null }));
vi.mock("../../../hooks/use-pins", () => ({
	usePinnedBots: () => ({ isPinned: () => false }),
	useSetBotPinned: () => ({ mutate: () => {}, isPending: false }),
}));
vi.mock("../../../lib/guide/guide-events", () => ({
	emitGuideEvent: () => {},
}));
vi.mock("../../bots-tab/crew-data", () => ({
	useCrewAccount: () => ({ mode: "user" }),
}));
vi.mock("../../bots-tab/dock-selection", () => ({ BOTS_ROUTE: "/bots" }));
vi.mock("../../bots/bot-avatar", () => ({ BotAvatar: () => null }));

const bot = (key: string, name: string) =>
	({ member: { key, name }, chatId: key, pinKey: key }) as unknown as StartBot;
const BOTS = [bot("cloudy", "Cloudy"), bot("ada", "Ada")];

let root: Root;
let container: HTMLDivElement;
let composer: HTMLTextAreaElement;
const onSelect = vi.fn();

function keepComposer(node: HTMLTextAreaElement | null) {
	if (node) composer = node;
}

async function render() {
	await act(async () =>
		root.render(
			<>
				<BotSwitcher
					bots={BOTS}
					selected={BOTS[0]}
					onSelect={onSelect}
					onBotPicked={() => composer.focus()}
				/>
				<textarea ref={keepComposer} />
			</>,
		),
	);
}

const trigger = () =>
	container.querySelector<HTMLButtonElement>('[data-guide="bot-switcher"]');
const list = () => document.querySelector('[data-slot="popover-content"]');
const row = (name: string) =>
	Array.from(
		document.querySelectorAll<HTMLButtonElement>(
			'[data-slot="popover-content"] li > button',
		),
	).find((button) => button.textContent?.startsWith(name));

async function settle() {
	await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
}

async function openList() {
	trigger()?.focus();
	await act(async () => trigger()?.click());
	await settle();
}

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	onSelect.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("BotSwitcher", () => {
	it("puts the cursor in the composer after a bot pick", async () => {
		await render();
		await openList();
		expect(list()).not.toBeNull();

		await act(async () => row("Ada")?.click());
		await settle();
		expect(onSelect).toHaveBeenCalledWith("ada");
		expect(list()).toBeNull();
		expect(document.activeElement).toBe(composer);
	});

	it("returns focus to the trigger when closed without a pick", async () => {
		await render();
		await openList();

		await act(async () => {
			document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
		});
		await settle();
		expect(list()).toBeNull();
		expect(document.activeElement).toBe(trigger());
	});
});
