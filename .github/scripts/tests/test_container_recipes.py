"""Require an explicit publication decision for every deployment Dockerfile."""

import hashlib
import importlib.util
import os
from pathlib import Path
import re
import shlex
import subprocess
import tempfile
import time
import unittest


ROOT = Path(__file__).resolve().parents[3]
SPEC = importlib.util.spec_from_file_location("container_images", ROOT / ".github/scripts/container_images.py")
containers = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(containers)


class RecipeCoverageTests(unittest.TestCase):
    def test_shared_rust_target_builds_refresh_sources_in_the_same_run(self):
        checked = 0
        for recipe in (ROOT / "apps/backend").rglob("*Dockerfile*"):
            if not recipe.is_file() or ".generated" in recipe.parts:
                continue
            instructions = recipe.read_text().replace("\\\n", " ").splitlines()
            stage = []
            for instruction in instructions:
                if instruction.startswith("FROM "):
                    stage = []
                stage.append(instruction)
                if not instruction.startswith("RUN ") or not re.search(
                    r"--mount=\S*type=cache\S*target=/(?:app|workspace)/target(?:,|\s)", instruction
                ):
                    continue
                with self.subTest(recipe=recipe.relative_to(ROOT)):
                    command = re.sub(r"^RUN(?:\s+--mount=\S+)+\s+", "", instruction)
                    self.assertTrue(command.startswith("sh .github/scripts/refresh-cargo-source-mtimes.sh &&"))
                    if "amazonlinux" in stage[0]:
                        self.assertRegex("\n".join(stage), r"yum install -y[^\n]*\bfindutils\b")
                    checked += 1
        self.assertGreater(checked, 0)

    def test_source_refresh_invalidates_old_timestamps_without_touching_caches(self):
        helper = ROOT / ".github/scripts/refresh-cargo-source-mtimes.sh"
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            sources = [workspace / name for name in (
                "Cargo.toml", "packages/example/src/lib.rs", "packages/example/schema.bin"
            )]
            preserved = [workspace / name for name in (
                "target/server/deps/old-test", ".git/index", "node_modules/dependency/index.js"
            )]
            now = time.time()
            for path in sources + preserved:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"fixture bytes\n")
                path.chmod(0o640)
                os.utime(path, (now - 3600, now - 3600))
            os.utime(preserved[0], (now - 60, now - 60))
            outside = workspace.parent / (workspace.name + "-external")
            outside.write_bytes(b"external fixture\n")
            try:
                os.utime(outside, (now - 3600, now - 3600))
                (workspace / "packages/external").symlink_to(outside)
                before = {path: (path.stat().st_mtime_ns, path.stat().st_mode,
                                 hashlib.sha256(path.read_bytes()).hexdigest())
                          for path in sources + preserved + [outside]}
                subprocess.run(["sh", str(helper)], cwd=workspace, check=True, capture_output=True)
                for path in sources:
                    self.assertGreater(path.stat().st_mtime_ns, before[preserved[0]][0])
                for path in preserved + [outside]:
                    self.assertEqual(path.stat().st_mtime_ns, before[path][0])
                for path in sources + preserved + [outside]:
                    self.assertEqual(path.stat().st_mode, before[path][1])
                    self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), before[path][2])
            finally:
                outside.unlink()

    def test_teams_signing_fixture_is_packaged_without_other_pem_files(self):
        fixture = "packages/api/src/teams/testdata/connector-test-key.pem"
        self.assertTrue((ROOT / fixture).is_file())
        paths = [fixture, "production.pem", "packages/api/src/teams/testdata/other.pem",
                 "secrets/connector-test-key.pem"]
        for ignore_file in (".gitignore", ".dockerignore"):
            with self.subTest(ignore_file=ignore_file), tempfile.TemporaryDirectory() as directory:
                # These exact-path and PEM glob rules use the same matching syntax.
                subprocess.run(["git", "init", "-q", directory], check=True, capture_output=True)
                (Path(directory) / ".gitignore").write_bytes((ROOT / ignore_file).read_bytes())
                result = subprocess.run(
                    ["git", "-c", "core.excludesFile=/dev/null", "-C", directory,
                     "check-ignore", "--no-index", "-v", "--stdin"],
                    input="\n".join(paths) + "\n", text=True, capture_output=True, check=True,
                )
                matches = {}
                for line in result.stdout.splitlines():
                    rule, path = line.split("\t", 1)
                    matches[path] = rule.split(":", 2)[2]
                self.assertEqual(matches[fixture], "!" + fixture)
                for path in paths[1:]:
                    self.assertIn(path, matches)
                    self.assertFalse(matches[path].startswith("!"))

    def test_all_default_recipes_are_published(self):
        recipes = {
            str(path.relative_to(ROOT))
            for backend in ("aws", "gcp", "azure", "docker-compose", "kubernetes", "audit-worker", "query-service")
            for path in (ROOT / "apps/backend" / backend).rglob("Dockerfile")
            if ".generated" not in path.relative_to(ROOT).parts
        }
        published = {entry["dockerfile"] for entry in containers.matrix("all")["include"]}
        self.assertEqual(recipes, published)

    def test_each_published_final_stage_includes_the_repository_license(self):
        for recipe in sorted({entry["dockerfile"] for entry in containers.matrix("all")["include"]}):
            with self.subTest(recipe=recipe):
                stages = re.split(r"(?im)^FROM\s+", (ROOT / recipe).read_text())
                self.assertRegex(stages[-1], r"(?m)^COPY\s+(?:--\S+\s+)*LICENSE\s+/usr/share/licenses/flow-like/LICENSE\s*$")

    def test_non_aws_api_consumers_honor_job_limit_and_server_output_paths(self):
        recipes = {entry["dockerfile"] for entry in containers.matrix("all")["include"]
                   if entry["cloud"] != "aws" and entry["workload"] in {"api", "audit-worker", "runtime"}}
        for recipe in sorted(recipes):
            with self.subTest(recipe=recipe):
                text = (ROOT / recipe).read_text()
                self.assertIn("ARG CARGO_BUILD_JOBS=1\n", text)
                self.assertIn("ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}\n", text)
                package = re.search(r"cargo build --locked --profile server --package ([\w-]+)", text)
                self.assertIsNotNone(package, "API consumers must use the server profile")
                self.assertIn(f"cp /app/target/server/{package[1]} /tmp/{package[1]}", text)
                self.assertNotIn("/target/release/", text)
                self.assertRegex(text, rf"strip (?:-s|--strip-all) /(?:app/target/server|tmp)/{re.escape(package[1])}\b")

    def test_web_bundle_stages_bound_cargo_and_generate_hosted_editor_pages(self):
        for cloud in ("docker-compose", "kubernetes"):
            with self.subTest(cloud=cloud):
                text = (ROOT / f"apps/backend/{cloud}/web/Dockerfile").read_text()
                stage = re.search(r"(?ms)^FROM [^\n]+ AS device-crypto\n(.*?)(?=^FROM )", text)[1]
                self.assertIn("ARG CARGO_BUILD_JOBS=2\n", stage)
                # The control must reach the Node script and its Cargo children.
                before_build = stage.split("node packages/device-crypto/build-web.mjs", 1)[0]
                self.assertIn("CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}", before_build)
                # Editors come from the CDN; the image only generates their same-origin pages.
                builder = text.split(" AS builder\n", 1)[1]
                self.assertIn("packages/ui/editors/build-shells.mjs", builder)
                self.assertNotIn("craft-viewers", text)

    def test_web_build_limits_reach_next_and_native_workers(self):
        for cloud in ("docker-compose", "kubernetes"):
            with self.subTest(cloud=cloud):
                text = (ROOT / f"apps/backend/{cloud}/web/Dockerfile").read_text()
                builder = re.search(r"(?ms)^FROM [^\n]+ AS builder\n(.*?)(?=^FROM )", text)[1]
                instructions = builder.replace("\\\n", " ").splitlines()
                args = dict(line.removeprefix("ARG ").split("=", 1)
                            for line in instructions if line.startswith("ARG ") and "=" in line)
                self.assertEqual(args["FLOW_LIKE_BUILD_PARALLELISM"], "2")
                self.assertIn(args["FLOW_LIKE_WEB_BUNDLER"], ("turbopack", "webpack"))
                self.assertRegex(builder, r'ENV\s+NODE_OPTIONS="--max-old-space-size=\$\{NODE_MAX_OLD_SPACE_SIZE\}"')
                command = next(line for line in instructions if line.startswith("RUN ") and "/next build" in line)
                tokens = shlex.split(command.split("&&", 1)[0])
                for name in ("FLOW_LIKE_BUILD_PARALLELISM", "TURBO_TASKS_AVAILABLE_PARALLELISM", "RAYON_NUM_THREADS"):
                    self.assertIn(f"{name}=${{FLOW_LIKE_BUILD_PARALLELISM}}", tokens)
                self.assertIn("FLOW_LIKE_WEB_BUNDLER=${FLOW_LIKE_WEB_BUNDLER}", tokens)
                self.assertIn("--${FLOW_LIKE_WEB_BUNDLER}", tokens)
                mount = next(token for token in tokens if token.startswith("--mount="))
                options = dict(part.split("=", 1) for part in mount.removeprefix("--mount=").split(","))
                self.assertIn("${TARGETARCH}", options["id"])
                self.assertIn("${FLOW_LIKE_WEB_BUNDLER}", options["id"])
                self.assertEqual(options["target"], "/app/apps/web/.next")


if __name__ == "__main__":
    unittest.main()
