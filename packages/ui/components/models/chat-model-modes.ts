import { isLocalLlmModel } from "../../lib/bit/local-model-filter";
import { bitPrice, priceValue } from "../../lib/bit/model-pricing";
import { bitRating } from "../../lib/bit/model-rating";
import type { IBit } from "../../lib/schema/bit/bit";

export type ChatModelModeId = "auto" | "fast" | "thorough" | "device";

/** Every mode in menu order; a mode without a model is left out of the menu. */
export const CHAT_MODEL_MODE_IDS: readonly ChatModelModeId[] = [
	"auto",
	"fast",
	"thorough",
	"device",
];

/** The model each mode stands for, or null where the profile has none that fits. */
export type ChatModelModeModels = Readonly<
	Record<ChatModelModeId, IBit | null>
>;

/** What the chat model selection holds: one of the modes, or a model picked by name. */
export type ChatModelChoice =
	| { readonly kind: "mode"; readonly mode: ChatModelModeId }
	| { readonly kind: "model"; readonly modelId: string };

/** The lowest rating tier ("fair") a model needs to stand for Fast when ratings exist. */
const FAST_MAX_TIER = 3;

/** Runs in a llama.cpp or MLX runtime on this computer, so nothing leaves it. */
export function runsOnThisDevice(bit: IBit): boolean {
	return isLocalLlmModel(bit);
}

function ratingScore(bit: IBit): number | null {
	return bitRating(bit)?.score ?? null;
}

function outputSpeed(bit: IBit): number | null {
	const speed = bit.model_evaluation?.median_output_tokens_per_second;
	return typeof speed === "number" && Number.isFinite(speed) && speed > 0
		? speed
		: null;
}

function priceOf(bit: IBit): number | null {
	return priceValue(bitPrice(bit, runsOnThisDevice(bit) ? "local" : "hosted"));
}

function nameOf(bit: IBit): string {
	return bit.meta?.en?.name ?? bit.id;
}

function first<T>(items: readonly T[], compare: (a: T, b: T) => number) {
	return items.length ? [...items].sort(compare)[0] : null;
}

/** The best rated model; null when none is rated. */
function highestRated(pool: readonly IBit[]): IBit | null {
	return first(
		pool.filter((bit) => ratingScore(bit) !== null),
		(a, b) =>
			(ratingScore(b) ?? 0) - (ratingScore(a) ?? 0) ||
			(priceOf(a) ?? Number.POSITIVE_INFINITY) -
				(priceOf(b) ?? Number.POSITIVE_INFINITY) ||
			nameOf(a).localeCompare(nameOf(b)),
	);
}

/**
 * The quickest model rated at least fair (any model when none is rated): the highest measured
 * output speed, else the lowest price. Null when the pool has neither figure.
 */
function quickest(pool: readonly IBit[]): IBit | null {
	const fair = pool.filter(
		(bit) =>
			(bitRating(bit)?.tier ?? Number.POSITIVE_INFINITY) <= FAST_MAX_TIER,
	);
	const candidates = fair.length ? fair : pool;
	const measured = candidates.filter((bit) => outputSpeed(bit) !== null);
	if (measured.length) {
		return first(
			measured,
			(a, b) =>
				(outputSpeed(b) ?? 0) - (outputSpeed(a) ?? 0) ||
				(priceOf(a) ?? Number.POSITIVE_INFINITY) -
					(priceOf(b) ?? Number.POSITIVE_INFINITY) ||
				nameOf(a).localeCompare(nameOf(b)),
		);
	}
	return first(
		candidates.filter((bit) => priceOf(bit) !== null),
		(a, b) =>
			(priceOf(a) ?? 0) - (priceOf(b) ?? 0) ||
			(ratingScore(b) ?? -1) - (ratingScore(a) ?? -1) ||
			nameOf(a).localeCompare(nameOf(b)),
	);
}

/**
 * The model behind each mode, from the chat models the profile can use here (in the order the chat
 * selection falls back through):
 * - Auto: no override, so the first model, the one the selection falls back to.
 * - Thorough: the best rated model that runs elsewhere.
 * - Fast: of the other models that run elsewhere, the fastest (else cheapest) rated at least fair.
 * - On this device: the best rated model that runs on this computer, else the first such model.
 */
export function deriveChatModelModes(
	models: readonly IBit[],
): ChatModelModeModels {
	const remote = models.filter((bit) => !runsOnThisDevice(bit));
	const local = models.filter(runsOnThisDevice);
	const thorough = highestRated(remote);
	const fast = quickest(remote.filter((bit) => bit.id !== thorough?.id));
	return {
		auto: models[0] ?? null,
		fast,
		thorough,
		device: highestRated(local) ?? local[0] ?? null,
	};
}

export interface ChatModelChoiceInput {
	/** The selection uses the profile's models, not an agent account's. */
	readonly usesProfileModels: boolean;
	/** The person chose a model; without a choice the selection follows the profile (Auto). */
	readonly overridden: boolean;
	readonly selectedModelId: string;
	/** The mode last picked in the menu, which wins when two modes share a model. */
	readonly pickedMode: ChatModelModeId | null;
	readonly models: ChatModelModeModels;
}

/** Which mode, if any, the current chat model selection is. */
export function resolveChatModelChoice({
	usesProfileModels,
	overridden,
	selectedModelId,
	pickedMode,
	models,
}: ChatModelChoiceInput): ChatModelChoice {
	if (!usesProfileModels) return { kind: "model", modelId: selectedModelId };
	if (!overridden) return { kind: "mode", mode: "auto" };
	if (
		pickedMode &&
		pickedMode !== "auto" &&
		models[pickedMode]?.id === selectedModelId
	)
		return { kind: "mode", mode: pickedMode };
	const mode = CHAT_MODEL_MODE_IDS.find(
		(id) => id !== "auto" && models[id]?.id === selectedModelId,
	);
	return mode
		? { kind: "mode", mode }
		: { kind: "model", modelId: selectedModelId };
}

export function parseChatModelModeId(
	value: string | null | undefined,
): ChatModelModeId | null {
	return CHAT_MODEL_MODE_IDS.find((id) => id === value) ?? null;
}
