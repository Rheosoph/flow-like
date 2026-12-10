import { describe, expect, it } from "vitest";
import { profileHubOrigin } from "../profile-hub";

describe("profile hub addresses", () => {
	it("normalizes an API hostname and a copied API base", () => {
		expect(profileHubOrigin(" api.flow-like.home.arpa ")).toBe(
			"https://api.flow-like.home.arpa",
		);
		expect(profileHubOrigin("https://API.EXAMPLE.COM:8443/api/v1/")).toBe(
			"https://api.example.com:8443",
		);
	});

	it("allows HTTP only for loopback development", () => {
		for (const host of ["localhost", "127.0.0.1", "[::1]"]) {
			expect(profileHubOrigin(`http://${host}:8080`)).toBe(
				`http://${host}:8080`,
			);
		}
		for (const host of [
			"10.50.0.71",
			"api.example.com",
			"localhost.example.com",
		]) {
			expect(() => profileHubOrigin(`http://${host}`)).toThrow();
		}
	});

	it("rejects credentials, page URLs and ambiguous addresses", () => {
		for (const value of [
			"",
			"https://user:password@api.example.com",
			"https://api.example.com?token=x",
			"https://api.example.com/#fragment",
			"https://api.example.com/board/one",
			"https://api.example.com\\attacker.test",
			"https://api. example.com",
			"file:///tmp/api",
			"javascript://api.example.com",
		]) {
			expect(() => profileHubOrigin(value)).toThrow();
		}
	});
});
