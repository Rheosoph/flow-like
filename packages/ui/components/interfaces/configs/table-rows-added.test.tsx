import { expect, test } from "bun:test";
import { tableChoices } from "./table-rows-added";

test("the tables of the app are offered sorted", () => {
	expect(tableChoices(["orders", "audit", "customers"], "")).toEqual([
		"audit",
		"customers",
		"orders",
	]);
});

test("a saved table stays selectable after it left the list", () => {
	expect(tableChoices(["orders"], "archived")).toEqual(["archived", "orders"]);
	expect(tableChoices(undefined, "archived")).toEqual(["archived"]);
	expect(tableChoices(["orders"], "orders")).toEqual(["orders"]);
});

test("nothing is offered before the tables load", () => {
	expect(tableChoices(undefined, "")).toEqual([]);
});
