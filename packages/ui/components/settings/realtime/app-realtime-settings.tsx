"use client";

import { useTranslation } from "@flow-like/locales";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { PlusIcon } from "lucide-react";
import { useState } from "react";
import { z } from "zod";
import { apiErrorMessage } from "../../../lib/api-error";
import { getApiOrigin } from "../../../lib/api-url";
import { listAppPackageWidgets } from "../../../lib/package-widgets";
import { useBackend } from "../../../state/backend-state";
import { Badge } from "../../ui/badge";
import { Button } from "../../ui/button";
import { Card } from "../../ui/card";
import { Checkbox } from "../../ui/checkbox";
import {
	Dialog,
	DialogBody,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../../ui/dialog";
import { Input } from "../../ui/input";
import { Label } from "../../ui/label";
import { Skeleton } from "../../ui/skeleton";
import { Textarea } from "../../ui/textarea";

const audienceSchema = z.discriminatedUnion("type", [
	z.strictObject({ type: z.literal("personal") }),
	z.strictObject({ type: z.literal("members") }),
	z.strictObject({ type: z.literal("role"), id: z.string().min(1) }),
	z.strictObject({
		type: z.literal("session"),
		members: z.array(z.string().min(1)).min(1).max(128),
	}),
]);

// Preserve every binding on a full-policy update. A newer server's fields must never be dropped.
const resourceSchema = z.strictObject({
	name: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
	kind: z.enum(["channel", "room"]),
	audience: audienceSchema,
	widgets: z
		.array(
			z.strictObject({
				packageId: z.string().min(1),
				packageVersion: z.string().min(1),
				widgetId: z.string().min(1),
				publish: z.boolean().default(false),
			}),
		)
		.min(1)
		.max(32),
	publisherEvents: z.array(z.string().min(1)).max(32).default([]),
});
const policySchema = z.strictObject({
	revision: z.string(),
	resources: z.array(resourceSchema).max(64),
});
type Resource = z.infer<typeof resourceSchema>;
type Binding = Resource["widgets"][number];
type Policy = z.infer<typeof policySchema>;
type Editor = { base: Policy; index: number; resource: Resource };

function bindingKey(w: Binding) {
	return JSON.stringify([w.packageId, w.packageVersion, w.widgetId]);
}

function ResourceFields({
	appId,
	accountId,
	resource,
	update,
}: Readonly<{
	appId: string;
	accountId: string;
	resource: Resource;
	update: (change: Partial<Resource>) => void;
}>) {
	const { t } = useTranslation("settings");
	const backend = useBackend();
	const scope = [appId, "realtime", getApiOrigin(backend.profile), accountId];
	const widgets = useQuery({
		queryKey: ["app-package-widgets", ...scope],
		queryFn: () =>
			listAppPackageWidgets(
				{
					listPackages: backend.appState.listPackages?.bind(backend.appState),
					getPackage: (id, app) => backend.registryState.getPackage(id, app),
				},
				appId,
				{ strict: true },
			),
		staleTime: 0,
		retry: false,
	});
	const { kind, audience, publisherEvents } = resource;
	const events = useQuery({
		queryKey: ["getEvents", ...scope],
		queryFn: () => backend.eventState.getEvents(appId),
		enabled: kind === "channel",
	});
	const roles = useQuery({
		queryKey: ["getRoles", ...scope],
		queryFn: () => backend.roleState.getRoles(appId),
		enabled: audience.type === "role",
	});
	const choices = new Map<
		string,
		{ binding: Binding; canPublish: boolean; label: string }
	>();
	for (const { packageId, packageVersion, widget } of widgets.data ?? []) {
		const caps = widget.contract.capabilities;
		if (
			!caps ||
			(kind === "room" ? caps.realtimePeers !== true : caps.realtime !== true)
		)
			continue;
		const binding = {
			packageId,
			packageVersion,
			widgetId: widget.id,
			publish: false,
		};
		choices.set(bindingKey(binding), {
			binding,
			canPublish: caps.realtimePublish === true,
			label: widget.name,
		});
	}
	// Keep older versions visible until an admin explicitly removes them.
	for (const binding of resource.widgets) {
		const key = bindingKey(binding);
		if (!choices.has(key))
			choices.set(key, {
				binding,
				canPublish: false,
				label: t("realtime.unavailable", "Unavailable version"),
			});
	}
	const eventNames = new Map(
		(events.data ?? []).map((event) => [event.id, event.name]),
	);
	for (const id of publisherEvents)
		if (!eventNames.has(id)) eventNames.set(id, id);
	const selectClass =
		"h-9 w-full rounded-md border border-input bg-background px-2 text-sm";
	return (
		<>
			<Label className="grid gap-1.5">
				{t("realtime.name", "Name")}
				<Input
					value={resource.name}
					onChange={(event) => update({ name: event.target.value })}
					maxLength={64}
					placeholder={kind === "channel" ? "order_updates" : "whiteboard"}
				/>
			</Label>
			<Label className="grid gap-1.5">
				{t("realtime.audience", "Audience")}
				<select
					className={selectClass}
					value={audience.type}
					onChange={(event) => {
						const type = event.target.value;
						if (type === "session") update({ audience: { type, members: [] } });
						if (type === "role") update({ audience: { type, id: "" } });
						if (type === "members" || type === "personal")
							update({ audience: { type } });
					}}
				>
					<option value="personal">
						{t("realtime.personal", "Separate for each member")}
					</option>
					<option value="members">
						{t("realtime.members", "All project members")}
					</option>
					<option value="role">
						{t("realtime.role", "Members with one role")}
					</option>
					<option value="session">
						{t("realtime.session", "Selected members")}
					</option>
				</select>
			</Label>
			{audience.type === "role" && (
				<Label className="grid gap-1.5">
					{t("realtime.roleLabel", "Role")}
					<select
						className={selectClass}
						value={audience.id}
						onChange={(event) =>
							update({ audience: { type: "role", id: event.target.value } })
						}
					>
						<option value="" disabled>
							{t("realtime.chooseRole", "Choose a role")}
						</option>
						{audience.id &&
							!roles.data?.[1].some((r) => r.id === audience.id) && (
								<option value={audience.id}>{audience.id}</option>
							)}
						{roles.data?.[1].map((role) => (
							<option key={role.id} value={role.id}>
								{role.name}
							</option>
						))}
					</select>
					{roles.isError && (
						<span role="alert">
							{t(
								"realtime.rolesFailed",
								"Could not load roles. Reopen this form to retry.",
							)}
						</span>
					)}
				</Label>
			)}
			{audience.type === "session" && (
				<Label className="grid gap-1.5">
					{t("realtime.memberIds", "Member IDs, one per line")}
					<Textarea
						value={audience.members.join("\n")}
						onChange={(event) =>
							update({
								audience: {
									type: "session",
									members: event.target.value.split("\n"),
								},
							})
						}
					/>
				</Label>
			)}
			<fieldset className="grid min-w-0 gap-2">
				<legend className="mb-1.5 font-medium">
					{t("realtime.widgets", "Allowed widgets")}
				</legend>
				{kind === "room" && (
					<p className="text-xs text-muted-foreground">
						{t(
							"realtime.peerPrivacy",
							"Members in this room can exchange data directly. Their browsers may reveal IP addresses to one another.",
						)}
					</p>
				)}
				{widgets.isError && (
					<p role="alert">
						{t(
							"realtime.widgetsFailed",
							"Could not load package widgets. Check the installed packages and reopen this form.",
						)}
					</p>
				)}
				{!widgets.isError && !choices.size && (
					<p className="text-sm text-muted-foreground">
						{widgets.isLoading
							? t("realtime.loading", "Loading widgets…")
							: kind === "room"
								? t(
										"realtime.noPeers",
										"Add a package with a widget that declares realtimePeers to use a room.",
									)
								: t(
										"realtime.noWidgets",
										"Add a package with a widget that declares realtime to use a channel.",
									)}
					</p>
				)}
				{[...choices].map(([key, { binding, label, canPublish }]) => {
					const selected = resource.widgets.find((w) => bindingKey(w) === key);
					const other = resource.widgets.filter((w) => bindingKey(w) !== key);
					const identity = `${binding.packageId}@${binding.packageVersion} / ${binding.widgetId}`;
					return (
						<div
							key={key}
							className="flex flex-wrap items-center justify-between gap-2 rounded-md border p-3"
						>
							<Label className="flex min-w-0 items-center gap-2">
								<Checkbox
									aria-label={identity}
									checked={!!selected}
									onCheckedChange={(checked) =>
										update({ widgets: checked ? [...other, binding] : other })
									}
								/>
								<span className="wrap-anywhere">
									{label}
									<span className="block text-xs text-muted-foreground">
										{identity}
									</span>
								</span>
							</Label>
							{kind === "channel" && (canPublish || selected?.publish) && (
								<Label className="flex items-center gap-2">
									<Checkbox
										aria-label={t(
											"realtime.publishAs",
											"Allow {{widget}} to publish",
											{ widget: identity },
										)}
										disabled={!selected}
										checked={selected?.publish ?? false}
										onCheckedChange={(checked) =>
											update({
												widgets: resource.widgets.map((w) =>
													w === selected
														? { ...w, publish: checked === true }
														: w,
												),
											})
										}
									/>
									{t("realtime.publish", "Publish")}
								</Label>
							)}
						</div>
					);
				})}
			</fieldset>
			{kind === "channel" && (
				<fieldset className="grid min-w-0 gap-2">
					<legend className="mb-1.5 font-medium">
						{t("realtime.events", "Workflow publishers")}
					</legend>
					<p className="text-xs text-muted-foreground">
						{t(
							"realtime.eventsHelp",
							"Selected Events can use Publish Realtime Message in server runs. A channel can reach up to 128 members.",
						)}
					</p>
					{events.isError && (
						<p role="alert">
							{t(
								"realtime.eventsFailed",
								"Could not load Events. Reopen this form to retry.",
							)}
						</p>
					)}
					{[...eventNames].map(([id, name]) => (
						<Label key={id} className="flex min-w-0 items-center gap-2">
							<Checkbox
								aria-label={name}
								checked={publisherEvents.includes(id)}
								onCheckedChange={(checked) =>
									update({
										publisherEvents: checked
											? [...publisherEvents, id]
											: publisherEvents.filter((item) => item !== id),
									})
								}
							/>
							<span className="wrap-anywhere">
								{name}
								{id !== name && (
									<span className="ml-2 text-xs text-muted-foreground">
										{id}
									</span>
								)}
							</span>
						</Label>
					))}
				</fieldset>
			)}
		</>
	);
}

export function AppRealtimeSettings({
	appId,
	accountId,
}: Readonly<{ appId: string; accountId: string }>) {
	const { t } = useTranslation("settings");
	const { registryState, profile } = useBackend();
	const client = useQueryClient();
	const queryKey = [
		"app-realtime-policy",
		getApiOrigin(profile),
		accountId,
		appId,
	];
	const load = async () =>
		policySchema.parse(await registryState.getAppRealtimePolicy?.(appId));
	const policy = useQuery({
		queryKey,
		queryFn: load,
		retry: false,
		meta: { persist: false },
	});
	const [editor, setEditor] = useState<Editor>();
	const [removing, setRemoving] = useState(false);
	const [pending, setPending] = useState(false);
	const [error, setError] = useState("");
	const close = () => {
		setEditor(undefined);
		setRemoving(false);
		setError("");
	};
	const save = async () => {
		if (!editor || pending || !registryState.putAppRealtimePolicy) return;
		const { base, index, resource } = editor;
		const next = base.resources.slice();
		if (removing) next.splice(index, 1);
		else next[index] = resource;
		setPending(true);
		setError("");
		try {
			const latest = await load();
			if (latest.revision !== base.revision) {
				client.setQueryData(queryKey, latest);
				setError(
					t(
						"realtime.changed",
						"Another admin changed realtime access. Close this form and review the updated settings.",
					),
				);
				return;
			}
			const saved = await registryState.putAppRealtimePolicy(appId, {
				revision: base.revision,
				resources: next,
			});
			client.setQueryData(queryKey, policySchema.parse(saved));
			close();
		} catch (cause) {
			void policy.refetch();
			setError(
				apiErrorMessage(
					cause,
					t(
						"realtime.saveFailed",
						"Could not save realtime access. Check your connection and try again.",
					),
				),
			);
		} finally {
			setPending(false);
		}
	};
	if (policy.isLoading) return <Skeleton className="h-24 w-full" />;
	const base = policy.data;
	if (!base || policy.isError)
		return (
			<Card className="items-start gap-2 px-5 py-4">
				<p role="alert" className="text-sm">
					{t(
						"realtime.loadFailed",
						"Could not load realtime access for this project.",
					)}
				</p>
				<Button
					variant="outline"
					size="sm"
					onClick={() => void policy.refetch()}
				>
					{t("realtime.retry", "Retry")}
				</Button>
			</Card>
		);
	const audienceLabels = {
		personal: t("realtime.personal", "Separate for each member"),
		role: t("realtime.role", "Members with one role"),
		members: t("realtime.members", "All project members"),
		session: t("realtime.session", "Selected members"),
	};
	const resource = editor?.resource;
	const original = editor?.base.resources[editor.index];
	function validationError() {
		if (!editor) return "";
		const { resource, base, index } = editor;
		const { audience } = resource;
		if (!resourceSchema.shape.name.safeParse(resource.name).success)
			return t(
				"realtime.nameRule",
				"Use 1–64 letters, digits, underscores or hyphens.",
			);
		if (
			base.resources.some(
				(item, i) =>
					i !== index &&
					item.kind === resource.kind &&
					item.name === resource.name,
			)
		)
			return t("realtime.duplicate", "Choose a unique name.");
		if (
			audience.type === "session" &&
			(new Set(audience.members).size !== audience.members.length ||
				audience.members.some((id) => id.trim() !== id || id.length > 256) ||
				!audienceSchema.safeParse(audience).success)
		)
			return t(
				"realtime.sessionRule",
				"Enter 1–128 distinct member IDs without blank lines.",
			);
		if (audience.type === "role" && !audience.id)
			return t("realtime.chooseRole", "Choose a role");
		if (!resource.widgets.length)
			return t("realtime.chooseWidget", "Choose at least one widget.");
		if (!resourceSchema.safeParse(resource).success)
			return t(
				"realtime.limit",
				"Choose up to 32 widgets and 32 publishing Events.",
			);
		return "";
	}
	const validation = validationError();
	return (
		<Card className="gap-4 px-5 py-4 text-sm">
			{base.resources.length === 0 && (
				<p className="text-muted-foreground">
					{t("realtime.empty", "No widgets have realtime access yet.")}
				</p>
			)}
			{base.resources.map((item, index) => (
				<div
					key={`${item.kind}:${item.name}`}
					className="flex items-center justify-between gap-3"
				>
					<div className="min-w-0 space-y-1">
						<div className="flex flex-wrap items-center gap-2">
							<Badge variant="outline">
								{item.kind === "channel"
									? t("realtime.channel", "Channel")
									: t("realtime.room", "Room")}
							</Badge>
							<span className="wrap-anywhere font-medium">{item.name}</span>
						</div>
						<p className="text-xs text-muted-foreground">
							{audienceLabels[item.audience.type]} ·{" "}
							{t("realtime.widgetsCount", "Widgets ({{total}})", {
								total: item.widgets.length,
							})}
							{item.kind === "channel" && (
								<>
									{" "}
									·{" "}
									{t("realtime.publishers", "Publishers ({{total}})", {
										total:
											item.publisherEvents.length +
											item.widgets.filter((w) => w.publish).length,
									})}
								</>
							)}
						</p>
					</div>
					<Button
						size="sm"
						variant="outline"
						onClick={() => setEditor({ base, index, resource: item })}
					>
						{t("realtime.edit", "Edit")}
					</Button>
				</div>
			))}
			<div className="flex flex-wrap gap-2">
				{(["channel", "room"] as const).map((kind) => (
					<Button
						key={kind}
						variant="outline"
						size="sm"
						disabled={base.resources.length >= 64}
						onClick={() =>
							setEditor({
								base,
								index: base.resources.length,
								resource: {
									kind,
									name: "",
									widgets: [],
									publisherEvents: [],
									audience: { type: "personal" },
								},
							})
						}
					>
						<PlusIcon className="size-4" />
						{kind === "channel"
							? t("realtime.addChannel", "Add channel")
							: t("realtime.addRoom", "Add room")}
					</Button>
				))}
			</div>
			{editor && resource && (
				<Dialog
					open
					onOpenChange={(open) => {
						if (!open && !pending) close();
					}}
				>
					<DialogContent className="sm:max-w-xl" showCloseButton={!pending}>
						<DialogHeader>
							<DialogTitle>
								{removing
									? t("realtime.confirmRemove", "Remove {{name}}?", {
											name: original?.name,
										})
									: resource.kind === "channel"
										? t("realtime.channelAccess", "Channel access")
										: t("realtime.roomAccess", "Room access")}
							</DialogTitle>
							<DialogDescription>
								{t(
									"realtime.rotation",
									"Saving starts a new message history for every channel in this app. Widgets must reconnect to channels and rejoin WebRTC rooms.",
								)}
							</DialogDescription>
						</DialogHeader>
						{!removing && (
							<DialogBody>
								<fieldset
									disabled={pending}
									className="grid min-w-0 gap-4 px-1 py-1 text-sm"
								>
									<ResourceFields
										appId={appId}
										accountId={accountId}
										resource={resource}
										update={(patch) => {
											setError("");
											setEditor({
												...editor,
												resource: { ...resource, ...patch },
											});
										}}
									/>
								</fieldset>
							</DialogBody>
						)}
						{!removing && validation && (
							<p className="text-sm text-muted-foreground">{validation}</p>
						)}
						{error && (
							<p role="alert" className="text-sm text-destructive">
								{error}
							</p>
						)}
						<DialogFooter>
							{original && !removing && (
								<Button
									variant="ghost"
									className="text-destructive sm:mr-auto"
									disabled={pending}
									onClick={() => setRemoving(true)}
								>
									{t("realtime.remove", "Remove")}
								</Button>
							)}
							<Button variant="outline" disabled={pending} onClick={close}>
								{t("realtime.cancel", "Cancel")}
							</Button>
							<Button
								variant={removing ? "destructive" : "default"}
								disabled={
									pending ||
									(!removing &&
										(!!validation ||
											JSON.stringify(original) === JSON.stringify(resource)))
								}
								onClick={() => void save()}
							>
								{removing
									? t("realtime.remove", "Remove")
									: t("realtime.save", "Save changes")}
							</Button>
						</DialogFooter>
					</DialogContent>
				</Dialog>
			)}
		</Card>
	);
}
