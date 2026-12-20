import { describe, expect, test } from "bun:test";
import {
	PHONE_APPS_HREF,
	parseHomeMode,
	phoneHomeTab,
	resolveHomeMode,
	withoutHomeMode,
} from "./home-mode";

describe("resolveHomeMode", () => {
	test("opens on Chat without a link or a remembered choice", () => {
		expect(resolveHomeMode(null, null)).toBe("chat");
	});

	test("the remembered choice beats the default", () => {
		expect(resolveHomeMode(null, "dashboard")).toBe("dashboard");
	});

	test("a ?mode= link beats the remembered choice", () => {
		expect(resolveHomeMode("chat", "dashboard")).toBe("chat");
		expect(resolveHomeMode("dashboard", "chat")).toBe("dashboard");
	});

	test("an unknown ?mode= value is ignored", () => {
		expect(resolveHomeMode("widgets", "dashboard")).toBe("dashboard");
		expect(parseHomeMode("Chat")).toBeNull();
	});
});

test("withoutHomeMode keeps every other parameter", () => {
	expect(withoutHomeMode("?mode=chat&bot=b1")).toBe("?bot=b1");
	expect(withoutHomeMode("?mode=dashboard")).toBe("");
	expect(withoutHomeMode("")).toBe("");
});

describe("the phone's bottom tab", () => {
	test("?mode=apps shows Apps without changing the remembered mode", () => {
		expect(PHONE_APPS_HREF).toBe("/?mode=apps");
		expect(phoneHomeTab("apps", "dashboard")).toBe("apps");
		expect(resolveHomeMode("apps", "dashboard")).toBe("dashboard");
	});

	test("every other value shows the Home mode", () => {
		expect(phoneHomeTab(null, "chat")).toBe("chat");
		expect(phoneHomeTab("dashboard", "dashboard")).toBe("dashboard");
		expect(phoneHomeTab("Apps", "chat")).toBe("chat");
	});
});
