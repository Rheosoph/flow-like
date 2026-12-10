"""Check host configuration boundaries without contacting a VM."""

import base64
import importlib.util
import json
from pathlib import Path
import stat
import shutil
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("nixos", Path(__file__).parents[1] / "nixos.py")
nixos = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(nixos)


def configured(profile="single"):
    site = nixos.example(profile, hardware_profile="proxmox")
    key_type = b"ssh-ed25519"
    blob = len(key_type).to_bytes(4, "big") + key_type + (32).to_bytes(4, "big") + bytes(range(32))
    site["admin"]["sshAuthorizedKeys"] = ["ssh-ed25519 " + base64.b64encode(blob).decode() + " test-only"]
    for node in site["nodes"]:
        node.update(rootUUID="11111111-1111-4111-8111-111111111111", efiUUID="ABCD-1234", dataUUID="22222222-2222-4222-8222-222222222222")
    return site


def application():
    return {"schemaVersion": 1, "server": "https://10.50.0.71:6443", "clusterUID": "11111111-1111-1111-1111-111111111111",
            "namespace": "flow-like", "release": "flow-like", "database": {"cluster": "flow-like-db", "name": "flowlike"},
            "volumes": {"rustfs": {"claim": "data-flow-like-rustfs-0", "controller": "flow-like-rustfs"},
                        "redis": {"claim": "flow-like-redis", "controller": "flow-like-redis"}},
            "secrets": ["flow-like-database"], "configMaps": ["flow-like-config"],
            "readerImage": "registry.example.test/postgres@sha256:" + "a" * 64, "restoreStorageClass": "longhorn-r1", "excludedComponents": []}


