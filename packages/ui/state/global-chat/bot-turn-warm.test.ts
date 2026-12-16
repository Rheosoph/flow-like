import { beforeEach, describe, expect, it, vi } from "vitest";
import {
	WARM_WINDOW_MS,
	claimWarmWindow,
	resetWarmWindows,
	warmBotTurn,
} from "./bot-turn-warm";

describe("bot turn warm-up", () => {
	beforeEach(() => resetWarmWindows());

	it("claims one window per conversation", () => {
		expect(claimWarmWindow("bot", "chat", 0)).toBe(true);
		expect(claimWarmWindow("bot", "chat", 1000)).toBe(false);
		expect(claimWarmWindow("bot", "other", 1000)).toBe(true);
		expect(claimWarmWindow("bot", "chat", WARM_WINDOW_MS)).toBe(true);
	});

	it("calls the backend once and swallows its failure", async () => {
		const warmTurn = vi.fn().mockRejectedValue(new Error("offline"));
		warmBotTurn({ warmTurn }, "bot", "chat", { liveCall: true });
		warmBotTurn({ warmTurn }, "bot", "chat");
		expect(warmTurn).toHaveBeenCalledTimes(1);
		expect(warmTurn).toHaveBeenCalledWith("bot", "chat", { liveCall: true });
		await Promise.resolve();
	});

	it("does nothing where the backend cannot warm", () => {
		expect(() => warmBotTurn({}, "bot", "chat")).not.toThrow();
	});
});
