type Args = Readonly<Record<string, unknown>>;

export const SETUP_ACTIONS = ["options", "create", "wait"] as const;
export type SetupAction = (typeof SETUP_ACTIONS)[number];

export const SETUP_MODES = ["binary", "docker", "both"] as const;
export type SetupPackageMode = (typeof SETUP_MODES)[number];

export const DEFAULT_WAIT_SECONDS = 30;
export const MAX_WAIT_SECONDS = 100;
const ABSOLUTE_PATH = /^(\/|[A-Za-z]:[\\/]|\\\\)/u;
const IDENTIFIER = /^[A-Za-z0-9_:.-]{1,128}$/u;

export interface SetupCreateArgs {
	readonly name: string;
	readonly target: string;
	readonly mode: SetupPackageMode;
	readonly backup: boolean;
	readonly outputDir?: string;
}

export interface SetupWaitArgs {
	readonly deviceId: string;
	readonly enrollmentId?: string;
	readonly waitSeconds: number;
}

export function parseSetupAction(args: Args): SetupAction {
	const action = args.action;
	if (!SETUP_ACTIONS.includes(action as SetupAction))
		throw new Error(`action must be one of ${SETUP_ACTIONS.join(", ")}.`);
	return action as SetupAction;
}

function text(args: Args, key: string): string {
	const value = args[key];
	if (typeof value !== "string" || !value)
		throw new Error(`${key} is required.`);
	return value;
}

function identifier(args: Args, key: string): string {
	const value = text(args, key);
	if (!IDENTIFIER.test(value))
		throw new Error(
			`${key} may only use letters, digits and _ : . - (1-128 characters).`,
		);
	return value;
}

export function parseCreateArgs(args: Args): SetupCreateArgs {
	const mode = args.mode;
	if (!SETUP_MODES.includes(mode as SetupPackageMode))
		throw new Error(`mode must be one of ${SETUP_MODES.join(", ")}.`);
	if (args.backup !== undefined && typeof args.backup !== "boolean")
		throw new Error("backup must be true or false.");
	const outputDir = args.output_dir;
	if (outputDir !== undefined) {
		if (typeof outputDir !== "string" || !ABSOLUTE_PATH.test(outputDir))
			throw new Error("output_dir must be an absolute folder path.");
	}
	return {
		name: text(args, "name"),
		target: text(args, "target"),
		mode: mode as SetupPackageMode,
		backup: args.backup ?? true,
		...(outputDir === undefined ? {} : { outputDir: outputDir as string }),
	};
}

export function parseWaitArgs(args: Args): SetupWaitArgs {
	const seconds = args.wait_seconds ?? DEFAULT_WAIT_SECONDS;
	if (typeof seconds !== "number" || !Number.isInteger(seconds) || seconds < 0)
		throw new Error("wait_seconds must be a whole number of seconds.");
	const enrollmentId =
		args.enrollment_id === undefined
			? undefined
			: identifier(args, "enrollment_id");
	return {
		deviceId: identifier(args, "device_id"),
		...(enrollmentId ? { enrollmentId } : {}),
		waitSeconds: Math.min(seconds, MAX_WAIT_SECONDS),
	};
}

/** `name.ext` becomes `name (2).ext`, `name (3).ext`, and so on. */
export function numberedFileName(file: string, attempt: number): string {
	if (attempt <= 1) return file;
	const dot = file.lastIndexOf(".");
	return dot > 0
		? `${file.slice(0, dot)} (${attempt})${file.slice(dot)}`
		: `${file} (${attempt})`;
}

/** The first of `file`, `file (2)`, ... that `taken` does not report as in use. */
export async function freeFileName(
	file: string,
	taken: (candidate: string) => Promise<boolean>,
): Promise<string> {
	for (let attempt = 1; attempt <= 1000; attempt++) {
		const candidate = numberedFileName(file, attempt);
		if (!(await taken(candidate))) return candidate;
	}
	throw new Error(`No free file name for ${file} in the folder.`);
}

export interface StartVariant {
	readonly mode: "binary" | "docker";
	readonly start: string;
	readonly startNote: string;
	readonly atBoot: string;
}

export interface StartInstructions {
	readonly copy: string;
	readonly unpack: readonly string[];
	readonly variants: readonly StartVariant[];
}

export interface StartInstructionsInput {
	readonly file: string;
	readonly folder: string;
	readonly host: string;
	readonly mode: SetupPackageMode;
	readonly deferredDownload: boolean;
}

/** The commands the wizard's Start step shows, as text. */
export function startInstructions(
	input: StartInstructionsInput,
): StartInstructions {
	const { file, folder, host, mode, deferredDownload } = input;
	const variants: StartVariant[] = [];
	if (mode !== "docker")
		variants.push({
			mode: "binary",
			start: "sh start.sh",
			startNote: `Runs in the foreground: it registers the device on first start, then keeps running. Stop it with Ctrl C.${
				deferredDownload
					? " On first start it downloads the agent and checks it against the signed release."
					: ""
			}`,
			atBoot:
				"./flow-like-standalone install-service (run it once the first start has finished; installs a system service so the agent starts after every reboot)",
		});
	if (mode !== "binary")
		variants.push({
			mode: "docker",
			start: "sh start-docker.sh",
			startNote:
				"Starts the agent in the background with Docker Compose. It registers the device on first start and restarts on its own unless you stop it.",
			atBoot:
				"Nothing to do: Docker restarts the container after a reboot, as long as Docker itself starts at boot.",
		});
	return {
		copy: `scp ${file} user@${host}.local:~`,
		unpack: [`unzip ${file} -d ${folder}`, `cd ${folder}`],
		variants,
	};
}
