import { useTranslation } from "@flow-like/locales";
import {
	Select,
	SelectContent,
	SelectGroup,
	SelectItem,
	SelectLabel,
} from "../../../../components/ui/select";
import type { IPin } from "../../../../lib/schema/flow/pin";
import {
	fromSelectOption,
	toSelectOption,
	toSelectValue,
} from "../../../../lib/select-option-value";
import {
	convertJsonToUint8Array,
	parseUint8ArrayToJson,
} from "../../../../lib/uint8";
import { PinEditorRow, PinSelectTrigger } from "../pin-chrome";

export function EnumVariable({
	pin,
	value,
	setValue,
}: Readonly<{
	pin: IPin;
	value: number[] | undefined | null;
	setValue: (value: unknown) => void;
}>) {
	const { t } = useTranslation("flow");
	const options = pin.options?.valid_values;
	const selected = parseUint8ArrayToJson(value);
	const optionLabel = (option: string) =>
		option === "" ? t("none", "None") : option;
	const label =
		typeof selected === "string"
			? optionLabel(selected)
			: `Select ${pin.friendly_name}`;
	return (
		<PinEditorRow>
			<Select
				value={toSelectValue(selected, options)}
				onValueChange={(value) =>
					setValue(convertJsonToUint8Array(fromSelectOption(value)))
				}
			>
				<PinSelectTrigger label={label} />
				<SelectContent>
					<SelectGroup>
						<SelectLabel>{pin.friendly_name}</SelectLabel>
						{options?.map((option) => (
							<SelectItem key={option} value={toSelectOption(option)}>
								{optionLabel(option)}
							</SelectItem>
						))}
					</SelectGroup>
				</SelectContent>
			</Select>
		</PinEditorRow>
	);
}
