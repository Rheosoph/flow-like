import { type IBit, IBitTypes } from "../schema/bit/bit";

export const HOSTED_IMAGE_PROVIDERS = [
	{ value: "hosted:azure", label: "Azure AI Foundry" },
	{ value: "hosted:cloudflare", label: "Cloudflare Workers AI" },
	{ value: "hosted:openrouter", label: "OpenRouter" },
] as const;

const TOKEN_PRICES = [
	{
		key: "input_micro_usd_per_million_tokens",
		label: "USD per 1M input tokens",
	},
	{
		key: "output_micro_usd_per_million_tokens",
		label: "USD per 1M output tokens",
	},
] as const;

const MAX_PIXELS = 4_194_304;

/** Azure image APIs differ per flavor, not per model: each defines its settings and price units. */
export const AZURE_IMAGE_FLAVORS = [
	{
		value: "openai",
		label: "OpenAI images (gpt-image)",
		settings: [],
		minPixels: 0,
		prices: TOKEN_PRICES,
		description:
			"Calls /openai/v1/images/generations with sizes 1024x1024, 1536x1024 or 1024x1536 and bills the reported text input and image output tokens.",
	},
	{
		value: "mai",
		label: "Microsoft MAI images",
		settings: ["max_pixels"],
		minPixels: 589_824,
		prices: TOKEN_PRICES,
		description:
			"Calls /mai/v1/images/generations with sides of at least 768 px and returns PNG. Bills the reported input and output tokens.",
	},
	{
		value: "bfl",
		label: "Black Forest Labs (FLUX)",
		settings: ["route", "max_pixels"],
		minPixels: 65_536,
		prices: [
			{ key: "request_micro_usd", label: "USD for the first megapixel" },
			{
				key: "additional_megapixel_micro_usd",
				label: "USD per additional megapixel",
			},
		],
		description:
			"Calls /providers/blackforestlabs/v1/{route} with sides in multiples of 16 px. Bills the first megapixel and each started further megapixel.",
	},
] as const;

export type AzureImageFlavor = (typeof AZURE_IMAGE_FLAVORS)[number];
export type AzureImageSetting = AzureImageFlavor["settings"][number];

export function azureImageFlavor(
	parameters: unknown,
): AzureImageFlavor | undefined {
	const flavor = object(object(object(parameters).provider).params).flavor;
	return AZURE_IMAGE_FLAVORS.find((option) => option.value === flavor);
}

export const HOSTED_CLOUDFLARE_IMAGE_MODELS = [
	{ value: "@cf/black-forest-labs/flux-1-schnell", label: "FLUX.1 Schnell" },
	{
		value: "@cf/stabilityai/stable-diffusion-xl-base-1.0",
		label: "Stable Diffusion XL Base 1.0",
	},
] as const;

function object(value: unknown): Record<string, unknown> {
	return value && typeof value === "object" && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: {};
}

export function isHostedImageGeneration(
	bit: Pick<IBit, "type" | "parameters">,
): boolean {
	return (
		bit.type === IBitTypes.ImageGeneration &&
		/^(hosted(?::|$)|premium$|internal$)/i.test(
			String(
				object(object(bit.parameters).provider).provider_name ?? "",
			).trim(),
		)
	);
}

export function createHostedImageParameters(): Record<string, unknown> {
	return {
		provider: {
			provider_name: "hosted:cloudflare",
			model_id: HOSTED_CLOUDFLARE_IMAGE_MODELS[0].value,
		},
		pricing: {},
	};
}

export function createHostedImageBit(bit: IBit): IBit {
	return updateHostedImageBit(
		{
			...bit,
			name: "Hosted image generation",
			model_slug: null,
			authors: [],
			license: "",
			repository: null,
			meta: {
				...bit.meta,
				en: {
					...bit.meta.en,
					name: "Hosted image generation",
					description: "Generate images through a hosted provider.",
					long_description: "",
					docs_url: null,
					website: null,
					tags: ["image-generation", "hosted"],
				},
			},
		},
		createHostedImageParameters(),
	);
}

export function validateHostedImageParameters(value: unknown): string | null {
	const parameters = object(value);
	const provider = object(parameters.provider);
	if (
		!HOSTED_IMAGE_PROVIDERS.some(
			(option) => option.value === provider.provider_name,
		)
	)
		return "Choose Azure AI Foundry, Cloudflare Workers AI or OpenRouter for hosted image generation.";
	if (typeof provider.model_id !== "string" || !provider.model_id.trim())
		return "Enter the image model ID expected by the provider.";
	if (
		provider.model_id.length > 256 ||
		!/^[@A-Za-z0-9/._:-]+$/.test(provider.model_id) ||
		provider.model_id
			.split("/")
			.some((segment) => !segment || segment === "." || segment === "..")
	)
		return "Enter a model ID of up to 256 characters using letters, numbers, @, /, periods, underscores, colons or hyphens, without empty or relative path segments.";
	if (
		provider.provider_name === "hosted:cloudflare" &&
		!HOSTED_CLOUDFLARE_IMAGE_MODELS.some(
			(model) => model.value === provider.model_id,
		)
	)
		return "Choose FLUX.1 Schnell or Stable Diffusion XL Base 1.0 for Cloudflare image generation.";
	if (provider.api_surface != null)
		return "Hosted image generation selects its API automatically. Remove the API surface setting.";
	const settings = object(provider.params);
	if (
		provider.params != null &&
		(typeof provider.params !== "object" || Array.isArray(provider.params))
	)
		return "Hosted image provider settings must be a group containing only an optional access tier.";
	if (
		Object.hasOwn(settings, "tier") &&
		(typeof settings.tier !== "string" || !settings.tier.trim())
	)
		return "Access tier must be a nonempty name, or remove it for the server default.";
	if (provider.provider_name === "hosted:azure")
		return validateAzureImageParameters(settings, object(parameters.pricing));
	if (Object.keys(settings).some((key) => key !== "tier"))
		return "Hosted image provider settings only support an access tier. Configure credentials and endpoints on the server, outside the Bit.";
	const pricing = object(parameters.pricing);
	if (Object.keys(pricing).some((key) => key !== "request_micro_usd"))
		return "Hosted image pricing accepts only a per-image price. Remove token rates and other pricing fields.";
	const price = pricing.request_micro_usd;
	if (typeof price !== "number" || !Number.isSafeInteger(price) || price < 0)
		return "Set a non-negative image price in USD with up to 6 decimal places, no greater than 9007199254.740991. Enter 0 only when the provider cost is zero.";
	return null;
}

