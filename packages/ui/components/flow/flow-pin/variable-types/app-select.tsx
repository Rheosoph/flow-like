import { useTranslation } from "@flow-like/locales";
import { CheckIcon, ChevronDown } from "lucide-react";
import { useMemo, useState } from "react";
import { useInvoke } from "../../../../hooks";
import { useSearch } from "../../../../hooks/use-search-index";
import { asArray } from "../../../../lib/response-shape";
import type { IPin } from "../../../../lib/schema/flow/pin";
import {
	convertJsonToUint8Array,
	parseUint8ArrayToJson,
} from "../../../../lib/uint8";
import { cn } from "../../../../lib/utils";
import { useBackend } from "../../../../state/backend-state";
import { Avatar, AvatarFallback, AvatarImage } from "../../../ui/avatar";
import {
	Command,
	CommandEmpty,
	CommandGroup,
	CommandInput,
	CommandItem,
	CommandList,
} from "../../../ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "../../../ui/popover";
import {
	PIN_CHEVRON_CLASS,
	PIN_TRIGGER_CLASS,
	PinEditorRow,
	PinLabel,
} from "../pin-chrome";

interface AppOption {
	readonly id: string;
	readonly name: string;
	readonly description: string;
	readonly icon?: string;
	readonly current: boolean;
}

const SEARCH_OPTIONS = {
	fields: ["name", "description", "id"],
	boost: { name: 3 },
} as const;

function AppOptionAvatar({ option }: Readonly<{ option: AppOption }>) {
	return (
		<Avatar className="size-5 shrink-0 rounded-sm">
			<AvatarImage src={option.icon} alt="" />
			<AvatarFallback className="rounded-sm bg-primary/10 text-[10px] text-primary">
				{option.name.charAt(0).toUpperCase()}
			</AvatarFallback>
		</Avatar>
	);
}

function AppOptionItem({
	option,
	selected,
	onSelect,
}: Readonly<{
	option: AppOption;
	selected: boolean;
	onSelect: (id: string) => void;
}>) {
	const { t } = useTranslation("flow");
	return (
		<CommandItem
			value={option.id}
			onSelect={() => onSelect(option.id)}
			className="items-center gap-2"
		>
			<AppOptionAvatar option={option} />
			<div className="flex min-w-0 flex-col gap-0.5">
				<span className="truncate text-xs">
					{option.current
						? t("thisAppName", "{{name}} (this app)", { name: option.name })
						: option.name}
				</span>
				<span className="truncate font-mono text-[10px] text-muted-foreground">
					{option.id}
				</span>
			</div>
			{selected && <CheckIcon className="ml-auto size-3 shrink-0" />}
		</CommandItem>
	);
}

/** Picks one of the viewer's library apps; the pin stores the app id. */
export function AppSelect({
	value,
	appId,
	setValue,
}: Readonly<{
	pin: IPin;
	value: number[] | undefined | null;
	appId: string;
	setValue: (value: unknown) => void;
}>) {
	const { t } = useTranslation("flow");
	const backend = useBackend();
	const [open, setOpen] = useState(false);
	const [search, setSearch] = useState("");
	const apps = useInvoke(backend.appState.getApps, backend.appState, []);

	const options = useMemo<AppOption[]>(
		() =>
			asArray(apps.data).map(([app, metadata]) => ({
				id: app.id,
				name: metadata?.name || app.id,
				description: metadata?.description ?? "",
				icon: metadata?.icon ?? undefined,
				current: app.id === appId,
			})),
		[apps.data, appId],
	);
	const matches = useSearch(options, search, SEARCH_OPTIONS);

	const stored = parseUint8ArrayToJson(value);
	const current = typeof stored === "string" ? stored.trim() : "";
	const selected = options.find((option) => option.id === current);

	const choose = (id: string) => {
		setValue(convertJsonToUint8Array(id));
		setOpen(false);
		setSearch("");
	};

	const triggerLabel =
		selected?.name || current || t("selectApp", "Select app");

	return (
		<PinEditorRow>
			<Popover open={open} onOpenChange={setOpen}>
				<PopoverTrigger asChild>
					<button
						type="button"
						title={selected ? `${selected.name} (${selected.id})` : current}
						className={cn("flex cursor-pointer", PIN_TRIGGER_CLASS)}
					>
						<PinLabel text={triggerLabel} />
						<ChevronDown className={PIN_CHEVRON_CLASS} />
					</button>
				</PopoverTrigger>
				<PopoverContent className="w-72 p-0" align="start">
					<Command shouldFilter={false}>
						<CommandInput
							value={search}
							onValueChange={setSearch}
							placeholder={t("searchApps", "Search apps...")}
						/>
						<CommandList>
							<CommandEmpty>
								{apps.isLoading
									? t("loading", "Loading...")
									: t("noAppsFound", "No app found.")}
							</CommandEmpty>
							{current && !selected && !apps.isLoading && (
								<CommandGroup
									heading={t("appNotInLibrary", "Not in your library")}
								>
									<CommandItem
										value={`current:${current}`}
										onSelect={() => setOpen(false)}
									>
										<span className="truncate font-mono text-xs">
											{current}
										</span>
										<CheckIcon className="ml-auto size-3 shrink-0" />
									</CommandItem>
								</CommandGroup>
							)}
							{matches.length > 0 && (
								<CommandGroup>
									{matches.map((option) => (
										<AppOptionItem
											key={option.id}
											option={option}
											selected={option.id === current}
											onSelect={choose}
										/>
									))}
								</CommandGroup>
							)}
						</CommandList>
					</Command>
				</PopoverContent>
			</Popover>
		</PinEditorRow>
	);
}
