import { describe, expect, it } from "bun:test";
import {
	MAX_WAIT_SECONDS,
	freeFileName,
	numberedFileName,
	parseCreateArgs,
	parseSetupAction,
	parseWaitArgs,
	startInstructions,
} from "../local-mcp-ui/setup-args";

const create = {
	name: "pi",
	target: "aarch64-unknown-linux-gnu",
	mode: "binary" as const,
};

describe("device setup MCP arguments", () => {
	it("accepts the known actions only", () => {
		expect(parseSetupAction({ action: "create" })).toBe("create");
		expect(() => parseSetupAction({ action: "drop" })).toThrow("action");
	});

	it("parses create with the backup on by default", () => {
		expect(parseCreateArgs(create)).toEqual({ ...create, backup: true });
		expect(parseCreateArgs({ ...create, backup: false }).backup).toBe(false);
		expect(() => parseCreateArgs({ ...create, mode: "zip" })).toThrow("mode");
		expect(() => parseCreateArgs({ ...create, name: "" })).toThrow("name");
		expect(() => parseCreateArgs({ ...create, backup: "yes" })).toThrow(
			"backup",
		);
	});

	it("needs an absolute output folder", () => {
		expect(
			parseCreateArgs({ ...create, output_dir: "/home/me/out" }).outputDir,
		).toBe("/home/me/out");
		expect(
			parseCreateArgs({ ...create, output_dir: "C:\\Users\\me" }).outputDir,
		).toBe("C:\\Users\\me");
		expect(() => parseCreateArgs({ ...create, output_dir: "out" })).toThrow(
			"absolute",
		);
	});

	it("bounds the wait and checks the identifiers", () => {
		expect(parseWaitArgs({ device_id: "d1" }).waitSeconds).toBe(30);
		expect(parseWaitArgs({ device_id: "d1", wait_seconds: 5000 })).toEqual({
			deviceId: "d1",
			waitSeconds: MAX_WAIT_SECONDS,
		});
		expect(() => parseWaitArgs({ device_id: "a b" })).toThrow("device_id");
		expect(() => parseWaitArgs({ device_id: "d1", wait_seconds: -1 })).toThrow(
			"wait_seconds",
		);
		expect(
			parseWaitArgs({ device_id: "d1", enrollment_id: "e1" }).enrollmentId,
		).toBe("e1");
	});

	it("never overwrites: it numbers the file", async () => {
		expect(numberedFileName("a.zip", 1)).toBe("a.zip");
		expect(numberedFileName("a.zip", 3)).toBe("a (3).zip");
		const used = new Set(["a.zip", "a (2).zip"]);
		expect(await freeFileName("a.zip", async (name) => used.has(name))).toBe(
			"a (3).zip",
		);
	});

	it("lists the commands for the chosen mode", () => {
		const base = {
			file: "flow-like-pi.zip",
			folder: "flow-like-pi",
			host: "pi",
			deferredDownload: false,
		};
		const both = startInstructions({ ...base, mode: "both" });
		expect(both.copy).toBe("scp flow-like-pi.zip user@pi.local:~");
		expect(both.unpack).toEqual([
			"unzip flow-like-pi.zip -d flow-like-pi",
			"cd flow-like-pi",
		]);
		expect(both.variants.map((variant) => variant.mode)).toEqual([
			"binary",
			"docker",
		]);
		expect(
			startInstructions({ ...base, mode: "docker" }).variants[0]?.start,
		).toBe("sh start-docker.sh");
		expect(
			startInstructions({ ...base, mode: "binary", deferredDownload: true })
				.variants[0]?.startNote,
		).toContain("downloads the agent");
	});
});
