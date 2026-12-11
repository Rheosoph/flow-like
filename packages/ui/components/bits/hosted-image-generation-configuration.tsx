"use client";

import { useId } from "react";
import {
	AZURE_IMAGE_FLAVORS,
	type AzureImageFlavor,
	HOSTED_CLOUDFLARE_IMAGE_MODELS,
	HOSTED_IMAGE_PROVIDERS,
	azureImageFlavor,
	updateAzureImageFlavor,
	updateAzureImageSetting,
	updateHostedImageTier,
	validateHostedImageParameters,
} from "../../lib/bit/hosted-image-generation";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { record, updateBitPricingField } from "./bit-editor-model";
import { HostedPricingField } from "./hosted-pricing-field";

const SELECT_CLASS = "h-9 w-full rounded-md border bg-background px-3 text-sm";

const AZURE_SETTING_FIELDS = {
	route: { label: "Route", placeholder: () => "flux-2-pro" },
	max_pixels: {
		label: "Maximum pixels",
		placeholder: (flavor: AzureImageFlavor) =>
			flavor.value === "mai"
				? "Default 1048576 (1024x1024)"
				: "Default 4194304 (4 MP)",
	},
} as const;

function AzureImageSettings({
	parameters,
	flavor,
	onChange,
}: {
	parameters: Record<string, unknown>;
	flavor: AzureImageFlavor | undefined;
	onChange: (parameters: Record<string, unknown>) => void;
}) {
	const id = useId();
	const settings = record(record(parameters.provider).params);
	return (
		<>
			<div className="space-y-2">
				<Label htmlFor={`${id}-flavor`}>API flavor</Label>
				<select
					id={`${id}-flavor`}
					className={SELECT_CLASS}
					value={flavor?.value ?? String(settings.flavor ?? "")}
					onChange={(event) =>
						onChange(updateAzureImageFlavor(parameters, event.target.value))
					}
				>
					{!flavor && (
						<option value={String(settings.flavor ?? "")}>
							{String(settings.flavor ?? "") || "Choose a flavor"}
						</option>
					)}
					{AZURE_IMAGE_FLAVORS.map((option) => (
						<option key={option.value} value={option.value}>
							{option.label}
						</option>
					))}
				</select>
			</div>
			{flavor?.settings.map((setting) => (
				<div key={setting} className="space-y-2">
					<Label htmlFor={`${id}-${setting}`}>
						{AZURE_SETTING_FIELDS[setting].label}
					</Label>
					<Input
						id={`${id}-${setting}`}
						inputMode={setting === "max_pixels" ? "numeric" : undefined}
						value={String(settings[setting] ?? "")}
						placeholder={AZURE_SETTING_FIELDS[setting].placeholder(flavor)}
						onChange={(event) =>
							onChange(
								updateAzureImageSetting(
									parameters,
									setting,
									event.target.value,
								),
							)
						}
					/>
				</div>
			))}
		</>
	);
}

function providerSelection(
	parameters: Record<string, unknown>,
	providerName: string,
): Record<string, unknown> {
	const tier = record(record(parameters.provider).params).tier;
	const params: Record<string, unknown> =
		typeof tier === "string" && tier.trim() ? { tier } : {};
	if (providerName === "hosted:azure") params.flavor = "openai";
	return {
		...parameters,
		provider: {
			provider_name: providerName,
			model_id:
				providerName === "hosted:cloudflare"
					? HOSTED_CLOUDFLARE_IMAGE_MODELS[0].value
					: "",
			params,
		},
		pricing: {},
	};
}

