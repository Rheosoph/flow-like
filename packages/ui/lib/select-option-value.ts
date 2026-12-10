// Radix Select reserves "" for "no selection", so an empty option rides on a sentinel.
const EMPTY_OPTION = "__flow_like_empty_option__";

export function toSelectOption(option: string): string {
	return option === "" ? EMPTY_OPTION : option;
}

export function fromSelectOption(value: string): string {
	return value === EMPTY_OPTION ? "" : value;
}

export function toSelectValue(
	value: unknown,
	options: readonly unknown[] | null | undefined,
): string {
	if (value === undefined || value === null) return "";
	const text = String(value);
	return text === "" && options?.includes("") ? EMPTY_OPTION : text;
}
