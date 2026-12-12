export interface Rankable {
	id: string;
	label: string;
	context?: string;
	description?: string;
	keywords?: readonly string[];
	kindLabel?: string;
}

export interface HighlightPart {
	text: string;
	hit: boolean;
}

const STOP_WORDS = new Set([
	"why",
	"how",
	"what",
	"when",
	"where",
	"which",
	"who",
	"does",
	"did",
	"the",
	"and",
	"for",
	"can",
	"could",
	"should",
	"would",
	"some",
	"this",
	"that",
	"with",
	"not",
	"are",
	"was",
	"about",
	"from",
	"into",
	"have",
	"make",
]);

const QUESTION_START =
	/^(how|what|why|when|where|which|who|can|could|should|would|does|do|did|is|are|explain|help|write|draft|summari[sz]e|tell|wie|was|warum|wann|wo|welche|wer|kann|erkläre|schreib)\b/i;

const WORD_SPLIT = /[^\p{L}\p{N}]+/u;

export function normalize(text: string): string {
	return text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

export function toTerms(query: string): string[] {
	return normalize(query)
		.replace(/[?!.,:;"“”„«»]/g, " ")
		.split(/\s+/)
		.filter(Boolean);
}

/** A sentence someone would rather ask a bot than search for. */
export function isQuestion(query: string): boolean {
	const trimmed = query.trim();
	if (!trimmed) return false;
	return /\?\s*$/.test(trimmed) || QUESTION_START.test(trimmed);
}

function isSubsequence(term: string, text: string): boolean {
	let found = 0;
	for (let i = 0; i < text.length && found < term.length; i++)
		if (text[i] === term[found]) found++;
	return found === term.length;
}

function words(text: string): string[] {
	return text.split(WORD_SPLIT).filter(Boolean);
}

/**
 * Every term has to match somewhere unless `loose`, where one is enough (questions name a few
 * things among many filler words). Label hits outrank anything found only in the context or
 * keywords, so a strong name match never loses to frecency.
 */
export function scoreItem(
	item: Rankable,
	terms: readonly string[],
	loose = false,
): number {
	const label = normalize(item.label);
	const labelWords = words(label);
	const haystackWords = words(
		normalize(
			[
				item.context ?? "",
				item.description ?? "",
				...(item.keywords ?? []),
				item.kindLabel ?? "",
			].join(" "),
		),
	);
	let total = 0;
	for (const term of terms) {
		let value = 0;
		if (label.startsWith(term)) value = 100;
		else if (labelWords.some((word) => word.startsWith(term))) value = 80;
		else if (label.includes(term)) value = 60;
		else if (haystackWords.some((word) => word.startsWith(term))) value = 35;
		else if (!loose && term.length > 2 && isSubsequence(term, label))
			value = 12;
		if (!value && !loose) return 0;
		total += value;
	}
	return total;
}

export function rankItems<T extends Rankable>(
	items: readonly T[],
	query: string,
	options: { loose?: boolean; boost?: (item: T) => number } = {},
): T[] {
	const all = toTerms(query);
	const terms = options.loose
		? all.filter((term) => term.length > 2 && !STOP_WORDS.has(term))
		: all;
	if (terms.length === 0) return [];
	const scored: { item: T; score: number; index: number }[] = [];
	items.forEach((item, index) => {
		const score = scoreItem(item, terms, options.loose);
		if (score > 0)
			scored.push({
				item,
				score: score + (options.boost?.(item) ?? 0),
				index,
			});
	});
	scored.sort((a, b) => b.score - a.score || a.index - b.index);
	return scored.map((entry) => entry.item);
}

/** Splits a label into matched and unmatched runs; a match at a word start wins over one inside a word. */
export function highlightParts(label: string, query: string): HighlightPart[] {
	const terms = toTerms(query);
	if (!label) return [];
	if (terms.length === 0) return [{ text: label, hit: false }];
	const folded = normalize(label);
	const mask = new Array<boolean>(label.length).fill(false);
	const aligned = folded.length === label.length;
	for (const term of terms) {
		if (term.length < 2 && terms.length > 1) continue;
		let index = -1;
		for (let i = 0; i <= folded.length - term.length; i++) {
			if (
				folded.startsWith(term, i) &&
				(i === 0 || WORD_SPLIT.test(folded[i - 1]))
			) {
				index = i;
				break;
			}
		}
		if (index < 0) index = folded.indexOf(term);
		if (index < 0 || !aligned) continue;
		for (let i = index; i < index + term.length; i++) mask[i] = true;
	}
	const parts: HighlightPart[] = [];
	for (let i = 0; i < label.length; i++) {
		const last = parts[parts.length - 1];
		if (last && last.hit === mask[i]) last.text += label[i];
		else parts.push({ text: label[i], hit: mask[i] });
	}
	return parts;
}
