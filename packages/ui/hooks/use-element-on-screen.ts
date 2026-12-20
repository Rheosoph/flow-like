import { useEffect, useState } from "react";

const documentVisible = () => document.visibilityState !== "hidden";

/** Reports whether `element` intersects the viewport of a visible document, once known and on every change. */
export function watchElementOnScreen(
	element: Element,
	onChange: (onScreen: boolean) => void,
): () => void {
	let intersecting: boolean | null =
		typeof IntersectionObserver === "undefined" ? true : null;
	const update = () => {
		if (intersecting !== null) onChange(intersecting && documentVisible());
	};
	const observer =
		typeof IntersectionObserver === "undefined"
			? null
			: new IntersectionObserver((entries) => {
					const last = entries.at(-1);
					if (!last) return;
					intersecting = last.isIntersecting;
					update();
				});
	observer?.observe(element);
	document.addEventListener("visibilitychange", update);
	update();
	return () => {
		observer?.disconnect();
		document.removeEventListener("visibilitychange", update);
	};
}

/** Whether `element` intersects the viewport of a visible document. `null` is never on screen and watches nothing. */
export function useElementOnScreen(element: Element | null): boolean {
	const [onScreen, setOnScreen] = useState(false);

	useEffect(() => {
		if (!element) {
			setOnScreen(false);
			return;
		}
		return watchElementOnScreen(element, setOnScreen);
	}, [element]);

	return onScreen;
}
