import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("image_artifacts", SCRIPTS / "image_artifacts.py")
artifacts = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(artifacts)


def make_archive(path, repository="registry.example.test/team/api", tag="review", platform="linux/amd64", mutate=None):
    members = {"oci-layout": json.dumps({"imageLayoutVersion": "1.0.0"}).encode()}

    def blob(content, media_type):
        raw = content if isinstance(content, bytes) else json.dumps(content).encode()
        digest = "sha256:" + hashlib.sha256(raw).hexdigest()
        members["blobs/sha256/" + digest[7:]] = raw
        return {"mediaType": media_type, "digest": digest, "size": len(raw)}

    operating_system, architecture = platform.split("/")
    config = blob({"os": operating_system, "architecture": architecture}, "application/vnd.oci.image.config.v1+json")
    layer = blob(b"example layer content", "application/vnd.oci.image.layer.v1.tar")
    manifest = blob({"schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json", "config": config, "layers": [layer]}, "application/vnd.oci.image.manifest.v1+json")
    manifest["annotations"] = {"io.containerd.image.name": repository + ":" + tag, "org.opencontainers.image.ref.name": tag}
    manifest["platform"] = {"os": operating_system, "architecture": architecture}
    members["index.json"] = json.dumps({"schemaVersion": 2, "manifests": [manifest]}).encode()
    if mutate:
        mutate(members, manifest, config, layer)
    with tarfile.open(path, "w") as bundle:
        for name, content in members.items():
            member = tarfile.TarInfo(name)
            member.size = len(content)
            bundle.addfile(member, io.BytesIO(content))
    return {"component": "api", "repository": repository, "tag": tag, "archive": str(path), "digest": manifest["digest"], "archiveSha256": artifacts.sha256_file(path), "platform": platform}


