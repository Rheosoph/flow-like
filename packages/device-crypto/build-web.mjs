import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import {
	cpSync,
	existsSync,
	linkSync,
	mkdirSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

function rustOutput(command, args, env) {
	return execFileSync(command, args, {
		cwd: resolve(dirname(fileURLToPath(import.meta.url)), "../.."),
		encoding: "utf8",
		env,
		stdio: ["ignore", "pipe", "inherit"],
	}).trim();
}

// Some macOS Rust toolchains omit sysroot/lib from rust-lld's runtime search path.
export function rustLibraryEnvironment({
	env = process.env,
	platform = process.platform,
	probe = (command, args) => rustOutput(command, args, env),
	exists = existsSync,
} = {}) {
	if (platform !== "darwin") return {};
	const lib = join(probe(env.RUSTC || "rustc", ["--print", "sysroot"]), "lib");
	if (!exists(join(lib, "libLLVM.dylib"))) return {};
	const fallback =
		env.DYLD_FALLBACK_LIBRARY_PATH ??
		[join(env.HOME || homedir(), "lib"), "/usr/local/lib", "/usr/lib"].join(
			":",
		);
	return {
		DYLD_FALLBACK_LIBRARY_PATH: [
			...new Set([lib, ...fallback.split(":")]),
		].join(":"),
	};
}

export function wasmLinkerEnvironment({
	directory,
	contentAddressed = false,
	env = process.env,
	platform = process.platform,
	probe = (command, args) => rustOutput(command, args, env),
	exists = existsSync,
}) {
	if (env.CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_LINKER) return {};
	const libraries = rustLibraryEnvironment({ env, platform, probe, exists });
	if (!libraries.DYLD_FALLBACK_LIBRARY_PATH) return {};
	const targetLib = probe(env.RUSTC || "rustc", ["--print", "target-libdir"]);
	const linker = join(dirname(targetLib), "bin", "rust-lld");
	const quote = (value) => `'${value.replaceAll("'", "'\\''")}'`;
	// macOS strips DYLD_* when a shell-based RUSTC_WRAPPER starts. Set the path
	// in the linker launcher so it reaches rust-lld even through those wrappers.
	const contents = `#!/bin/sh\nexport DYLD_FALLBACK_LIBRARY_PATH=${quote(libraries.DYLD_FALLBACK_LIBRARY_PATH)}\nexec ${quote(linker)} "$@"\n`;
	const wrapperDirectory = contentAddressed
		? resolve(directory, createHash("sha256").update(contents).digest("hex"))
		: directory;
	const wrapper = resolve(wrapperDirectory, "rust-lld");
	mkdirSync(wrapperDirectory, { recursive: true });
	if (contentAddressed) {
		if (!existsSync(wrapper)) {
			const temporary = `${wrapper}.${process.pid}.${randomUUID()}.tmp`;
			try {
				writeFileSync(temporary, contents, { mode: 0o755, flag: "wx" });
				try {
					// Publish the complete executable without replacing another builder's copy.
					linkSync(temporary, wrapper);
				} catch (error) {
					if (error.code !== "EEXIST") throw error;
				}
			} finally {
				rmSync(temporary, { force: true });
			}
		}
		if (readFileSync(wrapper, "utf8") !== contents)
			throw new Error(
				`The shared WebAssembly linker launcher was modified: ${wrapper}`,
			);
	} else {
		writeFileSync(wrapper, contents, { mode: 0o755 });
	}
	return { CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_LINKER: wrapper };
}

// ring compiles C for wasm32. Apple's system clang has no WebAssembly backend.
export function wasmCompilerEnvironment({
	env = process.env,
	platform = process.platform,
	probe = (command, args) => {
		try {
			return execFileSync(command, args, {
				encoding: "utf8",
				stdio: ["ignore", "pipe", "ignore"],
				timeout: 5000,
			}).trim();
		} catch {
			return undefined;
		}
	},
	exists = existsSync,
} = {}) {
	if (env["CC_wasm32-unknown-unknown"] || env.CC_wasm32_unknown_unknown)
		return {};
	const suffix = platform === "win32" ? ".exe" : "";
	const candidates = [`clang${suffix}`];
	if (platform === "darwin") {
		candidates.push(
			"/opt/homebrew/opt/llvm/bin/clang",
			"/usr/local/opt/llvm/bin/clang",
		);
		const prefix = probe("brew", ["--prefix", "llvm"]);
		if (prefix) candidates.push(join(prefix, "bin", "clang"));
	}
	const compiler = [...new Set(candidates)].find((candidate) =>
		/^\s*wasm32\s+-/m.test(probe(candidate, ["--print-targets"]) ?? ""),
	);
	if (!compiler) {
		throw new Error(
			"Device cryptography requires clang with a wasm32 backend for ring. " +
				"Install LLVM with WebAssembly support (macOS: brew install llvm), then set " +
				"CC_wasm32_unknown_unknown to its clang executable. Apple system clang cannot build this target.",
		);
	}
	const selected = { CC_wasm32_unknown_unknown: compiler };
	if (!env["AR_wasm32-unknown-unknown"] && !env.AR_wasm32_unknown_unknown) {
		const sibling = join(dirname(compiler), `llvm-ar${suffix}`);
		const archiver = exists(sibling) ? sibling : `llvm-ar${suffix}`;
		if (probe(archiver, ["--version"]))
			selected.AR_wasm32_unknown_unknown = archiver;
	}
	return selected;
}

function build() {
	const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
	const debug = process.argv.includes("--debug");
	const target =
		process.env.CARGO_TARGET_DIR || join(root, "target/device-crypto-web");
	const tools = join(root, "target/device-crypto-tools");
	const browser = join(root, "packages/device-crypto/web");
	const lock = readFileSync(join(browser, "Cargo.lock"), "utf8");
	const version = lock.match(
		/\[\[package\]\]\s+name = "wasm-bindgen"\s+version = "([^"]+)"/,
	)?.[1];
	if (!version)
		throw new Error("The device-crypto browser lockfile must pin wasm-bindgen");
	const executable =
		process.env.WASM_BINDGEN ||
		join(
			tools,
			"bin",
			process.platform === "win32" ? "wasm-bindgen.exe" : "wasm-bindgen",
		);
	const compiler = wasmCompilerEnvironment();
	const linker = wasmLinkerEnvironment({ directory: tools });
	const run = (command, args) =>
		execFileSync(command, args, {
			cwd: root,
			stdio: "inherit",
			env: { ...process.env, ...compiler, ...linker, CARGO_TARGET_DIR: target },
		});
	let installed = "";
	try {
		installed = execFileSync(executable, ["--version"], {
			encoding: "utf8",
		}).trim();
	} catch {}
	if (installed !== `wasm-bindgen ${version}`) {
		run("cargo", [
			"install",
			"wasm-bindgen-cli",
			"--version",
			version,
			"--locked",
			"--root",
			tools,
		]);
	}
	run("rustup", ["target", "add", "wasm32-unknown-unknown"]);
	run("cargo", [
		"build",
		"--manifest-path",
		join(browser, "Cargo.toml"),
		"--locked",
		"--features",
		"wasm",
		"--target",
		"wasm32-unknown-unknown",
		...(debug ? [] : ["--release"]),
	]);
	const output = join(root, "apps/web/public/device-crypto");
	mkdirSync(output, { recursive: true });
	run(executable, [
		join(
			target,
			"wasm32-unknown-unknown",
			debug ? "debug" : "release",
			"flow_like_device_crypto.wasm",
		),
		"--target",
		"web",
		"--out-dir",
		output,
		"--out-name",
		"flow_like_device_crypto",
	]);
	cpSync(output, join(root, "apps/desktop/public/device-crypto"), {
		recursive: true,
	});
}

if (
	process.argv[1] &&
	import.meta.url === pathToFileURL(resolve(process.argv[1])).href
)
	build();
