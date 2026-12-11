"""Exercise provisioning ownership and fresh-install boundaries without modifying a host."""

import copy
from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parents[1]))
import machines
import nixos
from test_nixos import configured


def managed_site():
    site = configured()
    node = site["nodes"][0]
    for field in ("rootUUID", "efiUUID", "dataUUID"):
        del node[field]
    node["storage"] = {"mode": "managed",
                       "osDisk": "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0",
                       "dataDisk": "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1"}
    return site


def provider():
    return {"endpoint": "https://pve.example.test:8006/", "nodeName": "pve", "bridge": "vmbr1",
            "datastoreId": "local-lvm", "isoDatastoreId": "local", "excludedNodeNames": [],
            "machines": {"flow-lab-01": {"vmId": 271, "installerIsoId": "local:iso/node.iso"}}}


def blank_machine(arguments):
    if arguments[0] == "sh":
        return ""
    if arguments[0] == "ip":
        return json.dumps([{"addr_info": [{"local": "10.50.0.71", "prefixlen": 24}]}])
    if arguments[0] == "wipefs":
        return ""
    if arguments[0] == "lsblk":
        data = arguments[-1].endswith("drive-scsi1")
        return json.dumps({"blockdevices": [{"path": "/dev/sdb" if data else "/dev/sda", "type": "disk",
                           "size": (100 if data else 80) * 1024 ** 3, "fstype": None,
                           "mountpoints": [None], "ro": False, "serial": "flow-lab-01-data" if data else "flow-lab-01-os", "model": "QEMU"}]})
    if arguments[0] == "nixos-generate-config":
        return '{ ... }: { boot.initrd.availableKernelModules = [ "nvme" ]; }\n'
    raise AssertionError(arguments)