export function HostedImageGenerationConfiguration({
	parameters,
	onChange,
}: {
	parameters: Record<string, unknown>;
	onChange: (parameters: Record<string, unknown>) => void;
}) {
	const id = useId();
	const provider = record(parameters.provider);
	const name = String(provider.provider_name ?? "");
	const settings = record(provider.params);
	const openRouter = name === "hosted:openrouter";
	const azure = name === "hosted:azure";
	const flavor = azure ? azureImageFlavor(parameters) : undefined;
	const pricing = record(parameters.pricing);
	const error = validateHostedImageParameters(parameters);
	const updateModel = (model: string) =>
		onChange({
			...parameters,
			provider: { ...provider, model_id: model },
			pricing: azure ? pricing : {},
		});
	return (
		<div className="space-y-4 rounded-xl border p-4">
			<div>
				<h3 className="font-medium">Hosted image generation</h3>
				<p className="mt-1 text-sm text-muted-foreground">
					Generate images through the server using the selected provider. No
					model files are downloaded.
				</p>
			</div>
			<div className="grid gap-4 sm:grid-cols-2">
				<div className="space-y-2">
					<Label htmlFor={`${id}-provider`}>Provider</Label>
					<select
						id={`${id}-provider`}
						className={SELECT_CLASS}
						value={name}
						onChange={(event) =>
							onChange(providerSelection(parameters, event.target.value))
						}
					>
						{!HOSTED_IMAGE_PROVIDERS.some(
							(option) => option.value === name,
						) && <option value={name}>{name || "Choose a provider"}</option>}
						{HOSTED_IMAGE_PROVIDERS.map((option) => (
							<option key={option.value} value={option.value}>
								{option.label}
							</option>
						))}
					</select>
				</div>
				<div className="space-y-2">
					<Label htmlFor={`${id}-model`}>
						{azure ? "Deployment name" : "Model ID"}
					</Label>
					{name === "hosted:cloudflare" ? (
						<select
							id={`${id}-model`}
							className={SELECT_CLASS}
							value={String(provider.model_id ?? "")}
							onChange={(event) => updateModel(event.target.value)}
						>
							{!HOSTED_CLOUDFLARE_IMAGE_MODELS.some(
								(model) => model.value === provider.model_id,
							) && (
								<option value={String(provider.model_id ?? "")}>
									{String(provider.model_id ?? "Choose a model")}
								</option>
							)}
							{HOSTED_CLOUDFLARE_IMAGE_MODELS.map((model) => (
								<option key={model.value} value={model.value}>
									{model.label}
								</option>
							))}
						</select>
					) : (
						<Input
							id={`${id}-model`}
							maxLength={256}
							value={String(provider.model_id ?? "")}
							placeholder={
								azure ? "gpt-image-1.5" : "google/gemini-2.5-flash-image"
							}
							onChange={(event) => updateModel(event.target.value)}
						/>
					)}
				</div>
				<div className="space-y-2">
					<Label htmlFor={`${id}-tier`}>Access tier</Label>
					<Input
						id={`${id}-tier`}
						value={String(settings.tier ?? "")}
						placeholder="Server default (ENTERPRISE)"
						onChange={(event) =>
							onChange(updateHostedImageTier(parameters, event.target.value))
						}
					/>
				</div>
				{azure && (
					<AzureImageSettings
						parameters={parameters}
						flavor={flavor}
						onChange={onChange}
					/>
				)}
			</div>
			{azure ? (
				flavor && (
					<div className="grid gap-4 sm:grid-cols-2">
						{flavor.prices.map((price) => (
							<HostedPricingField
								key={price.key}
								label={price.label}
								value={pricing[price.key]}
								optional={false}
								onChange={(text) =>
									onChange(updateBitPricingField(parameters, price.key, text))
								}
							/>
						))}
					</div>
				)
			) : (
				<HostedPricingField
					label={openRouter ? "Maximum USD per image" : "USD per image"}
					value={pricing.request_micro_usd}
					optional={false}
					onChange={(text) =>
						onChange(
							updateBitPricingField(parameters, "request_micro_usd", text),
						)
					}
				/>
			)}
			<p className="text-xs text-muted-foreground">
				{azure
					? "Set the Azure list price of this deployment. Credits are reserved from these prices before each image and settled from the usage Azure reports."
					: openRouter
						? "Set the highest provider cost across all permitted image settings and routed providers to reserve credits before each image. The final charge uses the cost reported by OpenRouter."
						: "Set the provider cost for each generated image. Use a model and generation settings covered by this price."}{" "}
				Enter 0 only when the provider cost is zero. Serving fees still apply.
			</p>
			<p className="text-xs text-muted-foreground">
				{azure
					? "Configure HOSTED_AZURE_ENDPOINT and HOSTED_AZURE_API_KEY on the server. The deployment name is the model value Azure expects."
					: openRouter
						? "Configure OPENROUTER_API_KEY on the server."
						: "Configure HOSTED_CLOUDFLARE_API_TOKEN and HOSTED_CLOUDFLARE_ACCOUNT_ID on the server."}
			</p>
			{azure && flavor && (
				<p className="text-xs text-muted-foreground">{flavor.description}</p>
			)}
			{name === "hosted:cloudflare" && (
				<p className="text-xs text-muted-foreground">
					Cloudflare supports FLUX.1 Schnell and Stable Diffusion XL Base 1.0.
					FLUX.1 Schnell uses its default square size. SDXL also accepts size,
					aspect ratio and negative prompt options. Each request generates one
					image.
				</p>
			)}
			{error && (
				<p role="alert" className="text-sm text-destructive">
					{error}
				</p>
			)}
		</div>
	);
}
