"use client";

import {
	Button,
	type IProfile,
	ProfileTemplatePicker,
	formatImportSummaryMessage,
	guideWelcomeHref,
	useBackend,
	useInvalidateInvoke,
	useQueryClient,
} from "@flow-like/flow-like-ui";
import type { IInstantiateProfileTemplateResponse } from "@flow-like/flow-like-ui/state/backend-state/user-state";
import { useTranslation } from "@flow-like/locales";
import { ArrowRight, Loader2, Sparkles } from "lucide-react";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useState } from "react";
import { useAuth } from "react-oidc-context";
import { toast } from "sonner";
import { onboardingReturnUrl } from "../../lib/return-url";

type CompletedTemplates = ReadonlyMap<
	string,
	IInstantiateProfileTemplateResponse
>;

function exitHref(): string {
	return onboardingReturnUrl(window.location.search) ?? guideWelcomeHref();
}

export default function Onboarding() {
	const { t } = useTranslation("common");
	const auth = useAuth();
	const backend = useBackend();
	const invalidate = useInvalidateInvoke();
	const queryClient = useQueryClient();
	const router = useRouter();

	const [templates, setTemplates] = useState<IProfile[]>([]);
	const [selectedIds, setSelectedIds] = useState<string[]>([]);
	const [completed, setCompleted] = useState<CompletedTemplates>(new Map());
	const [loading, setLoading] = useState(true);
	const [submitting, setSubmitting] = useState(false);
	const [error, setError] = useState<string | null>(null);

	useEffect(() => {
		if (auth.isLoading) return;
		if (!auth.isAuthenticated) {
			router.replace(exitHref());
			return;
		}

		let cancelled = false;
		setLoading(true);
		setError(null);

		void (async () => {
			try {
				const existingProfiles = await backend.userState.getProfiles();
				if (cancelled) return;
				if (existingProfiles.length > 0) {
					router.replace(exitHref());
					return;
				}
				const hubTemplates = (
					(await backend.userState.getProfileTemplates?.()) ?? []
				).filter((template) => Boolean(template.id));
				if (cancelled) return;
				if (hubTemplates.length === 0) {
					router.replace(exitHref());
					return;
				}
				setTemplates(hubTemplates);
				const firstId = hubTemplates[0]?.id;
				if (firstId) setSelectedIds([firstId]);
			} catch (err) {
				if (!cancelled) {
					setError(
						err instanceof Error
							? err.message
							: t(
									"onboarding.loadFailed",
									"We couldn't load the starting profiles. Check your connection and try again.",
								),
					);
				}
			} finally {
				if (!cancelled) setLoading(false);
			}
		})();

		return () => {
			cancelled = true;
		};
	}, [auth.isAuthenticated, auth.isLoading, backend, router, t]);

	const finishOnboarding = useCallback(
		async (activeProfileId?: string) => {
			if (typeof window !== "undefined" && activeProfileId) {
				localStorage.setItem("flow-like-profile-id", activeProfileId);
			}
			await Promise.allSettled([
				invalidate(backend.userState.getProfile, []),
				invalidate(backend.userState.getProfiles, []),
				invalidate(backend.userState.getSettingsProfile, []),
				invalidate(backend.userState.getAllSettingsProfiles, []),
				invalidate(backend.appState.getApps, []),
				backend.botState?.listBots
					? invalidate(backend.botState.listBots, [])
					: Promise.resolve(),
			]);
			await queryClient.invalidateQueries();
			router.replace(exitHref());
		},
		[backend, invalidate, queryClient, router],
	);

	const handleContinue = async () => {
		if (selectedIds.length === 0 || submitting) return;
		const instantiate = backend.userState.instantiateProfileTemplate;
		if (!instantiate) {
			setError(
				t(
					"onboarding.setupUnavailable",
					"Profile template setup is not available on this host.",
				),
			);
			return;
		}
		setSubmitting(true);
		setError(null);
		const done = new Map(completed);
		try {
			for (const templateId of selectedIds) {
				if (done.has(templateId)) continue;
				done.set(templateId, await instantiate({ template_id: templateId }));
				setCompleted(new Map(done));
			}
		} catch (err) {
			const reason =
				err instanceof Error
					? err.message
					: t(
							"onboarding.createFailed",
							"Could not create your selected workspace profiles.",
						);
			setError(
				done.size > 0
					? t(
							"onboarding.partialFailure",
							"Created {{created}} of {{total}} profiles. {{reason}} Try again to finish the rest, or deselect it.",
							{ created: done.size, total: selectedIds.length, reason },
						)
					: reason,
			);
			setSubmitting(false);
			return;
		}

		const results = selectedIds
			.map((id) => done.get(id))
			.filter((result): result is IInstantiateProfileTemplateResponse =>
				Boolean(result),
			);
		if (results.length === 1) {
			toast.success(formatImportSummaryMessage(results[0], t));
		} else if (results.length > 1) {
			toast.success(
				t(
					"onboarding.createdProfiles",
					"Created {{count}} workspace profiles.",
					{
						count: results.length,
						defaultValue_one: "Created {{count}} workspace profile.",
					},
				),
			);
		}
		await finishOnboarding(results[0]?.profile.id);
	};

	const handleStartEmpty = async () => {
		if (submitting || completed.size > 0) return;
		setSubmitting(true);
		setError(null);
		try {
			const created = backend.userState.createEmptyProfile
				? await backend.userState.createEmptyProfile()
				: await backend.userState.getProfile();
			await finishOnboarding(created.id);
		} catch (err) {
			setError(
				err instanceof Error
					? err.message
					: t("onboarding.emptyFailed", "Could not create empty profile."),
			);
			setSubmitting(false);
		}
	};

	const continueLabel = submitting
		? t("onboarding.settingUp", "Setting up…")
		: selectedIds.length > 1
			? t("onboarding.continueCount", "Continue with {{count}} profiles", {
					count: selectedIds.length,
					defaultValue_one: "Continue with {{count}} profile",
				})
			: t("onboarding.continueSelected", "Continue with selected");

	return (
		<div className="relative z-10 mx-auto w-full max-w-4xl py-8">
			<div className="space-y-6 rounded-3xl border bg-card/95 p-6 shadow-xl backdrop-blur sm:p-8">
				<div className="space-y-2">
					<div className="inline-flex items-center gap-2 rounded-full border bg-muted/50 px-3 py-1 text-xs font-medium text-muted-foreground">
						<Sparkles className="h-3.5 w-3.5 text-primary" />
						{t("onboarding.workspaceSetup", "Workspace setup")}
					</div>
					<h1 className="text-2xl font-bold tracking-tight sm:text-3xl">
						{t("onboarding.chooseProfiles", "Choose your starting profiles")}
					</h1>
					<p className="max-w-2xl text-sm text-muted-foreground">
						{t(
							"onboarding.hubProfilesHint",
							"Pick one or more pre-configured profiles from this hub. You can import more profiles or customize your workspace anytime from the sidebar.",
						)}
					</p>
				</div>

				<ProfileTemplatePicker
					mode="multiple"
					templates={templates}
					selectedIds={selectedIds}
					onSelectIds={setSelectedIds}
					loading={loading}
				/>

				{error && (
					<p role="alert" className="text-sm text-destructive">
						{error}
					</p>
				)}

				<div className="flex flex-col-reverse gap-3 border-t pt-5 sm:flex-row sm:items-center sm:justify-between">
					<Button
						type="button"
						variant="ghost"
						disabled={loading || submitting || completed.size > 0}
						onClick={handleStartEmpty}
					>
						{t("onboarding.startEmpty", "Start with an empty profile")}
					</Button>
					<Button
						type="button"
						disabled={loading || submitting || selectedIds.length === 0}
						onClick={handleContinue}
					>
						{submitting ? (
							<Loader2 className="h-4 w-4 animate-spin" />
						) : (
							<ArrowRight className="h-4 w-4" />
						)}
						{continueLabel}
					</Button>
				</div>
			</div>
		</div>
	);
}