class ManagedInventoryTests(unittest.TestCase):
    def test_normal_python_helper_import_keeps_bundle_clean(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            bundle = nixos.render(managed_site(), directory / "nix")
            original_paths = set(bundle.rglob("*"))
            scripts = directory / "scripts"
            scripts.mkdir()
            for name in ("machines.py", "nixos.py"):
                shutil.copyfile(Path(machines.__file__).parent / name, scripts / name)
            environment = os.environ.copy()
            environment.pop("PYTHONDONTWRITEBYTECODE", None)
            environment.pop("PYTHONPYCACHEPREFIX", None)
            result = subprocess.run([sys.executable, str(scripts / "machines.py"), "--help"],
                                    env=environment, capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(list((scripts / "__pycache__").glob("nixos.*.pyc")))
            self.assertEqual(set(bundle.rglob("*")), original_paths)
            _, node = machines.installer.select_node(bundle, "flow-lab-01")
            self.assertEqual(node["name"], "flow-lab-01")

    def test_existing_and_managed_modes_stay_separate(self):
        site = managed_site()
        self.assertIs(nixos.validate(site), site)
        site["nodes"][0]["rootUUID"] = "11111111-1111-4111-8111-111111111111"
        with self.assertRaisesRegex(ValueError, "cannot be combined"):
            nixos.validate(site)
        with self.assertRaisesRegex(ValueError, "existing UUID"):
            machines.installer.expected_mounts(managed_site()["nodes"][0], Path("/mnt"))

    def test_managed_disks_must_be_distinct_whole_stable_identifiers(self):
        for value in ("/dev/sda", "/dev/disk/by-id/disk-part1", "/dev/disk/by-id/../sda", None,
                      managed_site()["nodes"][0]["storage"]["dataDisk"]):
            site = managed_site()
            site["nodes"][0]["storage"]["osDisk"] = value
            with self.subTest(value=value), self.assertRaises(ValueError):
                nixos.validate(site)

    def test_installer_only_render_does_not_invent_generic_hardware(self):
        with tempfile.TemporaryDirectory() as directory:
            site = managed_site()
            site["nodes"][0]["hardwareProfile"] = "generic"
            output = Path(directory) / "iso-bundle"
            nixos.render(site, output, installer_only=True)
            self.assertFalse((output / "hardware").exists())
            with self.assertRaisesRegex(ValueError, "hardware-dir"):
                nixos.render(site, Path(directory) / "host-bundle")


class ProvisionTests(unittest.TestCase):
    def test_cpu_model_override_survives_workspace_render(self):
        with tempfile.TemporaryDirectory() as directory:
            settings = provider()
            settings["machines"]["flow-lab-01"]["cpuType"] = "host"
            output = machines.provision(managed_site(), settings, Path(directory) / "work")
            actual = json.loads((output / "terraform.tfvars.json").read_text())
            self.assertEqual(actual["proxmox"]["machines"]["flow-lab-01"]["cpuType"], "host")
        for value in (None, 3, "", "host,flags=+avx", "host\n"):
            settings = provider()
            settings["machines"]["flow-lab-01"]["cpuType"] = value
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "cpuType"):
                machines.provider_settings(managed_site(), settings)

    def test_ownership_update_preserves_state_and_excludes_existing_nodes(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            source = directory / "module"
            source.mkdir()
            (source / "main.tf").write_text("# fixture\n")
            site = managed_site()
            existing = configured()["nodes"][0]
            existing.update(name="existing-worker", ipv4="10.50.0.75", roles=["worker", "storage"])
            site["nodes"].append(existing)
            output = directory / "work"
            with patch.object(machines, "PROXMOX", source):
                machines.provision(site, provider(), output)
                (output / "terraform.tfstate").write_bytes(b"encrypted-state-fixture")
                machines.provision(site, provider(), output)
                self.assertEqual((output / "terraform.tfstate").read_bytes(), b"encrypted-state-fixture")
                self.assertEqual(json.loads((output / "terraform.tfvars.json").read_text())["proxmox"]["excludedNodeNames"], ["existing-worker"])
                changed = provider()
                changed["endpoint"] = "https://different.example.test:8006"
                with self.assertRaisesRegex(ValueError, "identity"):
                    machines.provision(site, changed, output)
                changed = provider()
                changed["machines"]["flow-lab-01"]["vmId"] = 272
                with self.assertRaisesRegex(ValueError, "Retain"):
                    machines.provision(site, changed, output)
                self.assertEqual(json.loads((output / "terraform.tfvars.json").read_text())["proxmox"]["machines"]["flow-lab-01"]["vmId"], 271)

    def test_rejects_existing_nodes_exclusions_credentials_and_wrong_disk_slots(self):
        with self.assertRaisesRegex(ValueError, "managed disks"):
            machines.provider_settings(configured(), provider())
        for change in ({"excludedNodeNames": ["flow-lab-01"]}, {"excludedVmIds": [271]},
                       {"endpoint": "https://user:password@pve.example.test"}, {"apiToken": "private"}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                machines.provider_settings(managed_site(), {**provider(), **change})
        site = managed_site()
        site["nodes"][0]["storage"]["osDisk"] = "/dev/disk/by-id/wrong-disk"
        with self.assertRaisesRegex(ValueError, "disk identifier"):
            machines.provider_settings(site, provider())

    def test_refuses_unowned_directory_and_symlinked_workspace_files(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            module = directory / "module"
            module.mkdir()
            (module / "main.tf").write_text("# fixture\n")
            with patch.object(machines, "PROXMOX", module):
                with self.assertRaisesRegex(ValueError, "unowned"):
                    machines.provision(managed_site(), provider(), directory)
                output = directory / "owned"
                machines.provision(managed_site(), provider(), output)
                target = directory / "untouched"
                target.write_text("keep")
                (output / "main.tf").unlink()
                (output / "main.tf").symlink_to(target)
                with self.assertRaisesRegex(ValueError, "non-regular"):
                    machines.provision(managed_site(), provider(), output)
                self.assertEqual(target.read_text(), "keep")


class InstallationTests(unittest.TestCase):
    def test_proxmox_disk_slots_require_the_selected_nodes_serials(self):
        site = managed_site()
        node = site["nodes"][0]
        for field in ("osDisk", "dataDisk"):
            for serial in (None, "", "other-node-os", "drive-scsi0"):
                def changed(arguments):
                    result = blank_machine(arguments)
                    if arguments[0] == "lsblk" and arguments[-1] == node["storage"][field]:
                        result = json.loads(result)
                        result["blockdevices"][0]["serial"] = serial
                        return json.dumps(result)
                    return result
                with self.subTest(field=field, serial=serial), self.assertRaisesRegex(ValueError, "disk serial"):
                    machines.inspect_machine(site, node, changed)

    def test_generic_host_does_not_require_proxmox_serials(self):
        site = managed_site()
        node = site["nodes"][0]
        node["hardwareProfile"] = "generic"
        def vendor_disks(arguments):
            result = blank_machine(arguments)
            if arguments[0] == "lsblk":
                result = json.loads(result)
                result["blockdevices"][0]["serial"] = "vendor-serial"
                return json.dumps(result)
            return result
        self.assertEqual(len(machines.inspect_machine(site, node, vendor_disks)), 2)

    def test_blank_disks_inspected_and_aliases_to_same_disk_rejected(self):
        site = managed_site()
        node = site["nodes"][0]
        self.assertEqual(len(machines.inspect_machine(site, node, blank_machine)), 2)
        def alias(arguments):
            result = blank_machine(arguments)
            if arguments[0] == "lsblk":
                result = result.replace('"/dev/sdb"', '"/dev/sda"')
            return result
        with self.assertRaisesRegex(ValueError, "same disk"):
            machines.inspect_machine(site, node, alias)

    def test_refuses_partitioned_mounted_readonly_formatted_and_small_disks(self):
        for change in ({"children": [{"path": "/dev/sda1"}]}, {"fstype": "ext4"}, {"ro": True},
                       {"mountpoints": ["/"]}, {"size": 1}, {"type": "part"}):
            def changed(arguments):
                result = blank_machine(arguments)
                if arguments[0] == "lsblk":
                    result = json.loads(result)
                    result["blockdevices"][0].update(change)
                    return json.dumps(result)
                return result
            with self.subTest(change=change), self.assertRaises(ValueError):
                machines.inspect_machine(managed_site(), managed_site()["nodes"][0], changed)

    def test_rejects_wrong_ip_prefix_and_hidden_disk_signatures(self):
        for command, replacement in (("ip", '[{"addr_info": [{"local":"10.50.0.71","prefixlen":8}]}]'),
                                     ("wipefs", "gpt\n")):
            def changed(arguments):
                return replacement if arguments[0] == command else blank_machine(arguments)
            with self.subTest(command=command), self.assertRaises(ValueError):
                machines.inspect_machine(managed_site(), managed_site()["nodes"][0], changed)

    def test_hardware_capture_is_repeatable_but_refuses_overwrite(self):
        with tempfile.TemporaryDirectory() as directory:
            node = managed_site()["nodes"][0]
            target = machines.capture_hardware(node, directory, blank_machine)
            self.assertEqual(machines.capture_hardware(node, directory, blank_machine), target)
            target.write_text("operator-edited hardware")
            with self.assertRaises(FileExistsError):
                machines.capture_hardware(node, directory, blank_machine)

    def test_install_requires_matching_plan_and_keeps_secret_out_of_flake_and_arguments(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            site = managed_site()
            bundle = nixos.render(site, directory / "bundle")
            token = directory / "token"
            token.write_text("private-test-token\n")
            token.chmod(0o600)
            args = SimpleNamespace(bundle=bundle, node="flow-lab-01", identity=directory / "id", known_hosts=directory / "known_hosts",
                                   ssh_user="root", token_file=token, apply=False, confirm_plan=None)
            with patch.object(machines, "remote", side_effect=lambda a, n, command: blank_machine(command)), \
                    patch.object(machines, "evaluate_host") as evaluate, \
                    patch.object(machines.subprocess, "run") as execute, redirect_stdout(io.StringIO()):
                machines.install(args)
                execute.assert_not_called()
                args.apply = True
                args.confirm_plan = "wrong"
                with self.assertRaisesRegex(ValueError, "confirm-plan"):
                    machines.install(args)
                execute.assert_not_called()
                disks = machines.inspect_machine(site, site["nodes"][0], blank_machine)
                args.confirm_plan = machines.plan_hash(bundle, site["nodes"][0], disks)
                def verify_command(command, **kwargs):
                    self.assertNotIn("private-test-token", " ".join(command))
                    self.assertIn("kexec,disko,install", command)
                    self.assertIn("--copy-host-keys", command)
                    extra = Path(command[command.index("--extra-files") + 1])
                    secret = extra / site["cluster"]["tokenFile"].lstrip("/")
                    self.assertEqual(secret.read_text(), "private-test-token\n")
                    self.assertEqual(secret.stat().st_mode & 0o777, 0o600)
                    self.assertTrue((extra / "etc/nixos/flake.lock").exists())
                execute.side_effect = verify_command
                machines.install(args)
                execute.assert_called_once()
                self.assertEqual(evaluate.call_count, 3)
                execute.reset_mock()
                evaluate.side_effect = ValueError("configuration evaluation failed")
                with self.assertRaisesRegex(ValueError, "evaluation failed"):
                    machines.install(args)
                execute.assert_not_called()
            self.assertFalse(any("private-test-token" in path.read_text() for path in bundle.rglob("*") if path.is_file()))

    def test_plan_changes_when_disk_identity_or_configuration_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            site = managed_site()
            bundle = nixos.render(site, Path(directory) / "bundle")
            disks = machines.inspect_machine(site, site["nodes"][0], blank_machine)
            first = machines.plan_hash(bundle, site["nodes"][0], disks)
            changed = copy.deepcopy(disks)
            changed[0]["serial"] = "replacement"
            self.assertNotEqual(first, machines.plan_hash(bundle, site["nodes"][0], changed))
            (bundle / "site.json").write_text("changed configuration")
            self.assertNotEqual(first, machines.plan_hash(bundle, site["nodes"][0], disks))

    def test_preflight_requires_the_live_installer_variant_before_disk_access(self):
        def installed_host(arguments):
            self.assertEqual(arguments[0], "sh")
            self.assertIn('test "${VARIANT_ID:-}" = installer', arguments[2])
            raise ValueError("Not an installer")
        with self.assertRaisesRegex(ValueError, "Not an installer"):
            machines.inspect_machine(managed_site(), managed_site()["nodes"][0], installed_host)


if __name__ == "__main__":
    unittest.main()
