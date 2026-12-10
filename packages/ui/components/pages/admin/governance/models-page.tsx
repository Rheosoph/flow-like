"use client";

import { useTranslation } from "@flow-like/locales";
import { ArrowLeft, Plus, Search } from "lucide-react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { type FormEvent, useCallback, useId, useMemo, useState } from "react";
import { cn } from "../../../../lib/utils";
import { Button } from "../../../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../../../ui/dialog";
import { Input } from "../../../ui/input";
import { Label } from "../../../ui/label";
import { Skeleton } from "../../../ui/skeleton";
import {
	Table,
	TableBody,
	TableCell,
	TableHead,
	TableHeader,
	TableRow,
} from "../../../ui/table";
import {
	QueryErrorState,
	formatCost,
	formatCount,
} from "../admin-usage-shared";
import { useGovModels } from "./api";
import { ApprovalChip } from "./chips";
import {
	ModelApprovalEditor,
	useHostingLabel,
	useMaySeeLabel,
} from "./models-editor";
import { GovCard, GovPageHeader, GovernanceShell } from "./shell";
import type { GovModel } from "./types";

type ModelView = "in_use" | "needs_review" | "restricted" | "all";

const MODEL_VIEWS: readonly ModelView[] = [
	"in_use",
	"needs_review",
	"restricted",
	"all",
];

const VIEW_FILTER: Record<ModelView, (model: GovModel) => boolean> = {
	in_use: (model) => model.projects.length > 0 || model.calls30d > 0,
	needs_review: (model) => model.approval === "needs_review",
	restricted: (model) =>
		model.approval === "restricted" || model.approval === "blocked",
	all: () => true,
};

function matchesSearch(model: GovModel, query: string) {
	if (!query) return true;
	const needle = query.toLowerCase();
	return (
		model.modelId.toLowerCase().includes(needle) ||
		model.provider.toLowerCase().includes(needle)
	);
}

export function GovernanceModelsPage() {
	const { t } = useTranslation("admin");
	const router = useRouter();
	const pathname = usePathname();
	const searchParams = useSearchParams();
	const models = useGovModels();
	const [view, setView] = useState<ModelView>("in_use");
	const [search, setSearch] = useState("");
	const [adding, setAdding] = useState(false);

	const items = useMemo(() => models.data?.items ?? [], [models.data]);
	const counts = useMemo(
		() =>
			Object.fromEntries(
				MODEL_VIEWS.map((id) => [id, items.filter(VIEW_FILTER[id]).length]),
			) as Record<ModelView, number>,
		[items],
	);
	const rows = useMemo(
		() =>
			items.filter(
				(model) =>
					VIEW_FILTER[view](model) && matchesSearch(model, search.trim()),
			),
		[items, view, search],
	);

	const urlKey = searchParams.get("model");
	const selected = useMemo(
		() =>
			(urlKey ? items.find((model) => model.key === urlKey) : undefined) ??
			rows[0],
		[items, rows, urlKey],
	);

	const selectModel = useCallback(
		(key: string) => {
			const params = new URLSearchParams(searchParams.toString());
			params.set("model", key);
			router.replace(`${pathname}?${params.toString()}`, { scroll: false });
		},
		[router, pathname, searchParams],
	);

	const handleAdded = useCallback(
		(model: GovModel) => {
			setAdding(false);
			setView("all");
			selectModel(model.key);
		},
		[selectModel],
	);

	return (
		<GovernanceShell section="models">
			<GovPageHeader
				title={t("govModelsTitle", "Models")}
				description={t(
					"govModelsDescription",
					"Which AI models projects use, and which data each one may see.",
				)}
				actions={
					<Button type="button" onClick={() => setAdding(true)}>
						<Plus aria-hidden="true" />
						{t("govModelsAdd", "Add model")}
					</Button>
				}
			/>

			<div className="flex flex-wrap items-center gap-3">
				<ViewPills view={view} counts={counts} onChange={setView} />
				<div className="relative ml-auto w-full sm:w-64">
					<Search
						aria-hidden="true"
						className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
					/>
					<Input
						type="search"
						value={search}
						onChange={(event) => setSearch(event.target.value)}
						placeholder={t("govModelsSearch", "Search model or provider")}
						aria-label={t("govModelsSearch", "Search model or provider")}
						className="pl-8"
					/>
				</div>
			</div>

			{models.isPending ? (
				<ModelsSkeleton />
			) : models.isError ? (
				<QueryErrorState
					message={
						models.error?.message ||
						t("govModelsLoadFailed", "Models could not be loaded.")
					}
					onRetry={() => void models.refetch()}
					retrying={models.isFetching}
				/>
			) : items.length === 0 ? (
				<GovCard className="px-6 py-10 text-center text-sm text-muted-foreground">
					{t(
						"govModelsEmpty",
						"No project has called a model yet. Models show up here on first use, or add one to approve it ahead of time.",
					)}
				</GovCard>
			) : (
				<div className="grid items-start gap-6 lg:grid-cols-[minmax(0,1fr)_360px]">
					<ModelsTable
						rows={rows}
						selectedKey={selected?.key ?? null}
						onSelect={selectModel}
					/>
					{selected ? (
						<GovCard aria-label={selected.modelId} className="p-5">
							<ModelApprovalEditor model={selected} />
						</GovCard>
					) : null}
				</div>
			)}

			<ModelAddDialog
				open={adding}
				onOpenChange={setAdding}
				models={items}
				onSaved={handleAdded}
				onOpenExisting={(key) => {
					setAdding(false);
					setView("all");
					selectModel(key);
				}}
			/>
		</GovernanceShell>
	);
}

