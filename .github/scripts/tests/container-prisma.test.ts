import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const root = new URL("../../../", import.meta.url);
const api = JSON.parse(
	readFileSync(new URL("packages/api/package.json", root), "utf8"),
);
const apiRange = api.devDependencies?.prisma ?? api.dependencies?.prisma;

describe("container migration Prisma compatibility", () => {
	for (const directory of [
		"apps/backend/aws/migration",
		"apps/backend/azure/migration",
		"apps/backend/gcp/migration",
		// Kubernetes installs this same frozen dependency graph.
		"apps/backend/docker-compose/db-init",
	]) {
		test(`${directory} installs a Prisma version compatible with the API schema`, () => {
			const manifest = JSON.parse(
				readFileSync(new URL(`${directory}/package.json`, root), "utf8"),
			);
			const lock = readFileSync(new URL(`${directory}/bun.lock`, root), "utf8");
			const versions = [...lock.matchAll(/"prisma":\s*\[\s*"prisma@([^"]+)"/g)];
			expect(versions).toHaveLength(1);
			const version = versions[0][1];
			expect(Bun.semver.satisfies(version, manifest.dependencies.prisma)).toBe(
				true,
			);
			expect(Bun.semver.satisfies(version, apiRange)).toBe(true);
		});
	}
});
