/** Public branding overrides injected by the web container at startup. */
export interface PublicWebBranding {
	name?: string;
	title?: string;
	description?: string;
	siteUrl?: string;
	logoUrl?: string;
	logoLightUrl?: string;
	faviconUrl?: string;
	ogImageUrl?: string;
	themeColor?: string;
}

/** Public container settings shared by web and UI API consumers. Never secrets. */
export interface PublicWebConfig {
	apiUrl?: string;
	redirectUrl?: string;
	logoutUrl?: string;
	branding?: PublicWebBranding;
}

interface ConfigSource {
	runtimeEnabled: boolean;
	browserOrigin?: string;
	runtimeConfig?: unknown;
	buildConfig: PublicWebConfig;
}

declare global {
	interface Window {
		__FLOW_LIKE_PUBLIC_CONFIG__?: unknown;
	}
}

function validatePublicUrl(value: unknown, name: string): string {
	if (
		typeof value !== "string" ||
		!value ||
		/[\s\\]/u.test(value) ||
		Array.from(value).some((character) => {
			const code = character.charCodeAt(0);
			return code < 32 || code === 127;
		})
	) {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	let url: URL;
	try {
		url = new URL(value);
	} catch {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	if (
		!/^https?:\/\//.test(value) ||
		!url.hostname ||
		url.username ||
		url.password ||
		value.includes("?") ||
		value.includes("#") ||
		url.port === "0"
	) {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	return value;
}

function validateBrandText(
	value: unknown,
	name: string,
	maxLength: number,
): string | undefined {
	if (value === undefined || value === null) return undefined;
	if (typeof value !== "string") {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	const trimmed = value.trim();
	if (!trimmed) return undefined;
	// Code points, matching the container's Python check.
	const characters = Array.from(trimmed);
	if (
		characters.length > maxLength ||
		characters.some((character) => {
			const code = character.charCodeAt(0);
			return code < 32 || code === 127;
		})
	) {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	return trimmed;
}

function validateBrandColor(value: unknown, name: string): string | undefined {
	if (value === undefined || value === null) return undefined;
	if (typeof value !== "string") {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	const trimmed = value.trim();
	if (!trimmed) return undefined;
	if (!/^#[0-9a-fA-F]{6}$/.test(trimmed)) {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	return trimmed;
}

function validateBrandAssetUrl(
	value: unknown,
	name: string,
): string | undefined {
	if (value === undefined || value === null) return undefined;
	if (typeof value !== "string") {
		throw new Error(`Invalid public web configuration: ${name}`);
	}
	const trimmed = value.trim();
	if (!trimmed) return undefined;
	if (trimmed.startsWith("/")) {
		if (
			trimmed.startsWith("//") ||
			trimmed.length > 2048 ||
			/[\s\\?#]/u.test(trimmed) ||
			trimmed.split("/").includes("..") ||
			Array.from(trimmed).some((character) => {
				const code = character.charCodeAt(0);
				return code < 32 || code === 127;
			})
		) {
			throw new Error(`Invalid public web configuration: ${name}`);
		}
		return trimmed;
	}
	return validatePublicUrl(trimmed, name);
}

function resolveBrandingConfig(raw: unknown): PublicWebBranding | undefined {
	if (raw === undefined || raw === null) return undefined;
	if (typeof raw !== "object" || Array.isArray(raw)) {
		throw new Error("Invalid public web configuration: branding");
	}
	const record = raw as Record<string, unknown>;
	const branding: PublicWebBranding = {};
	const name = validateBrandText(record.name, "branding.name", 120);
	const title = validateBrandText(record.title, "branding.title", 200);
	const description = validateBrandText(
		record.description,
		"branding.description",
		500,
	);
	const siteUrl =
		record.siteUrl !== undefined &&
		record.siteUrl !== null &&
		record.siteUrl !== ""
			? validatePublicUrl(record.siteUrl, "branding.siteUrl").replace(
					/\/+$/,
					"",
				)
			: undefined;
	const logoUrl = validateBrandAssetUrl(record.logoUrl, "branding.logoUrl");
	const logoLightUrl = validateBrandAssetUrl(
		record.logoLightUrl,
		"branding.logoLightUrl",
	);
	const faviconUrl = validateBrandAssetUrl(
		record.faviconUrl,
		"branding.faviconUrl",
	);
	const ogImageUrl = validateBrandAssetUrl(
		record.ogImageUrl,
		"branding.ogImageUrl",
	);
	const themeColor = validateBrandColor(
		record.themeColor,
		"branding.themeColor",
	);

	if (name !== undefined) branding.name = name;
	if (title !== undefined) branding.title = title;
	if (description !== undefined) branding.description = description;
	if (siteUrl !== undefined) branding.siteUrl = siteUrl;
	if (logoUrl !== undefined) branding.logoUrl = logoUrl;
	if (logoLightUrl !== undefined) branding.logoLightUrl = logoLightUrl;
	if (faviconUrl !== undefined) branding.faviconUrl = faviconUrl;
	if (ogImageUrl !== undefined) branding.ogImageUrl = ogImageUrl;
	if (themeColor !== undefined) branding.themeColor = themeColor;

	return Object.keys(branding).length > 0 ? branding : undefined;
}

/** Pure resolver, shared by browser accessors and tests. */
export function resolvePublicWebConfig(source: ConfigSource): PublicWebConfig {
	if (!source.runtimeEnabled) return source.buildConfig;
	// Static export has no deployment settings. Never serialize a hosted API
	// fallback into prerendered container pages or read window on the server.
	if (source.browserOrigin === undefined) return {};
	const config = source.runtimeConfig;
	if (
		!config ||
		typeof config !== "object" ||
		!("version" in config) ||
		config.version !== 1 ||
		!("apiUrl" in config)
	) {
		throw new Error(
			"Public web runtime configuration is missing or unsupported",
		);
	}
	const branding =
		"branding" in config ? resolveBrandingConfig(config.branding) : undefined;
	return {
		apiUrl: validatePublicUrl(config.apiUrl, "apiUrl").replace(/\/+$/, ""),
		redirectUrl:
			"redirectUrl" in config
				? validatePublicUrl(config.redirectUrl, "redirectUrl")
				: new URL("/callback", source.browserOrigin).href,
		logoutUrl:
			"logoutUrl" in config
				? validatePublicUrl(config.logoutUrl, "logoutUrl")
				: new URL("/", source.browserOrigin).href,
		...(branding ? { branding } : {}),
	};
}

export function getPublicWebConfig(): PublicWebConfig {
	return resolvePublicWebConfig({
		runtimeEnabled: process.env.NEXT_PUBLIC_FLOW_LIKE_RUNTIME_CONFIG === "1",
		browserOrigin:
			typeof window === "undefined" ? undefined : window.location.origin,
		runtimeConfig:
			typeof window === "undefined"
				? undefined
				: window.__FLOW_LIKE_PUBLIC_CONFIG__,
		buildConfig: {
			apiUrl: process.env.NEXT_PUBLIC_API_URL,
			redirectUrl: process.env.NEXT_PUBLIC_REDIRECT_URL,
			logoutUrl: process.env.NEXT_PUBLIC_REDIRECT_LOGOUT_URL,
		},
	});
}

export function getPublicApiUrl(): string {
	const apiUrl = getPublicWebConfig().apiUrl;
	if (apiUrl) return apiUrl;
	if (process.env.NEXT_PUBLIC_FLOW_LIKE_RUNTIME_CONFIG === "1") {
		throw new Error(
			"Public web runtime configuration is only available in the browser",
		);
	}
	return "https://api.flow-like.com";
}

export function getPlatformBranding(): PublicWebBranding {
	try {
		return getPublicWebConfig().branding ?? {};
	} catch {
		return {};
	}
}

export function getPlatformName(): string {
	return getPlatformBranding().name ?? "Flow-Like";
}

export function getPlatformLogoUrl(variant: "dark" | "light" = "dark"): string {
	const branding = getPlatformBranding();
	if (variant === "light") {
		return branding.logoLightUrl ?? branding.logoUrl ?? "/app-logo-light.webp";
	}
	return branding.logoUrl ?? "/app-logo.webp";
}
