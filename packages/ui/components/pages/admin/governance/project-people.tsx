"use client";

import { useTranslation } from "@flow-like/locales";
import { KeyRound } from "lucide-react";
import { useMemo } from "react";
import { cn } from "../../../../lib/utils";
import { RelativeTime } from "../../../ui/relative-time";
import { TableCell, TableRow } from "../../../ui/table";
import { UserAvatar } from "../../../ui/user-avatar";
import { StatusChip } from "./chips";
import {
	EmptyNote,
	ProjectTable,
	SectionCard,
	StatCard,
	StatGrid,
	TD_CLASS,
	formatDate,
	initialsOf,
} from "./project-shared";
import type { GovMember, GovPeople, GovTechnicalUser } from "./types";

function roleBreakdown(members: GovMember[]) {
	const counts = new Map<string, number>();
	for (const member of members)
		counts.set(member.role, (counts.get(member.role) ?? 0) + 1);
	return [...counts.entries()]
		.sort((a, b) => b[1] - a[1])
		.map(([role, count]) => `${count} ${role}`)
		.join(" · ");
}

function isExpired(validUntil: string | null) {
	if (!validUntil) return false;
	const time = new Date(validUntil).getTime();
	return Number.isFinite(time) && time < Date.now();
}

function MemberRow({ member }: { member: GovMember }) {
	const { t } = useTranslation("admin");
	const name =
		member.name ?? member.username ?? t("govUnknownUser", "Unknown user");
	return (
		<TableRow>
			<TableCell className={TD_CLASS}>
				<div className="flex items-center gap-2.5">
					<UserAvatar
						avatarUrl={member.avatar}
						initials={initialsOf(name)}
						label={name}
						size="md"
					/>
					<div className="min-w-0">
						<div className="truncate font-medium">{name}</div>
						{member.username && member.username !== name ? (
							<div className="truncate text-xs text-muted-foreground">
								@{member.username}
							</div>
						) : null}
					</div>
				</div>
			</TableCell>
			<TableCell className={TD_CLASS}>
				<div className="flex flex-wrap items-center gap-2">
					<span>{member.role}</span>
					{member.isOwner ? (
						<StatusChip tone="platform">
							{t("govOwnerBadge", "Owner")}
						</StatusChip>
					) : null}
				</div>
			</TableCell>
			<TableCell className={cn(TD_CLASS, "text-muted-foreground")}>
				{member.lastSeenAt ? (
					<RelativeTime value={member.lastSeenAt} />
				) : (
					t("govNeverActive", "Not seen yet")
				)}
			</TableCell>
		</TableRow>
	);
}

function TechnicalUserRow({ user }: { user: GovTechnicalUser }) {
	const { t } = useTranslation("admin");
	const expired = isExpired(user.validUntil);
	return (
		<TableRow>
			<TableCell className={TD_CLASS}>
				<div className="flex items-center gap-2.5">
					<span
						aria-hidden="true"
						className="flex size-8 shrink-0 items-center justify-center rounded-full bg-muted text-muted-foreground"
					>
						<KeyRound className="size-4" />
					</span>
					<div className="min-w-0">
						<div className="truncate font-medium">{user.name}</div>
						<div className="text-xs text-muted-foreground">
							{t("govTechnicalUser", "Technical user")}
						</div>
					</div>
				</div>
			</TableCell>
			<TableCell className={TD_CLASS}>{user.role ?? "—"}</TableCell>
			<TableCell
				className={cn(
					TD_CLASS,
					expired ? "text-critical" : "text-muted-foreground",
				)}
			>
				{user.validUntil
					? expired
						? t("govExpiredOn", "expired {{date}}", {
								date: formatDate(user.validUntil),
							})
						: t("govValidUntil", "valid until {{date}}", {
								date: formatDate(user.validUntil),
							})
					: t("govNoEndDate", "no end date")}
			</TableCell>
		</TableRow>
	);
}

export function ProjectPeopleTab({ people }: { people: GovPeople }) {
	const { t } = useTranslation("admin");
	const members = useMemo(
		() =>
			[...people.members].sort((a, b) => Number(b.isOwner) - Number(a.isOwner)),
		[people.members],
	);
	const breakdown = useMemo(
		() => roleBreakdown(people.members),
		[people.members],
	);
	const technicalNames = people.technicalUsers
		.slice(0, 3)
		.map((user) => user.name)
		.join(", ");
	const empty = members.length === 0 && people.technicalUsers.length === 0;

	return (
		<div className="flex flex-col gap-6">
			<StatGrid min={200}>
				<StatCard
					label={t("govPeopleMembers", "Members")}
					value={members.length}
					detail={breakdown || t("govPeopleNoMembers", "nobody yet")}
				/>
				<StatCard
					label={t("govPeopleTechnical", "Technical users")}
					value={people.technicalUsers.length}
					detail={technicalNames || t("govPeopleNoTechnical", "none")}
				/>
			</StatGrid>
			<SectionCard
				id="gov-people-access"
				title={t("govPeopleAccess", "Who has access")}
			>
				{empty ? (
					<EmptyNote>
						{t("govPeopleEmpty", "Nobody has access to this project yet.")}
					</EmptyNote>
				) : (
					<ProjectTable
						minWidth="min-w-[560px]"
						columns={[
							{ key: "who", label: t("govColWho", "Who") },
							{ key: "role", label: t("govColRole", "Role") },
							{ key: "active", label: t("govColLastActive", "Last active") },
						]}
					>
						{members.map((member) => (
							<MemberRow key={member.userId} member={member} />
						))}
						{people.technicalUsers.map((user) => (
							<TechnicalUserRow key={user.id} user={user} />
						))}
					</ProjectTable>
				)}
			</SectionCard>
		</div>
	);
}
