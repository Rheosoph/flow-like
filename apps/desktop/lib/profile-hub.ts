export function profileHubOrigin(value: string): string {
	const raw = value.trim();
	if (!raw || /[\s\\]/.test(raw)) {
		throw new Error("Enter the hub's API hostname or HTTPS URL.");
	}
	let url: URL;
	try {
		url = new URL(raw.includes("://") ? raw : `https://${raw}`);
	} catch {
		throw new Error("Enter the hub's API hostname or HTTPS URL.");
	}
	const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
	if (
		(url.protocol !== "https:" && !(url.protocol === "http:" && loopback)) ||
		url.username ||
		url.password ||
		url.search ||
		url.hash ||
		!["/", "/api/v1", "/api/v1/"].includes(url.pathname)
	) {
		throw new Error(
			"Use the HTTPS API origin without credentials, a query or a page path. HTTP is allowed only for localhost.",
		);
	}
	return url.origin;
}