function validateAzureImageParameters(
	settings: Record<string, unknown>,
	pricing: Record<string, unknown>,
): string | null {
	const flavor = AZURE_IMAGE_FLAVORS.find(
		(option) => option.value === settings.flavor,
	);
	if (!flavor)
		return "Choose the Azure API flavor of this deployment: OpenAI images, Microsoft MAI images or Black Forest Labs.";
	const accepted: readonly string[] = ["tier", "flavor", ...flavor.settings];
	const unknown = Object.keys(settings).find((key) => !accepted.includes(key));
	if (unknown)
		return `The ${flavor.label} flavor does not accept the setting "${unknown}". Configure credentials and endpoints on the server, outside the Bit.`;
	const route = settings.route;
	if (
		flavor.value === "bfl" &&
		(typeof route !== "string" ||
			!/^[a-z0-9][a-z0-9.-]{0,63}$/.test(route) ||
			route.includes(".."))
	)
		return "Enter the Black Forest Labs route of this deployment, such as flux-2-pro, using lowercase letters, digits, periods or hyphens.";
	const pixels = settings.max_pixels;
	if (
		pixels !== undefined &&
		(typeof pixels !== "number" ||
			!Number.isSafeInteger(pixels) ||
			pixels < flavor.minPixels ||
			pixels > MAX_PIXELS)
	)
		return `Maximum pixels must be a whole number from ${flavor.minPixels} to ${MAX_PIXELS}, or leave it empty for the flavor default.`;
	const keys: readonly string[] = flavor.prices.map((price) => price.key);
	if (Object.keys(pricing).some((key) => !keys.includes(key)))
		return `The ${flavor.label} flavor is priced in ${flavor.prices.map((price) => price.label).join(" and ")} only. Remove other pricing fields.`;
	const missing = flavor.prices.find(({ key }) => {
		const price = pricing[key];
		return (
			typeof price !== "number" || !Number.isSafeInteger(price) || price < 0
		);
	});
	if (missing)
		return `Set a non-negative ${missing.label} price with up to 6 decimal places. Enter 0 only when the provider cost is zero.`;
	return null;
}

/** A new flavor starts without the previous flavor's settings and prices. */
export function updateAzureImageFlavor(
	parameters: Record<string, unknown>,
	flavor: string,
): Record<string, unknown> {
	const provider = object(parameters.provider);
	const { tier } = object(provider.params);
	return {
		...parameters,
		provider: {
			...provider,
			params: { ...(tier === undefined ? {} : { tier }), flavor },
		},
		pricing: {},
	};
}

export function updateAzureImageSetting(
	parameters: Record<string, unknown>,
	setting: AzureImageSetting,
	text: string,
): Record<string, unknown> {
	const provider = object(parameters.provider);
	const { [setting]: _previous, ...settings } = object(provider.params);
	const value = text.trim();
	// Keep invalid input in the draft so validation blocks saving it.
	if (value)
		settings[setting] =
			setting === "max_pixels" && /^\d+$/.test(value) ? Number(value) : value;
	return { ...parameters, provider: { ...provider, params: settings } };
}

export function updateHostedImageTier(
	parameters: Record<string, unknown>,
	tier: string,
): Record<string, unknown> {
	const provider = object(parameters.provider);
	const { tier: _tier, ...settings } = object(provider.params);
	if (tier.trim()) settings.tier = tier.trim();
	return { ...parameters, provider: { ...provider, params: settings } };
}

/** Hosted images have no downloadable weights or local generation settings. */
export function updateHostedImageBit(
	bit: IBit,
	parameters: Record<string, unknown>,
): IBit {
	const { assets: _assets, ...hostedParameters } = parameters;
	return {
		...bit,
		type: IBitTypes.ImageGeneration,
		download_link: null,
		file_name: null,
		size: 0,
		dependencies: [],
		dependency_tree_hash: "",
		parameters: hostedParameters,
	};
}

export function buildHostedImageBit(bit: IBit): IBit {
	const error = validateHostedImageParameters(bit.parameters);
	if (error) throw new Error(error);
	return updateHostedImageBit(bit, object(bit.parameters));
}
