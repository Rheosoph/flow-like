import { describe, expect, test } from "bun:test";
import { QueryClient } from "@tanstack/react-query";
import type { IBoard } from "../schema/flow/board";
import { markBoardSnapshot } from "./identity";
import { setSnapshotQueryData, shareQueryData } from "./query";

describe("board snapshot query sharing", () => {
	test("ordinary data retains deep structural sharing", () => {
		const first = { items: [{ id: "one" }] };
		expect(shareQueryData(first, { items: [{ id: "one" }] })).toBe(first);
	});

	test("a refetch that only re-signed an avatar keeps the cached data", () => {
		const signed = (date: string) =>
			`https://bucket.s3.eu-west-1.amazonaws.com/media/users/u/a.webp?X-Amz-Date=${date}&X-Amz-Expires=86400&X-Amz-Signature=${date}`;
		const stamp = (offsetMs: number) =>
			new Date(Date.now() + offsetMs)
				.toISOString()
				.replace(/[-:]/g, "")
				.replace(/\.\d{3}/, "");
		const first = shareQueryData(undefined, {
			sub: "u",
			avatar_url: signed(stamp(0)),
		});
		const next = { sub: "u", avatar_url: signed(stamp(60_000)) };
		expect(shareQueryData(first, next)).toBe(first);
	});

	test("incremental snapshots bypass graph enumeration and keep their exact identity", () => {
		const nodes = new Proxy(
			{},
			{
				ownKeys() {
					throw new Error("graph should not be traversed");
				},
			},
		);
		const first = markBoardSnapshot({ nodes } as IBoard);
		const second = markBoardSnapshot({ nodes, name: "Edited" } as IBoard);
		expect(shareQueryData(first, second)).toBe(second);
		const client = new QueryClient({
			defaultOptions: { queries: { gcTime: Number.POSITIVE_INFINITY } },
		});
		const key = ["getBoard", "app", "board"];
		try {
			setSnapshotQueryData(client, key, first);
			expect(client.getQueryData<IBoard>(key)).toBe(first);
			setSnapshotQueryData(client, key, second);
			expect(client.getQueryData<IBoard>(key)).toBe(second);
		} finally {
			client.clear();
		}
	});
});