class ImageArtifactsTests(unittest.TestCase):
    def test_components_match_the_shared_image_resolver(self):
        spec = importlib.util.spec_from_file_location("image_resolver", SCRIPTS / "resolve-images.py")
        resolver = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(resolver)
        self.assertEqual(artifacts.COMPONENTS, resolver.IMAGE_PATHS.keys())
        self.assertEqual(artifacts.COMPONENTS - resolver.REPOSITORIES.keys(), {"embedding-gateway", "embedding-worker"})

    def test_valid_relative_archive_resolves_and_checks_manifest_digest(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "api.oci.tar"
            record = make_archive(path)
            record["archive"] = path.name
            checked = artifacts.verify_artifact(record, path.parent)
            self.assertEqual(checked["archive"], str(path.resolve()))
            self.assertEqual(checked["bytes"], path.stat().st_size)
            self.assertEqual(checked["digest"], record["digest"])

    def test_rejects_archive_digest_identity_platform_and_source_mismatches(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "api.oci.tar"
            record = make_archive(path)
            for key, value in (("archiveSha256", "a" * 64), ("digest", "sha256:" + "b" * 64), ("repository", "registry.example.test/other"), ("tag", "other"), ("platform", "linux/arm64"), ("platform", "linux/amd64,linux/arm64"), ("sourceId", "invalid"), ("bytes", path.stat().st_size + 1), ("component", "unsupported")):
                with self.subTest(field=key, value=value), self.assertRaises(ValueError):
                    artifacts.verify_artifact({**record, key: value}, path.parent)

    def test_checks_every_referenced_blob_even_when_archive_checksum_matches(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "api.oci.tar"
            for target in ("manifest", "config", "layer"):
                def corrupt(members, manifest, config, layer):
                    descriptor = {"manifest": manifest, "config": config, "layer": layer}[target]
                    name = "blobs/sha256/" + descriptor["digest"][7:]
                    members[name] = b"!" + members[name][1:]
                record = make_archive(path, mutate=corrupt)
                with self.subTest(blob=target), self.assertRaisesRegex(ValueError, "blob content"):
                    artifacts.verify_artifact(record, path.parent)

    def test_rejects_multiple_manifests_duplicate_paths_and_missing_blobs(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "api.oci.tar"
            def multiple(members, manifest, config, layer):
                members["index.json"] = json.dumps({"schemaVersion": 2, "manifests": [manifest, manifest]}).encode()
            record = make_archive(path, mutate=multiple)
            with self.assertRaisesRegex(ValueError, "exactly one"):
                artifacts.verify_artifact(record, path.parent)
            record = make_archive(path)
            with tarfile.open(path, "a") as bundle:
                member = tarfile.TarInfo("index.json")
                member.size = 2
                bundle.addfile(member, io.BytesIO(b"{}"))
            record["archiveSha256"] = artifacts.sha256_file(path)
            with self.assertRaisesRegex(ValueError, "duplicate"):
                artifacts.verify_artifact(record, path.parent)
            def missing(members, manifest, config, layer):
                del members["blobs/sha256/" + layer["digest"][7:]]
            record = make_archive(path, mutate=missing)
            with self.assertRaisesRegex(ValueError, "missing"):
                artifacts.verify_artifact(record, path.parent)

    def test_oci_build_exports_without_push_and_merges_digest_pins(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            docker = directory / "docker"
            docker.write_text("""#!/usr/bin/env python3
import json,os,runpy,sys
from pathlib import Path
args=sys.argv[1:]
with open(os.environ['BUILD_LOG'],'a') as log: log.write(json.dumps(args)+'\\n')
assert args[:2]==['buildx','build']
archive=Path(args[args.index('--output')+1].split('dest=',1)[1])
reference=args[args.index('-t')+1]
repository,tag=reference.rsplit(':',1)
make=runpy.run_path(os.environ['FIXTURES'])['make_archive']
record=make(archive,repository,tag,args[args.index('--platform')+1])
Path(args[args.index('--metadata-file')+1]).write_text(json.dumps({'containerimage.digest':record['digest']}))
""")
            docker.chmod(0o700)
            output = directory / "values.json"
            output.write_text(json.dumps({"web": {"image": {"repository": "preserved/web", "tag": "existing"}}}))
            export = directory / "image archives"
            env = {"PATH": str(directory) + os.pathsep + os.environ["PATH"], "REGISTRY": "registry.example.test/team", "TAG": "review", "COMPONENTS": "api executor", "IMAGE_VALUES_FILE": str(output), "OCI_EXPORT_DIR": str(export), "BUILD_LOG": str(directory / "build.log"), "FIXTURES": str(Path(__file__).resolve()), "BUILDX_BUILDER": "remote-builder", "CARGO_BUILD_JOBS": "1", "IMAGE_SOURCE_SHA256": "a" * 64}
            subprocess.run(["bash", str(SCRIPTS / "build-images.sh")], env=env, check=True, capture_output=True)
            records = json.loads((export / "artifacts.json").read_text())
            self.assertEqual([item["component"] for item in records], ["api", "executor"])
            for record in records:
                self.assertEqual(record["sourceId"], "a" * 64)
                self.assertFalse(Path(record["archive"]).is_absolute())
                artifacts.verify_artifact(record, export)
            values = json.loads(output.read_text())
            self.assertEqual(values["web"]["image"]["tag"], "existing")
            self.assertEqual(values["api"]["image"]["digest"], records[0]["digest"])
            self.assertEqual(values["executionManager"]["sandbox"]["image"], records[1]["repository"] + "@" + records[1]["digest"])
            calls = [json.loads(line) for line in (directory / "build.log").read_text().splitlines()]
            self.assertEqual(len(calls), 2)
            self.assertTrue(all(call[call.index("--builder") + 1] == "remote-builder" for call in calls))
            self.assertTrue(all("CARGO_BUILD_JOBS=1" in call for call in calls))
            self.assertFalse(any("--push" in call or "push" in call for call in calls))

    def test_oci_export_rejects_push_and_multiple_platforms_before_building(self):
        with tempfile.TemporaryDirectory() as directory:
            for settings in ({"PUSH": "true"}, {"BUILD_PLATFORM": "linux/amd64,linux/arm64"}):
                env = {"PATH": os.environ["PATH"], "OCI_EXPORT_DIR": directory, **settings}
                result = subprocess.run(["bash", str(SCRIPTS / "build-images.sh")], env=env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(list(Path(directory).iterdir()))


if __name__ == "__main__":
    unittest.main()
