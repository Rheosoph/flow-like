import { expect, test } from "bun:test";
import { Window } from "happy-dom";
import { act, useState } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { IBitTypes } from "../../lib/schema/bit/bit";
import { BitParametersEditor } from "./bit-parameters-editor";

function renderEditor({
	scope = "admin",
	provider = "Hosted",
	bitType = IBitTypes.Llm,
	pricing,
	pricingReference,
}: {
	scope?: "custom" | "admin";
	provider?: string;
	bitType?: IBitTypes;
	pricing?: unknown;
	pricingReference?: unknown;
} = {}) {
	return renderToStaticMarkup(
		<BitParametersEditor
			scope={scope}
			bitType={bitType}
			value={{
				context_length: 4096,
				provider: { provider_name: provider },
				pricing,
				...(pricingReference ? { pricing_reference: pricingReference } : {}),
			}}
			onChange={() => {}}
			jsonText={null}
			onJsonChange={() => {}}
			jsonError={null}
			onApplyJson={() => {}}
			onResetJson={() => {}}
		/>,
	);
}

test("unpriced hosted models warn admins without inventing rates", () => {
	for (const pricing of [undefined, null]) {
		const markup = renderEditor({ pricing });
		expect(markup).toContain("No price is configured.");
		expect(markup).toContain("Requests still run");
		expect(markup).toContain("Add pricing");
		expect(markup).not.toContain("USD per 1M input tokens");
	}
});

test("hosted image editors use image providers and per-image prices", () => {
	const cloudflare = renderEditor({
		bitType: IBitTypes.ImageGeneration,
		provider: "hosted:cloudflare",
		pricing: { request_micro_usd: 2500 },
	});
	expect(cloudflare).toContain("Cloudflare Workers AI");
	expect(cloudflare).toContain("USD per image");
	expect(cloudflare).toContain('value="0.0025"');
	expect(cloudflare).toContain("HOSTED_CLOUDFLARE_ACCOUNT_ID");
	expect(cloudflare).toContain("Access tier");
	expect(cloudflare).not.toContain("API surface");
	expect(cloudflare).not.toContain("USD per 1M");
	const openrouter = renderEditor({
		bitType: IBitTypes.ImageGeneration,
		provider: "hosted:openrouter",
		pricing: { request_micro_usd: 0 },
	});
	expect(openrouter).toContain("Maximum USD per image");
	expect(openrouter).toContain("cost reported by OpenRouter");
	expect(openrouter).toContain("OPENROUTER_API_KEY");
	for (const props of [
		{ bitType: IBitTypes.VideoGeneration },
		{ bitType: IBitTypes.ImageGeneration, provider: "local:stablediffusion" },
	])
		expect(renderEditor(props)).not.toContain("Hosted image generation");
});

test("custom HTTP models expose request parameters while subscription and local models do not", () => {
	for (const provider of [
		"custom:anthropic",
		"custom:gemini",
		"custom:lmstudio",
	])
		expect(renderEditor({ scope: "custom", provider })).toContain(
			"Add request parameters",
		);
	expect(
		renderEditor({
			scope: "custom",
			provider: "custom:systemone",
			bitType: IBitTypes.SystemOne,
		}),
	).toContain("Add request parameters");
	for (const provider of [
		"Local",
		"MLX",
		"custom:claude-code",
		"custom:codex",
		"custom:github-copilot",
		"custom:microsoft-copilot",
	])
		expect(renderEditor({ scope: "custom", provider })).not.toContain(
			"Add request parameters",
		);
});

