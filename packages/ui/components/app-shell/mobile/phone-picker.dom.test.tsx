import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StartBot } from "../../home/chat-start/use-start-bots";
import { PhonePicker } from "./phone-picker";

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
vi.mock("../../bots-tab/dock-selection", () => ({ BOTS_ROUTE: "/bots" }));
vi.mock("../../home/chat-start/bot-switcher", () => ({
	BotPinToggle: () => null,
}));
vi.mock("../shell-bot-face", () => ({ ShellBotFace: () => null }));
vi.mock("../../models", () => ({
	ModelCatalogDialog: () => null,
	chatBotTakesModelChoice: () => false,
	useCatalogModelCount: () => null,
	useModelModeHints: () => ({}),
	useChatModelModes: () => ({
		label: "Auto",
		options: [],
		choice: { kind: "mode", mode: "auto" },
		selectMode: () => {},
		selectModel: () => {},
		selectedModelId: null,
	}),
}));

const bot = (key: string, name: string) =>
	({ member: { key, name }, chatId: key, pinKey: key }) as unknown as StartBot;
const BOTS = [bot("cloudy", "Cloudy"), bot("ada", "Ada")];

let root: Root;
let container: HTMLDivElement;
let composer: HTMLTextAreaElement;
const onPickBot = vi.fn();

function keepComposer(node: HTMLTextAreaElement | null) {
	if (node) composer = node;
}

async function render() {
	await act(async () =>
		root.render(
			<>
				<PhonePicker
					bots={BOTS}
					selected={BOTS[0]}
					onPickBot={onPickBot}
					onBotPicked={() => composer.focus()}
				/>
				<textarea ref={keepComposer} />
			</>,
		),
	);
}

const trigger = () =>
	container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]');
const sheet = () => document.querySelector('[role="dialog"]');
const row = (name: string) =>
	Array.from(
		document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
	).find((button) => button.textContent?.startsWith(name));

async function settle() {
	await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
}

async function openSheet() {
	trigger()?.focus();
	await act(async () => trigger()?.click());
	await settle();
}

beforeEach(() => {
	Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
	onPickBot.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("PhonePicker", () => {
	it("closes on a bot pick and leaves the cursor in the composer", async () => {
		await render();
		await openSheet();
		expect(sheet()).not.toBeNull();

		await act(async () => row("Ada")?.click());
		expect(onPickBot).toHaveBeenCalledWith(BOTS[1]);
		expect(document.activeElement).toBe(composer);

		await settle();
		expect(sheet()).toBeNull();
		expect(document.activeElement).toBe(composer);
	});

	it("leaves the composer alone when closed without a pick", async () => {
		await render();
		await openSheet();

		await act(async () => {
			document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
		});
		await settle();
		expect(sheet()).toBeNull();
		expect(onPickBot).not.toHaveBeenCalled();
		expect(document.activeElement).not.toBe(composer);
	});
});
