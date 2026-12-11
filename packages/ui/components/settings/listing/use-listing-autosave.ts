"use client";

import { useTranslation } from "@flow-like/locales";
import { isEqual } from "lodash-es";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import type { IApp, IMetadata } from "../../../lib";
import { useBackend } from "../../../state/backend-state";

export type ListingSaveState = "idle" | "saving" | "saved" | "error";

/**
 * The fields Listing owns. Metadata writes are `WriteMeta`, app-row writes are
 * `Owner`; a save sends only the half that changed, so an editor who may write
 * one half is never refused for the other.
 */
const METADATA_FIELDS = [
	"name",
	"description",
	"long_description",
	"tags",
	"website",
	"docs_url",
	"support_url",
] as const satisfies readonly (keyof IMetadata)[];

const APP_FIELDS = [
	"app_type",
	"primary_category",
	"secondary_category",
	"version",
	"changelog",
] as const satisfies readonly (keyof IApp)[];

export interface ListingPatch {
	app?: Partial<Pick<IApp, (typeof APP_FIELDS)[number]>>;
	meta?: Partial<Pick<IMetadata, (typeof METADATA_FIELDS)[number]>>;
}

export interface ListingAutosave {
	draftApp: IApp | undefined;
	draftMetadata: IMetadata | undefined;
	/** Edit the draft. `commit` saves right away, as a select or tag does. */
	edit: (patch: ListingPatch, commit?: boolean) => void;
	/** Save whatever differs from the server, as a text field does on blur. */
	commit: () => void;
	saveState: ListingSaveState;
}

function changedKeys<T extends object, K extends keyof T>(
	fields: readonly K[],
	draft: T,
	server: T,
): K[] {
	return fields.filter((key) => !isEqual(draft[key], server[key]));
}

/**
 * Listing saves as you go, the way the store page switches always have: no
 * Save button, one "Saved" mark. Saves are serialised, each one diffs the draft
 * against the server copy, and a blank name is never written.
 */
export function useListingAutosave(
	appId: string,
	app: IApp | undefined,
	metadata: IMetadata | undefined,
	permissions: { canWriteMeta: boolean; canWriteApp: boolean },
	onSaved: () => Promise<void> | void,
): ListingAutosave {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const [draftApp, setDraftApp] = useState<IApp | undefined>();
	const [draftMetadata, setDraftMetadata] = useState<IMetadata | undefined>();
	const [saveState, setSaveState] = useState<ListingSaveState>("idle");

	const seededFor = useRef<string | null>(null);
	const draftRef = useRef<{ app?: IApp; meta?: IMetadata }>({});
	const serverRef = useRef<{ app?: IApp; meta?: IMetadata }>({});
	const inflight = useRef(false);
	const rerun = useRef(false);
	const mounted = useRef(true);

	serverRef.current = { app, meta: metadata };

	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
		};
	}, []);

	useEffect(() => {
		if (!app || !metadata) return;
		if (seededFor.current === appId) return;
		seededFor.current = appId;
		draftRef.current = { app, meta: metadata };
		setDraftApp(app);
		setDraftMetadata(metadata);
	}, [appId, app, metadata]);

	const save = useCallback(async () => {
		if (inflight.current) {
			rerun.current = true;
			return;
		}
		const { app: server, meta: serverMeta } = serverRef.current;
		const { app: draft, meta: draftMeta } = draftRef.current;
		if (!server || !serverMeta || !draft || !draftMeta) return;

		const metaKeys = changedKeys(METADATA_FIELDS, draftMeta, serverMeta).filter(
			(key) => key !== "name" || draftMeta.name.trim().length > 0,
		);
		const appKeys = changedKeys(APP_FIELDS, draft, server);
		const allowedMeta = permissions.canWriteMeta ? metaKeys : [];
		const allowedApp = permissions.canWriteApp ? appKeys : [];
		if (allowedMeta.length === 0 && allowedApp.length === 0) return;

		inflight.current = true;
		if (mounted.current) setSaveState("saving");
		try {
			if (allowedMeta.length > 0) {
				const next: IMetadata = { ...serverMeta };
				for (const key of allowedMeta) {
					(next as unknown as Record<string, unknown>)[key] = draftMeta[key];
				}
				await backend.appState.pushAppMeta(appId, next);
			}
			if (allowedApp.length > 0) {
				const next: IApp = { ...server };
				for (const key of allowedApp) {
					(next as unknown as Record<string, unknown>)[key] = draft[key];
				}
				await backend.appState.updateApp(next);
			}
			await onSaved();
			if (mounted.current) setSaveState("saved");
		} catch (error) {
			if (mounted.current) setSaveState("error");
			toast.error(
				error instanceof Error
					? error.message
					: t("couldNotSaveTheListing", "Could not save the listing"),
			);
		} finally {
			inflight.current = false;
			if (rerun.current) {
				rerun.current = false;
				void save();
			}
		}
	}, [appId, backend.appState, onSaved, permissions, t]);

	const edit = useCallback(
		(patch: ListingPatch, commit = false) => {
			const { app: draft, meta: draftMeta } = draftRef.current;
			if (!draft || !draftMeta) return;
			const nextApp = patch.app ? { ...draft, ...patch.app } : draft;
			const nextMeta = patch.meta ? { ...draftMeta, ...patch.meta } : draftMeta;
			draftRef.current = { app: nextApp, meta: nextMeta };
			setDraftApp(nextApp);
			setDraftMetadata(nextMeta);
			if (commit) void save();
		},
		[save],
	);

	const commit = useCallback(() => {
		void save();
	}, [save]);

	return { draftApp, draftMetadata, edit, commit, saveState };
}