test("hosted pricing fields display exact USD amounts and permit removal", () => {
	const markup = renderEditor({
		bitType: IBitTypes.Vlm,
		provider: "hosted:openrouter",
		pricing: {
			input_micro_usd_per_million_tokens: 249,
			output_micro_usd_per_million_tokens: Number.MAX_SAFE_INTEGER,
			modalities: {
				image: { output_micro_usd_per_million_tokens: 30_000_000 },
			},
		},
	});
	expect(markup).toContain("USD per 1M input tokens");
	expect(markup).toContain("USD per 1M audio input tokens");
	expect(markup).toContain("USD per 1M image output tokens");
	expect(markup).toContain('value="30"');
	expect(markup).toContain('placeholder="Same as text"');
	expect(markup).toContain('value="0.000249"');
	expect(markup).toContain('value="9007199254.740991"');
	expect(markup).toContain("USD per request");
	expect(markup).toContain("(optional)");
	expect(markup).toContain("Remove pricing");
	expect(markup).not.toContain("No price is configured.");
	expect(markup).not.toContain("Input micro usd per million tokens");
	expect(markup).not.toContain("Use listed media prices");

	const listed = renderEditor({
		bitType: IBitTypes.Vlm,
		provider: "hosted:openrouter",
		pricing: {
			input_micro_usd_per_million_tokens: 300_000,
			output_micro_usd_per_million_tokens: 2_500_000,
		},
		pricingReference: {
			status: "listed",
			display: { kind: "tokens", media: { image_output: 30, audio_input: 1 } },
		},
	});
	expect(listed).toContain(
		"OpenRouter lists audio in $1, image out $30 per 1M tokens.",
	);
	expect(listed).toContain("Use listed media prices");
});

test("pricing controls are limited to admin hosted language and vision models", () => {
	for (const props of [
		{ scope: "custom" as const },
		{ provider: "Local" },
		{ provider: "custom:openrouter" },
		{ bitType: IBitTypes.Embedding },
	]) {
		expect(renderEditor(props)).not.toContain("Hosted model pricing");
	}
});

test("hosting region is offered to admins for hosted bits and replaces the raw field", () => {
	for (const provider of ["Hosted", "hosted:bedrock", "hosted:cloudflare"])
		expect(renderEditor({ provider })).toContain("Hosting region");
	for (const props of [{ scope: "custom" as const }, { provider: "Local" }])
		expect(renderEditor(props)).not.toContain("Hosting region");

	const tagged = renderToStaticMarkup(
		<BitParametersEditor
			bitType={IBitTypes.Llm}
			value={{ provider: { provider_name: "Local" }, hosting_region: "eu" }}
			onChange={() => {}}
			jsonText={null}
			onJsonChange={() => {}}
			jsonError={null}
			onApplyJson={() => {}}
			onResetJson={() => {}}
		/>,
	);
	expect(tagged).toContain("Hosting region");
	expect(tagged).not.toContain("Unknown hosting region");
	expect(tagged).not.toContain("hosting_region");
});

