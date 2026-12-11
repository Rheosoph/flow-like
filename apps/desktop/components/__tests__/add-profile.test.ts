// @vitest-environment happy-dom
import { type ReactNode, act, createElement } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	profile: {
		hub_profile: {
			id: "existing-profile",
			name: "Hosted",
			hub: "api.flow-like.com",
			secure: true,
			hubs: ["other.example.com"],
			bits: ["existing-model"],
			custom_bits: [{ id: "private-model" }],
			created: "before",
			updated: "before",
		},
		execution_settings: { gpu_mode: true, max_context_size: 32000 },
		created: "before",
		updated: "before",
	},
	onCreate: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("@flow-like/flow-like-ui", async () => {
	const { createElement } = await import("react");
	const box = ({ children }: { children?: ReactNode }) =>
		createElement("div", null, children);
	return {
		Dialog: box,
		DialogClose: box,
		DialogContent: box,
		DialogDescription: box,
		DialogFooter: box,
		DialogHeader: box,
		DialogTitle: box,
		Button: ({ variant: _, ...props }: Record<string, unknown>) =>
			createElement("button", props),
		Input: (props: Record<string, unknown>) => createElement("input", props),
		Textarea: (props: Record<string, unknown>) =>
			createElement("textarea", props),
		Label: (props: Record<string, unknown>) => createElement("label", props),
		useBackend: () => ({ userState: { getSettingsProfile: vi.fn() } }),
		useInvoke: () => ({ data: mocks.profile }),
	};
});
vi.mock("@flow-like/locales", () => ({
	useTranslation: () => ({ t: (_key: string, fallback: string) => fallback }),
}));
vi.mock("@paralleldrive/cuid2", () => ({ createId: () => "new-profile" }));

import { CreateProfileDialog } from "../add-profile";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
	vi.stubEnv("NEXT_PUBLIC_API_URL", undefined);
	mocks.onCreate.mockClear();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllEnvs();
});

async function render() {
	await act(async () =>
		root.render(
			createElement(CreateProfileDialog, {
				open: true,
				setOpen: vi.fn(),
				onCreate: mocks.onCreate,
			}),
		),
	);
}
async function input(id: string, value: string) {
	const element = container.querySelector<HTMLInputElement>(`#${id}`);
	if (!element) throw new Error(`Missing input ${id}`);
	await act(async () => {
		const setter = Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set;
		if (!setter) throw new Error("Missing input value setter");
		setter.call(element, value);
		element.dispatchEvent(new Event("input", { bubbles: true }));
	});
}
async function create() {
	const button = [...container.querySelectorAll("button")].find(
		(item) => item.textContent?.trim() === "Create",
	);
	if (!button) throw new Error("Missing Create button");
	await act(async () => button.click());
}

test("a second hub creates a new profile without modifying or copying private models from the first", async () => {
	const before = structuredClone(mocks.profile);
	await render();
	await input("create-profile-name", "Company lab");
	await input("create-profile-hub", "https://api.flow-like.home.arpa");
	await create();
	expect(mocks.onCreate).toHaveBeenCalledOnce();
	expect(mocks.onCreate.mock.calls[0][0].hub_profile).toMatchObject({
		id: "new-profile",
		hub: "https://api.flow-like.home.arpa",
		secure: true,
		hubs: [],
		bits: [],
		custom_bits: [],
	});
	expect(mocks.profile).toEqual(before);
});

test("an insecure remote hub is rejected before creating a profile", async () => {
	await render();
	await input("create-profile-name", "Company lab");
	await input("create-profile-hub", "http://10.50.0.71");
	await create();
	expect(mocks.onCreate).not.toHaveBeenCalled();
	expect(container.querySelector('[role="alert"]')?.textContent).toContain(
		"HTTPS",
	);
});

test("a build-time API override cannot silently be replaced by a profile hub", async () => {
	vi.stubEnv("NEXT_PUBLIC_API_URL", "https://fixed.example.com");
	await render();
	const hub = container.querySelector<HTMLInputElement>("#create-profile-hub");
	if (!hub) throw new Error("Missing hub input");
	expect(hub.disabled).toBe(true);
	expect(hub.value).toBe("https://fixed.example.com");
	await input("create-profile-name", "Fixed hub profile");
	await create();
	expect(mocks.onCreate.mock.calls[0][0].hub_profile.hub).toBe(
		"https://fixed.example.com",
	);
});
