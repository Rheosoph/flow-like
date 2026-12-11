import { useEffect, useState } from "react";
import { translationsCommon } from "../i18n/locales/pages/common";

type Lang =
	| "en"
	| "de"
	| "es"
	| "fr"
	| "zh"
	| "ja"
	| "ko"
	| "pt"
	| "it"
	| "nl"
	| "sv";

function useTranslation() {
	const [lang, setLang] = useState<Lang>("en");

	useEffect(() => {
		if (typeof window === "undefined") return;
		const path = window.location.pathname;
		const langs: Lang[] = [
			"de",
			"es",
			"fr",
			"zh",
			"ja",
			"ko",
			"pt",
			"it",
			"nl",
			"sv",
		];
		for (const l of langs) {
			if (path.startsWith(`/${l}/`) || path === `/${l}`) {
				setLang(l);
				return;
			}
		}
		setLang("en");
	}, []);

	const t = (key: string): string => {
		return translationsCommon[lang]?.[key] ?? translationsCommon.en[key] ?? key;
	};

	return { t };
}

export function Footer() {
	const { t } = useTranslation();

	return (
		<footer className="w-full flex flex-row flex-wrap items-center absolute bottom-0 left-0 right-0 min-h-10 z-20 bg-transparent justify-start px-2 py-2 gap-2">
			<a href="/eula">
				<small>{t("footer.eula")}</small>
			</a>
			<a href="/privacy-policy">
				<small>{t("footer.privacy")}</small>
			</a>
			<a
				href="https://app.eu.vanta.com/rheosoph.com/trust/6m0qz76rggk0fr9ete3k4"
				target="_blank"
				rel="noreferrer"
			>
				<small>{t("footer.trustCenter")}</small>
			</a>
			<a href="/legal-notice">
				<small>{t("footer.legal")}</small>
			</a>
			<a href="/data-deletion">
				<small>{t("footer.dataDeletion")}</small>
			</a>
		</footer>
	);
}