test("admins can add, enter decimal rates, and remove pricing without losing parameters", async () => {
	const window = new Window();
	Object.assign(window, { SyntaxError, TypeError });
	const globals = {
		window,
		document: window.document,
		navigator: window.navigator,
		HTMLElement: window.HTMLElement,
		HTMLInputElement: window.HTMLInputElement,
		Element: window.Element,
		Node: window.Node,
		Event: window.Event,
		IS_REACT_ACT_ENVIRONMENT: true,
	};
	const previous = Object.fromEntries(
		Object.keys(globals).map((key) => [
			key,
			Object.getOwnPropertyDescriptor(globalThis, key),
		]),
	);
	Object.assign(globalThis, globals);
	const { createRoot } = await import("react-dom/client");
	const container = window.document.createElement("div");
	window.document.body.append(container);
	const root = createRoot(container as unknown as Element);
	let parameters: Record<string, unknown> = {
		context_length: 4096,
		provider: { provider_name: "Hosted" },
		unknown: { retained: true },
	};
	function Harness() {
		const [value, setValue] = useState(parameters);
		return (
			<BitParametersEditor
				scope="admin"
				bitType={IBitTypes.Llm}
				value={value}
				onChange={(next) => {
					parameters = next as Record<string, unknown>;
					setValue(parameters);
				}}
				jsonText={null}
				onJsonChange={() => {}}
				jsonError={null}
				onApplyJson={() => {}}
				onResetJson={() => {}}
			/>
		);
	}
	function button(text: string) {
		const found = [...container.querySelectorAll("button")].find(
			(item) => item.textContent === text,
		);
		if (!found) throw new Error(`Missing button: ${text}`);
		return found;
	}
	try {
		await act(async () => root.render(<Harness />));
		await act(async () => button("Add pricing").click());
		expect(parameters.pricing).toEqual({});
		const label = [...container.querySelectorAll("label")].find((item) =>
			item.textContent?.startsWith("USD per 1M input tokens"),
		);
		const input = window.document.getElementById(
			label?.getAttribute("for") ?? "",
		) as unknown as HTMLInputElement;
		await act(async () => input.focus());
		const setValue = Object.getOwnPropertyDescriptor(
			window.HTMLInputElement.prototype,
			"value",
		)?.set;
		for (const text of ["0", "0.", "0.000249"]) {
			await act(async () => {
				setValue?.call(input, text);
				input.dispatchEvent(
					new window.Event("input", { bubbles: true }) as unknown as Event,
				);
			});
			expect(input.value).toBe(text);
		}
		expect(parameters.pricing).toEqual({
			input_micro_usd_per_million_tokens: 249,
		});
		await act(async () => input.blur());
		expect(input.value).toBe("0.000249");
		await act(async () => button("Remove pricing").click());
		expect(parameters.pricing).toBeUndefined();
		expect(parameters.unknown).toEqual({ retained: true });
		expect(container.textContent).toContain("Requests still run");
	} finally {
		await act(async () => root.unmount());
		for (const key of Object.keys(globals)) {
			const descriptor = previous[key];
			if (descriptor) Object.defineProperty(globalThis, key, descriptor);
			else Reflect.deleteProperty(globalThis, key);
		}
		window.happyDOM.abort();
	}
});

test("SystemOne uses native providers and keeps hosted pricing editable", () => {
	const markup = renderEditor({
		bitType: IBitTypes.SystemOne,
		provider: "hosted:openrouter",
	});
	expect(markup).toContain("SystemOne decisions");
	expect(markup).toContain("hosted:typesafe");
	expect(markup).toContain("hosted:cloudflare");
	expect(markup).not.toContain("hosted:anthropic");
	expect(markup).not.toContain("Chat Completions");
	expect(markup).toContain("Hosted model pricing");
	const custom = renderEditor({
		bitType: IBitTypes.SystemOne,
		provider: "custom:systemone",
		scope: "custom",
	});
	expect(custom).toContain("Endpoint URL");
	expect(custom).not.toContain("Hosted model pricing");
});

test("forecasting parameters expose checkpoint families and assets without chat controls", () => {
	const markup = renderEditor({
		bitType: IBitTypes.Forecasting,
		provider: "local:forecast",
	});
	expect(markup).toContain("Forecasting model family");
	expect(markup).toContain("Timestral");
	expect(markup).toContain("Chronos 2");
	expect(markup).toContain("Toto 2");
	expect(markup).toContain("Add checkpoint asset");
	expect(markup).not.toContain("API surface");
	expect(markup).not.toContain("Context length");
	expect(markup).not.toContain("Hosted model pricing");
});

test("hosted speech editors use the audio provider list without LLM API settings", () => {
	for (const bitType of [IBitTypes.Stt, IBitTypes.Tts]) {
		const markup = renderEditor({ bitType, provider: "hosted:openrouter" });
		for (const provider of [
			"openrouter",
			"openai",
			"groq",
			"mistral",
			"together",
			"xai",
			"gemini",
		])
			expect(markup).toContain(`value="hosted:${provider}"`);
		expect(markup).not.toContain('value="hosted:anthropic"');
		expect(markup).not.toContain("API surface");
		expect(markup).not.toContain("USD per 1M");
		expect(markup).toContain("OPENROUTER_API_KEY");
		if (bitType === IBitTypes.Tts) {
			expect(markup).toContain("Default voice");
			expect(markup).not.toContain("Default language");
		} else {
			expect(markup).toContain("Default language");
			expect(markup).not.toContain("Default voice");
		}
	}
});