function ViewPills({
	view,
	counts,
	onChange,
}: {
	view: ModelView;
	counts: Record<ModelView, number>;
	onChange: (view: ModelView) => void;
}) {
	const { t } = useTranslation("admin");
	const labels: Record<ModelView, string> = {
		in_use: t("govModelsViewInUse", "In use"),
		needs_review: t("govApprovalNeedsReview", "Needs review"),
		restricted: t("govModelsViewRestricted", "Restricted or blocked"),
		all: t("govModelsViewAll", "All"),
	};
	return (
		<fieldset className="m-0 flex min-w-0 flex-wrap gap-1.5 border-0 p-0">
			<legend className="sr-only">{t("govModelsViews", "Show")}</legend>
			{MODEL_VIEWS.map((id) => {
				const on = id === view;
				return (
					<button
						key={id}
						type="button"
						aria-pressed={on}
						onClick={() => onChange(id)}
						className={cn(
							"inline-flex h-8 items-center gap-1.5 rounded-full border bg-background px-3 text-sm font-medium text-muted-foreground transition-colors hover:text-foreground",
							on &&
								"border-foreground bg-foreground text-background hover:text-background",
						)}
					>
						{labels[id]}
						<span className="tabular-nums opacity-65">{counts[id]}</span>
					</button>
				);
			})}
		</fieldset>
	);
}

function ModelsTable({
	rows,
	selectedKey,
	onSelect,
}: {
	rows: GovModel[];
	selectedKey: string | null;
	onSelect: (key: string) => void;
}) {
	const { t } = useTranslation("admin");
	const hosting = useHostingLabel();
	const maySee = useMaySeeLabel();

	return (
		<GovCard
			aria-label={t("govModelsTitle", "Models")}
			className="min-w-0 overflow-hidden"
		>
			<Table className="min-w-[640px]">
				<TableHeader>
					<TableRow>
						<TableHead>{t("govModelsColModel", "Model")}</TableHead>
						<TableHead>{t("govModelsColApproval", "Approval")}</TableHead>
						<TableHead>{t("govModelsMaySee", "May see")}</TableHead>
						<TableHead className="text-right">
							{t("govModelsColProjects", "Projects")}
						</TableHead>
						<TableHead className="text-right">
							{t("govModelsColSpend", "Spend · 30 d")}
						</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{rows.length === 0 ? (
						<TableRow>
							<TableCell
								colSpan={5}
								className="py-10 text-center text-sm text-muted-foreground"
							>
								{t("govModelsNoMatch", "No model matches this view or search.")}
							</TableCell>
						</TableRow>
					) : (
						rows.map((model) => {
							const on = model.key === selectedKey;
							return (
								<TableRow
									key={model.key}
									data-state={on ? "selected" : undefined}
									className={cn(on && "bg-primary/5")}
								>
									<TableCell>
										<button
											type="button"
											aria-pressed={on}
											onClick={() => onSelect(model.key)}
											className="w-full rounded-sm text-left hover:text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
										>
											<span className="block font-semibold">
												{model.modelId}
											</span>
											<span className="block text-xs text-muted-foreground">
												{model.provider} · {hosting(model.hosted)}
											</span>
										</button>
									</TableCell>
									<TableCell>
										<ApprovalChip approval={model.approval} />
									</TableCell>
									<TableCell className="text-muted-foreground">
										{maySee(model)}
									</TableCell>
									<TableCell className="text-right tabular-nums">
										{formatCount(model.projects.length)}
									</TableCell>
									<TableCell className="text-right tabular-nums">
										{model.spend30dMicros > 0
											? formatCost(model.spend30dMicros)
											: "—"}
									</TableCell>
								</TableRow>
							);
						})
					)}
				</TableBody>
			</Table>
		</GovCard>
	);
}

function ModelsSkeleton() {
	return (
		<div className="grid items-start gap-6 lg:grid-cols-[minmax(0,1fr)_360px]">
			<GovCard className="flex flex-col gap-3 p-4">
				{Array.from({ length: 6 }, (_, index) => (
					// biome-ignore lint/suspicious/noArrayIndexKey: static placeholders
					<Skeleton key={index} className="h-10 w-full" />
				))}
			</GovCard>
			<GovCard className="flex flex-col gap-4 p-5">
				<Skeleton className="h-6 w-40" />
				<Skeleton className="h-9 w-full" />
				<Skeleton className="h-24 w-full" />
				<Skeleton className="h-16 w-full" />
			</GovCard>
		</div>
	);
}