class NixOSConfigurationTest(unittest.TestCase):
    def test_api_virtual_ip_supports_certificate_staging_before_endpoint_migration(self):
        site = configured("ha-lab")
        site["cluster"]["apiVirtualIP"] = {"address": "10.50.0.75", "routerId": 75}
        self.assertIs(nixos.validate(site), site)
        self.assertEqual(site["cluster"]["apiServer"], "https://10.50.0.71:6443")
        site["cluster"]["apiServer"] = "https://10.50.0.75:6443"
        self.assertIs(nixos.validate(site), site)
        site["cluster"]["apiServer"] = "https://10.50.0.76:6443"
        with self.assertRaisesRegex(ValueError, "explicitly configured"):
            nixos.validate(site)

    def test_api_virtual_ip_requires_quorum_and_an_unused_lan_address(self):
        site = configured()
        site["cluster"]["apiVirtualIP"] = {"address": "10.50.0.75", "routerId": 75}
        with self.assertRaisesRegex(ValueError, "three or five"):
            nixos.validate(site)
        for field, value in (("address", "10.50.0.0"), ("address", "10.50.0.255"),
                             ("address", "10.50.0.1"), ("address", "10.50.0.72"),
                             ("address", "10.50.0.74"), ("address", "10.51.0.75"),
                             ("address", "vip.example.com"), ("routerId", 0), ("routerId", 256),
                             ("routerId", True), ("password", "inline-secret")):
            site = configured("ha-lab")
            site["cluster"]["apiVirtualIP"] = {"address": "10.50.0.75", "routerId": 75, field: value}
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                nixos.validate(site)
        site = configured("ha-lab")
        site["network"]["dnsServers"] = ["10.50.0.75"]
        site["cluster"]["apiVirtualIP"] = {"address": "10.50.0.75", "routerId": 75}
        with self.assertRaisesRegex(ValueError, "distinct from nodes, gateway and DNS"):
            nixos.validate(site)

    def test_control_plane_backup_requires_separate_host_and_dedicated_keys(self):
        site = configured("ha-lab")
        key_type = b"ssh-ed25519"
        blob = len(key_type).to_bytes(4, "big") + key_type + (32).to_bytes(4, "big") + bytes(reversed(range(32)))
        transfer = "ssh-ed25519 " + base64.b64encode(blob).decode()
        site["controlPlaneBackup"] = {"enabled": True, "targetNode": "flow-backup-01",
                                     "sshHostKey": site["admin"]["sshAuthorizedKeys"][0], "sshClientPublicKey": transfer}
        self.assertIs(nixos.validate(site), site)
        for field, value in (("targetNode", "flow-lab-01"), ("targetNode", "missing"),
                             ("sshClientPublicKey", site["admin"]["sshAuthorizedKeys"][0]),
                             ("sshHostKey", "private-key"), ("recoveryRecipient", "private-key"),
                             ("dailyAt", "25:00"), ("dailyAt", "03:30\nother"),
                             ("keepDaily", 0), ("keepWeekly", 53), ("enabled", "true")):
            broken = json.loads(json.dumps(site))
            broken["controlPlaneBackup"][field] = value
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                nixos.validate(broken)

    def test_disabled_backup_needs_no_runtime_credentials_and_rejects_inline_secrets(self):
        site = configured()
        site["controlPlaneBackup"] = {"enabled": False}
        self.assertIs(nixos.validate(site), site)
        site["controlPlaneBackup"]["password"] = "private-marker"
        with self.assertRaisesRegex(ValueError, "unsupported fields"):
            nixos.validate(site)

    def test_application_backup_has_separate_identity_and_a_separate_schedule(self):
        site = configured("ha-lab")
        def key(seed):
            kind = b"ssh-ed25519"
            blob = len(kind).to_bytes(4, "big") + kind + (32).to_bytes(4, "big") + bytes([seed] * 32)
            return "ssh-ed25519 " + base64.b64encode(blob).decode()
        common = {"enabled": True, "targetNode": "flow-backup-01", "sshHostKey": site["admin"]["sshAuthorizedKeys"][0]}
        site["controlPlaneBackup"] = {**common, "sshClientPublicKey": key(7)}
        site["applicationBackup"] = {**common, "sshClientPublicKey": key(8), "dailyAt": "01:00", "keepDaily": 14,
                                     "keepWeekly": 8, "keepMonthly": 0, "checkDataPercent": 100, "application": application()}
        self.assertIs(nixos.validate(site), site)
        for field, value in (("dailyAt", "03:30"), ("dailyAt", "04:15"), ("dailyAt", "1:30"), ("keepDaily", 0),
                             ("keepMonthly", -1), ("keepMonthly", 121), ("checkDataPercent", 0), ("checkDataPercent", "5%"),
                             ("password", "inline-secret"), ("sshClientPublicKey", key(7))):
            broken = json.loads(json.dumps(site))
            broken["applicationBackup"][field] = value
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                nixos.validate(broken)
        broken = json.loads(json.dumps(site))
        broken["controlPlaneBackup"]["dailyAt"] = "00:30"
        with self.assertRaisesRegex(ValueError, "60 minutes"):
            nixos.validate(broken)
        broken["applicationBackup"]["dailyAt"], broken["controlPlaneBackup"]["dailyAt"] = "00:20", "23:50"
        with self.assertRaisesRegex(ValueError, "60 minutes"):
            nixos.validate(broken)
        broken["applicationBackup"]["dailyAt"] = "01:00"
        broken["controlPlaneBackup"]["dailyAt"] = "02:00"
        self.assertIs(nixos.validate(broken), broken)

    def test_scheduled_application_allowlist_is_public_and_matches_the_api_endpoint(self):
        site = configured()
        site["applicationBackup"] = {"enabled": False, "application": application()}
        self.assertIs(nixos.validate(site), site)
        for mutate in (lambda value: value.update(server="https://10.50.0.99:6443"), lambda value: value.update(password="inline-secret"),
                       lambda value: value.update(readerImage="registry.example.test/postgres:latest"),
                       lambda value: value["volumes"]["redis"].update(token="inline-secret")):
            broken = json.loads(json.dumps(site))
            mutate(broken["applicationBackup"]["application"])
            with self.subTest(), self.assertRaises(ValueError) as error:
                nixos.validate(broken)
            self.assertNotIn("inline-secret", str(error.exception))

    def test_generic_is_default_and_legacy_inventory_still_validates(self):
        self.assertEqual(nixos.example()["nodes"][0]["hardwareProfile"], "generic")
        site = configured()
        del site["nodes"][0]["hardwareProfile"]
        self.assertIs(nixos.validate(site), site)

    def test_rejects_unknown_hardware_profile(self):
        site = configured()
        site["nodes"][0]["hardwareProfile"] = "guess"
        with self.assertRaisesRegex(ValueError, "hardwareProfile"):
            nixos.validate(site)

    def test_generic_render_requires_and_copies_each_hardware_file(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            site = configured("ha-lab")
            for node in site["nodes"]:
                node["hardwareProfile"] = "generic"
            hardware = directory / "detected"
            hardware.mkdir()
            output = directory / "bundle"
            with self.assertRaisesRegex(ValueError, "hardware-dir"):
                nixos.render(site, output)
            with self.assertRaisesRegex(ValueError, "hardware file"):
                nixos.render(site, output, hardware)
            self.assertFalse(output.exists())
            for node in site["nodes"]:
                (hardware / f"{node['name']}.nix").write_text('{ ... }: { boot.initrd.availableKernelModules = [ "nvme" ]; }')
            (hardware / "private-key").write_text("not part of the bundle")
            nixos.render(site, output, hardware)
            self.assertEqual(len(list((output / "hardware").iterdir())), 4)
            self.assertTrue((output / "install-node.py").is_file())
            self.assertFalse((output / "hardware/private-key").exists())

    def test_hardware_capture_must_not_be_empty_or_a_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            site = configured()
            site["nodes"][0]["hardwareProfile"] = "generic"
            hardware = directory / "flow-lab-01.nix"
            hardware.write_text("")
            with self.assertRaisesRegex(ValueError, "empty"):
                nixos.render(site, directory / "bundle", directory)
            hardware.unlink()
            hardware.symlink_to(directory / "missing")
            with self.assertRaisesRegex(ValueError, "regular hardware"):
                nixos.render(site, directory / "bundle", directory)

    def test_render_refuses_nested_source_links_before_copying(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            source = directory / "source"
            shutil.copytree(nixos.SOURCE, source)
            token = directory / "private-token"
            token.write_text("never-copy-this")
            (source / "modules/accidental-link.nix").symlink_to(token)
            site = configured()
            with patch.object(nixos, "SOURCE", source), self.assertRaisesRegex(ValueError, "without symlinks"):
                nixos.render(site, directory / "output")
            self.assertFalse((directory / "output").exists())

    def test_controller_bytecode_caches_do_not_change_portable_bundles(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            source = directory / "source"
            shutil.copytree(nixos.SOURCE, source)
            cache = source / "modules/__pycache__"
            cache.mkdir(exist_ok=True)
            (cache / "local.cpython.pyc").write_bytes(b"\xffcontroller-specific-bytecode")
            (source / "modules/legacy.pyc").write_bytes(b"\xfflegacy-bytecode")
            (source / "modules/.DS_Store").write_bytes(b"controller metadata")
            with patch.object(nixos, "SOURCE", source):
                output = nixos.render(configured(), directory / "output")
            self.assertFalse(any(p.name == "__pycache__" or p.suffix == ".pyc" or p.name == ".DS_Store"
                                 for p in output.rglob("*")))
            self.assertTrue((output / "modules/application-restore.py").is_file())

    def test_examples_are_incomplete_until_operator_provides_keys_and_disks(self):
        for profile in ("single", "ha-lab"):
            with self.subTest(profile=profile), self.assertRaises(ValueError):
                nixos.validate(nixos.example(profile))

    def test_first_node_and_three_node_backup_profile_validate(self):
        for profile, count, ram in (("single", 1, 8192), ("ha-lab", 4, 28672)):
            site = configured(profile)
            self.assertIs(nixos.validate(site), site)
            self.assertEqual(len(site["nodes"]), count)
            self.assertEqual(sum(node["vm"]["memoryMiB"] for node in site["nodes"]), ram)

    def test_rejects_pod_overlap_with_observed_slash_eight_network(self):
        for field in ("podCIDR", "serviceCIDR"):
            site = configured()
            site["network"]["prefixLength"] = 8
            site["cluster"][field] = "10.42.0.0/16"
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "overlaps"):
                nixos.validate(site)

    def test_rejects_pod_service_overlap_and_noncanonical_networks(self):
        for value in ("172.20.0.0/16", "172.21.1.1/16", "127.0.0.0/16", "8.8.0.0/16"):
            site = configured()
            site["cluster"]["serviceCIDR"] = value
            with self.subTest(value=value), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_rejects_duplicate_reserved_or_unreachable_node_addresses(self):
        for value in ("10.50.0.71", "10.50.0.1", "11.50.0.72", "127.0.0.1", "10.0.0.0", "10.255.255.255"):
            site = configured("ha-lab")
            site["nodes"][1]["ipv4"] = value
            with self.subTest(value=value), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_rejects_even_control_plane_count_and_invalid_roles(self):
        site = configured("ha-lab")
        site["nodes"].pop(2)
        with self.assertRaisesRegex(ValueError, "quorum"):
            nixos.validate(site)
        for roles in (["backup", "worker"], ["storage"], ["worker", "worker"], ["unknown"], [{}]):
            site = configured()
            site["nodes"][0]["roles"] = roles
            with self.subTest(roles=roles), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_dedicated_worker_labels_and_taints_validate(self):
        site = configured("ha-lab")
        site["nodes"][0]["labels"] = {"flow-like.io/dedicated": "embedding"}
        site["nodes"][0]["taints"] = ["flow-like.io/dedicated=embedding:NoSchedule"]
        self.assertIs(nixos.validate(site), site)

    def test_rejects_unscoped_reserved_or_malformed_labels_and_taints(self):
        for labels in ({"kubernetes.io/role": "x"}, {"flow-like.io/execution": "false"}, {"flow-like.io/a": "bad value"},
                       {"flow-like.io/a": 1}, ["flow-like.io/a=b"]):
            site = configured("ha-lab")
            site["nodes"][0]["labels"] = labels
            with self.subTest(labels=labels), self.assertRaisesRegex(ValueError, "labels"):
                nixos.validate(site)
        for taints in (["flow-like.io/a=b"], ["flow-like.io/a=b:Evict"], ["node-role.kubernetes.io/x=y:NoSchedule"],
                       ["flow-like.io/a=b:NoSchedule"] * 2, [{}], "flow-like.io/a=b:NoSchedule"):
            site = configured("ha-lab")
            site["nodes"][0]["taints"] = taints
            with self.subTest(taints=taints), self.assertRaisesRegex(ValueError, "taints"):
                nixos.validate(site)
        site = configured("ha-lab")
        backup = next(node for node in site["nodes"] if node["roles"] == ["backup"])
        backup["labels"] = {"flow-like.io/dedicated": "backup"}
        with self.assertRaisesRegex(ValueError, "Kubernetes nodes"):
            nixos.validate(site)

    def test_rejects_non_runtime_token_paths_and_inline_credentials(self):
        for token in ("plain-token", "/nix/store/token", "/var/lib/../etc/token", "/var/lib/token;id"):
            site = configured()
            site["cluster"]["tokenFile"] = token
            with self.subTest(token=token), self.assertRaises(ValueError):
                nixos.validate(site)
        for scope in ((), ("admin",), ("cluster",), ("network",), ("nodes", 0)):
            site = configured()
            target = site
            for component in scope:
                target = target[component]
            target["password"] = "private-marker-never-print"
            with self.assertRaises(ValueError) as error:
                nixos.validate(site)
            self.assertNotIn("private-marker", str(error.exception))

    def test_rejects_placeholder_keys(self):
        for key in ("ssh-ed25519 REPLACE_ME", "-----BEGIN OPENSSH PRIVATE KEY-----", 'command="id" ssh-ed25519 AAAA', "ssh-ed25519 AAAA\nsecond"):
            site = configured()
            site["admin"]["sshAuthorizedKeys"] = [key]
            with self.subTest(key=key), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_truncated_ssh_key_cannot_lock_operator_out(self):
        key_type = b"ssh-ed25519"
        blob = len(key_type).to_bytes(4, "big") + key_type + (32).to_bytes(4, "big") + b"x"
        site = configured()
        site["admin"]["sshAuthorizedKeys"] = ["ssh-ed25519 " + base64.b64encode(blob).decode()]
        with self.assertRaisesRegex(ValueError, "SSH public keys"):
            nixos.validate(site)

    def test_upstream_dns_cannot_depend_on_cluster_network_or_hosts(self):
        for value in ("172.20.0.10", "172.21.0.10", "10.50.0.71"):
            site = configured()
            site["network"]["dnsServers"] = [value]
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "Upstream DNS"):
                nixos.validate(site)

    def test_rejects_duplicate_or_invalid_disks(self):
        for field, value in (("rootUUID", None), ("efiUUID", "/dev/sda1"), ("dataUUID", "11111111-1111-4111-8111-111111111111")):
            site = configured()
            site["nodes"][0][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_joining_nodes_never_point_at_themselves_for_initial_bootstrap(self):
        site = configured("ha-lab")
        site["cluster"]["bootstrapNode"] = "flow-lab-02"
        with self.assertRaisesRegex(ValueError, "bootstrap node"):
            nixos.validate(site)

    def test_api_endpoint_must_be_https_literal_ipv4_without_credentials(self):
        for endpoint in ("http://10.50.0.71:6443", "https://user:password@10.50.0.71:6443", "https://10.50.0.71:6443/other", "https://10.50.0.75:6443", "https://10.50.0.71:6443?x=1"):
            site = configured()
            site["cluster"]["apiServer"] = endpoint
            with self.subTest(endpoint=endpoint), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_json_duplicate_keys_fail(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "site.json"
            path.write_text('{"schemaVersion": 1, "schemaVersion": 2}')
            with self.assertRaisesRegex(ValueError, "duplicate"):
                nixos.read_config(path)

    def test_render_is_private_self_contained_and_never_overwrites(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "bundle"
            site = configured()
            nixos.render(site, output)
            self.assertEqual(json.loads((output / "site.json").read_text()), site)
            self.assertEqual(stat.S_IMODE(output.stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((output / "site.json").stat().st_mode), 0o600)
            self.assertTrue((output / "flake.nix").is_file())
            self.assertTrue((output / "modules/k3s.nix").is_file())
            self.assertTrue((output / "tests/configuration.nix").is_file())
            with self.assertRaises(FileExistsError):
                nixos.render(site, output)
            self.assertEqual(json.loads((output / "site.json").read_text()), site)

    def test_invalid_config_never_creates_output(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "bundle"
            with self.assertRaises(ValueError):
                nixos.render(nixos.example(), output)
            self.assertFalse(output.exists())

    def test_init_refuses_existing_file_or_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "existing"
            path.write_text("preserve")
            link = Path(directory) / "link"
            link.symlink_to(path)
            for target in (path, link):
                with self.assertRaises(FileExistsError):
                    nixos.write_json(target, configured())
            self.assertEqual(path.read_text(), "preserve")


if __name__ == "__main__":
    unittest.main()