function emptyModel(provider: string, modelId: string): GovModel {
	return {
		key: `${provider}/${modelId}`,
		provider,
		modelId,
		approval: "needs_review",
		allowedData: null,
		posture: "UNKNOWN",
		hosted: true,
		openLicence: false,
		systemicRisk: false,
		note: null,
		inRegistry: false,
		projects: [],
		calls30d: 0,
		spend30dMicros: 0,
		lastSeenAt: null,
		updatedAt: null,
	};
}

function ModelAddDialog({
	open,
	onOpenChange,
	models,
	onSaved,
	onOpenExisting,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	models: GovModel[];
	onSaved: (model: GovModel) => void;
	onOpenExisting: (key: string) => void;
}) {
	const { t } = useTranslation("admin");
	const providerId = useId();
	const modelIdId = useId();
	const providerListId = useId();
	const [provider, setProvider] = useState("");
	const [modelId, setModelId] = useState("");
	const [draft, setDraft] = useState<GovModel | null>(null);

	const providers = useMemo(
		() => [...new Set(models.map((model) => model.provider))].sort(),
		[models],
	);
	const existing = useMemo(() => {
		const p = provider.trim().toLowerCase();
		const m = modelId.trim().toLowerCase();
		if (!p || !m) return undefined;
		return models.find(
			(model) =>
				model.provider.toLowerCase() === p && model.modelId.toLowerCase() === m,
		);
	}, [models, provider, modelId]);

	const handleOpenChange = useCallback(
		(next: boolean) => {
			if (!next) {
				setProvider("");
				setModelId("");
				setDraft(null);
			}
			onOpenChange(next);
		},
		[onOpenChange],
	);

	const handleNext = useCallback(
		(event: FormEvent<HTMLFormElement>) => {
			event.preventDefault();
			if (existing) return;
			const p = provider.trim();
			const m = modelId.trim();
			if (p && m) setDraft(emptyModel(p, m));
		},
		[existing, provider, modelId],
	);

	const handleSaved = useCallback(
		(model: GovModel) => {
			handleOpenChange(false);
			onSaved(model);
		},
		[handleOpenChange, onSaved],
	);

	return (
		<Dialog open={open} onOpenChange={handleOpenChange}>
			<DialogContent className="sm:max-w-md">
				<DialogHeader>
					<DialogTitle>{t("govModelsAdd", "Add model")}</DialogTitle>
					<DialogDescription>
						{t(
							"govModelsAddDescription",
							"Approve a model before any project calls it.",
						)}
					</DialogDescription>
				</DialogHeader>
				{draft ? (
					<div className="flex flex-col gap-4">
						<ModelApprovalEditor model={draft} isNew onSaved={handleSaved} />
						<Button
							type="button"
							variant="ghost"
							size="sm"
							className="self-start"
							onClick={() => setDraft(null)}
						>
							<ArrowLeft aria-hidden="true" />
							{t("govModelsAddBack", "Change provider or model")}
						</Button>
					</div>
				) : (
					<form onSubmit={handleNext} className="flex flex-col gap-4">
						<div className="flex flex-col gap-1.5">
							<Label htmlFor={providerId}>
								{t("govModelsProvider", "Provider")}
							</Label>
							<Input
								id={providerId}
								list={providerListId}
								value={provider}
								onChange={(event) => setProvider(event.target.value)}
								placeholder={t("govModelsProviderPlaceholder", "e.g. openai")}
								autoComplete="off"
								required
							/>
							<datalist id={providerListId}>
								{providers.map((name) => (
									<option key={name} value={name} />
								))}
							</datalist>
						</div>
						<div className="flex flex-col gap-1.5">
							<Label htmlFor={modelIdId}>
								{t("govModelsModelId", "Model id")}
							</Label>
							<Input
								id={modelIdId}
								value={modelId}
								onChange={(event) => setModelId(event.target.value)}
								placeholder={t("govModelsModelIdPlaceholder", "e.g. gpt-4o")}
								autoComplete="off"
								required
							/>
							<p className="text-xs text-muted-foreground">
								{t(
									"govModelsModelIdHelp",
									"Exactly as the project sends it to the provider.",
								)}
							</p>
						</div>
						{existing ? (
							<div className="flex flex-wrap items-center gap-2 rounded-lg border bg-muted/50 px-3 py-2 text-sm">
								<span className="flex-1">
									{t("govModelsAlreadyListed", "This model is already listed.")}
								</span>
								<Button
									type="button"
									variant="outline"
									size="sm"
									onClick={() => {
										handleOpenChange(false);
										onOpenExisting(existing.key);
									}}
								>
									{t("govModelsOpenExisting", "Open it")}
								</Button>
							</div>
						) : null}
						<DialogFooter>
							<Button
								type="submit"
								disabled={!provider.trim() || !modelId.trim() || !!existing}
							>
								{t("govModelsAddNext", "Next")}
							</Button>
						</DialogFooter>
					</form>
				)}
			</DialogContent>
		</Dialog>
	);
}
