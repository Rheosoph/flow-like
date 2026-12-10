"""Exercise maintenance boundaries, stream failures and backup-set completion."""

import copy
import base64
import contextlib
import datetime
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("application_backup", Path(__file__).parents[2] / "nix/modules/application-backup.py")
app = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(app)


def config():
    return {"schemaVersion": 1, "server": "https://192.0.2.11:6443", "clusterUID": "11111111-1111-1111-1111-111111111111",
            "namespace": "flow-like", "release": "flow-like", "database": {"cluster": "flow-like-db", "name": "flowlike"},
            "volumes": {"rustfs": {"claim": "data-flow-like-rustfs-0", "controller": "flow-like-rustfs"},
                        "redis": {"claim": "flow-like-redis", "controller": "flow-like-redis"}},
            "secrets": ["flow-like-database"], "configMaps": ["flow-like-config"],
            "readerImage": "example.invalid/postgres@sha256:" + "a" * 64, "restoreStorageClass": "longhorn-r1", "excludedComponents": []}


def metadata(name, component=None):
    return {"name": name, "namespace": "flow-like", "uid": name + "-uid", "labels": {app.INSTANCE: "flow-like", **({app.COMPONENT: component} if component else {})}}


class Client:
    def __init__(self):
        self.config = config()
        self.prefix = ["kubectl"]
        self.calls = []
        self.objects = {
            ("namespace", "kube-system"): {"metadata": {"uid": self.config["clusterUID"]}},
            ("namespace", "flow-like"): {"metadata": {"uid": "application-namespace-uid"}},
            ("hpa", None): {"items": []}, ("daemonset", None): {"items": []},
            ("cronjob", None): {"items": []}, ("pods", None): {"items": []}, ("jobs", None): {"items": []},
            ("deployment", None): {"items": []}, ("statefulset", None): {"items": []},
            ("clusters.postgresql.cnpg.io", "flow-like-db"): {"metadata": {"name": "flow-like-db", "uid": "database-uid", "labels": {"app.kubernetes.io/managed-by": "flow-like-database-bootstrap"}},
                "status": {"currentPrimary": "flow-like-db-1", "conditions": [{"type": "Ready", "status": "True"}]}, "spec": {}},
            ("secret", "flow-like-database"): {"kind": "Secret", "metadata": metadata("flow-like-database"), "data": {
                key: base64.b64encode(f"postgresql://{role}:private-test-value@source/flowlike".encode()).decode()
                for key, role in zip(("DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"), ("flowlike_migration", "flowlike_api", "flowlike_audit"))}},
            ("configmap", "flow-like-config"): {"kind": "ConfigMap", "metadata": metadata("flow-like-config"), "data": {}},
        }
        for component in ("api", "execution-manager", "queue-bridge", "redis", "rustfs", "object-gateway"):
            kind = "statefulset" if component == "rustfs" else "deployment"
            name = "flow-like-" + component
            manifest = {"kind": kind, "metadata": metadata(name, component), "spec": {"replicas": 1,
                        "selector": {"matchLabels": {app.INSTANCE: "flow-like", app.COMPONENT: component}}, "template": {"spec": {"volumes": []}}}}
            if component == "redis":
                manifest["spec"]["template"]["spec"]["volumes"].append({"persistentVolumeClaim": {"claimName": name}})
            self.objects[(kind, None)]["items"].append(manifest)
            self.objects[(kind, name)] = manifest
        for component, volume in self.config["volumes"].items():
            self.objects[("pvc", volume["claim"])] = {"metadata": metadata(volume["claim"]), "status": {"phase": "Bound"}}

    def get(self, kind, name=None, namespace=True, optional=False):
        self.calls.append(("get", kind, name))
        if optional and (kind, name) not in self.objects:
            return None
        return copy.deepcopy(self.objects[(kind, name)])

    def patch(self, resource, path, old, new):
        self.calls.append(("patch", resource["name"], path, old, new))
        self.objects[(resource["kind"], resource["name"])]["spec"][path.rsplit("/", 1)[-1]] = new

    def command(self, *args, input_value=None):
        self.calls.append(("command", args))
        return b'{"items": []}'


class ApplicationBackupTests(unittest.TestCase):
    def test_strict_public_configuration_and_pinned_reader(self):
        self.assertEqual(app.validate(config()), config())
        for mutate in (lambda c: c.update(password="secret"), lambda c: c.update(readerImage="example.invalid/latest"),
                       lambda c: c.update(namespace="kube-system"), lambda c: c.update(secrets=["x", "x"]),
                       lambda c: c.update(secrets=[{}]), lambda c: c.update(excludedComponents=["api"]),
                       lambda c: c["volumes"]["redis"].update(claim="../other")):
            value = config()
            mutate(value)
            with self.assertRaises(ValueError):
                app.validate(value)

    def test_plan_never_fetches_secret_data_and_export_is_allowlisted(self):
        client = Client()
        plan = app.inventory(client)
        self.assertNotIn("resources", plan)
        self.assertFalse(any(c[1] == "secret" for c in client.calls))
        record = app.inventory(client, include_data=True)
        self.assertEqual(len(record["resources"]), 2)
        self.assertEqual([c for c in client.calls if c[1] == "secret"], [("get", "secret", "flow-like-database")])
        client.objects[("secret", "flow-like-database")]["metadata"]["labels"] = {}
        with self.assertRaisesRegex(ValueError, "ownership"):
            app.inventory(client, include_data=True)

    def test_refuses_active_execution_before_any_mutation_but_accepts_idle_slot(self):
        client = Client()
        pod = {"metadata": metadata("warm", "execution-sandbox"), "status": {"phase": "Running"}}
        client.objects[("pods", None)]["items"] = [pod]
        app.inventory(client)
        pod["metadata"]["labels"]["flow-like.io/run"] = "active-run"
        with self.assertRaisesRegex(ValueError, "Active executions"):
            app.inventory(client)
        self.assertTrue(all(c[0] == "get" for c in client.calls))

    def test_refuses_autoscalers_unknown_writers_and_unbound_volume(self):
        for key, value in ((('hpa', None), {"items": [{"metadata": metadata("hpa")}]}),
                           (('daemonset', None), {"items": [{}]}),
                           (('pvc', 'flow-like-redis'), {"metadata": metadata("flow-like-redis"), "status": {"phase": "Pending"}})):
            client = Client()
            client.objects[key] = value
            with self.assertRaises(ValueError):
                app.inventory(client)
        client = Client()
        client.objects[("deployment", None)]["items"][0]["metadata"]["labels"][app.COMPONENT] = "unknown-writer"
        with self.assertRaisesRegex(ValueError, "Unexpected controller"):
            app.inventory(client)

    def test_replacement_blocks_resume_before_changes(self):
        client = Client()
        journal = {"inventory": app.inventory(client), "readers": []}
        client.objects[("deployment", "flow-like-api")]["metadata"]["uid"] = "replacement"
        with self.assertRaisesRegex(ValueError, "replaced"):
            app.resume(client, journal, Path("/unused"))
        self.assertFalse(any(c[0] == "patch" for c in client.calls))

    def test_monitoring_exclusion_is_explicit_and_never_paused_or_allowed_to_mount_app_data(self):
        client = Client()
        monitor = {"kind": "Deployment", "metadata": metadata("flow-like-grafana", "grafana"),
                   "spec": {"replicas": 1, "selector": {"matchLabels": {app.COMPONENT: "grafana"}}, "template": {"spec": {"volumes": []}}}}
        client.objects[("deployment", None)]["items"].append(monitor)
        client.objects[("deployment", "flow-like-grafana")] = monitor
        with self.assertRaisesRegex(ValueError, "Unexpected controller"):
            app.inventory(client)
        client.config["excludedComponents"] = ["grafana"]
        journal = {"inventory": app.inventory(client), "readers": []}
        self.assertEqual(len(journal["inventory"]["excludedControllers"]), 1)
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "wait_absent"):
            path = Path(temporary) / "journal.json"
            app.pause(client, journal, path)
            app.resume(client, journal, path)
        self.assertFalse(any(c[0] == "patch" and c[1] == "flow-like-grafana" for c in client.calls))
        monitor["metadata"]["uid"] = "replacement"
        with self.assertRaisesRegex(ValueError, "replaced"):
            app.check_uids(client, journal)
        monitor["spec"]["template"]["spec"]["volumes"] = [{"persistentVolumeClaim": {"claimName": "flow-like-redis"}}]
        with self.assertRaisesRegex(ValueError, "application data volume"):
            app.inventory(client)

    def test_pause_order_and_journal_survive_failure(self):
        client = Client()
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "journal.json"
            journal = {"inventory": app.inventory(client), "state": "planned"}
            with patch.object(app, "wait_absent"):
                app.pause(client, journal, path)
            order = [c[1] for c in client.calls if c[0] == "patch"]
            self.assertLess(order.index("flow-like-api"), order.index("flow-like-execution-manager"))
            self.assertLess(order.index("flow-like-execution-manager"), order.index("flow-like-redis"))
            self.assertLess(order.index("flow-like-object-gateway"), order.index("flow-like-rustfs"))
            self.assertEqual(json.loads(path.read_text())["state"], "paused")
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_reader_has_no_credentials_and_can_only_read_selected_volume(self):
        for component, uid in (("rustfs", 10001), ("redis", 999)):
            pod = app.reader_pod(config(), "a" * 32, component)
            self.assertFalse(pod["spec"]["automountServiceAccountToken"])
            self.assertEqual(pod["spec"]["securityContext"]["runAsUser"], uid)
            self.assertTrue(pod["spec"]["volumes"][0]["persistentVolumeClaim"]["readOnly"])
            self.assertTrue(pod["spec"]["containers"][0]["volumeMounts"][0]["readOnly"])
            self.assertNotIn("secret", json.dumps(pod).lower())

    def test_unfinished_maintenance_blocks_new_backup_before_any_cluster_read(self):
        client = Client()
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "BASE", Path(temporary)):
            path = Path(temporary) / "operations" / ("a" * 32) / "journal.json"
            path.parent.mkdir(parents=True)
            app.save(path, {"state": "paused"})
            for mode in ("hot", "cold"):
                with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, "explicit resume"):
                    app.backup(client, None, {}, mode)
            self.assertEqual(client.calls, [])
            app.save(path, {"state": "resumed"})
            app.require_resumed_operations()
            app.save(path, {"mode": "hot", "state": "failed", "readers": []})
            app.require_resumed_operations()

    def test_missing_reader_is_already_cleaned_and_endpoint_migration_keeps_identity(self):
        client = Client()
        app.remove_reader(client, {"name": "already-removed", "uid": "original"})
        self.assertFalse(any(c[0] != "get" for c in client.calls))
        migrated = config()
        migrated["server"] = "https://192.0.2.15:6443"
        self.assertTrue(app.same_application(config(), migrated))
        migrated["clusterUID"] = "different"
        self.assertFalse(app.same_application(config(), migrated))

    def test_failed_stream_leaves_journal_without_secret_contents_or_commit(self):
        client = Client()
        client.objects[("deployment", "flow-like-api")]["spec"]["template"]["spec"]["containers"] = [{"env": [{"name": "SECRET", "value": "inline-sensitive-value"}]}]
        class Transport:
            def checked_repository(self, settings): pass
            def ensure_escrow(self, settings): pass
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "BASE", Path(temporary)), patch.object(app, "run", return_value=b'{}'), patch.object(app, "wait_absent"), \
                patch.object(app, "database_snapshot", side_effect=lambda client, pod: contextlib.nullcontext(("0-1", {}))), \
                patch.object(app, "snapshot", side_effect=ValueError("stream failed")), patch.object(app, "resume") as resume, patch.object(app, "retain") as retain:
            with self.assertRaisesRegex(ValueError, "stream failed"):
                app.backup(client, Transport(), {"sourceNode": "test"}, "cold")
            retain.assert_not_called()
            resume.assert_not_called()
            path = next(Path(temporary).glob("operations/*/journal.json"))
            text = path.read_text()
            self.assertNotIn("private-test-value", text)
            self.assertNotIn("inline-sensitive-value", text)
            journal = json.loads(text)
            self.assertEqual(journal["state"], "paused")
            self.assertNotIn("manifestSnapshot", journal)
            self.assertTrue(all(client.objects[("deployment", name)]["spec"]["replicas"] == 0 for name in ("flow-like-api", "flow-like-execution-manager")))


def executable(directory, name, body):
    path = Path(directory) / name
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(0o700)
    return path


def snapshot_record(identifier, operation, component, moment, mode="hot"):
    return {"id": identifier, "time": moment.isoformat(),
            "tags": [app.OWNER, "set:" + operation, "mode:" + mode, "component:" + component]}


class HotBackupTests(unittest.TestCase):
    def test_hot_backup_keeps_writers_running_and_commits_one_consistent_set(self):
        client = Client()
        client.objects[("hpa", None)] = {"items": [{"metadata": metadata("flow-like-api")}]}
        client.objects[("pods", None)]["items"] = [{"metadata": {**metadata("run", "execution-sandbox"), "labels": {
            app.INSTANCE: "flow-like", app.COMPONENT: "execution-sandbox", "flow-like.io/run": "active"}}, "status": {"phase": "Running"}}]
        stored, events = {}, []
        def snapshot(transport, settings, operation, mode, component, producer=None, data=None, source=None):
            events.append(component)
            stored[component] = {"mode": mode, "producer": producer, "data": data, "source": source.read() if source else None}
            return component + "-id"
        @contextlib.contextmanager
        def database(client, pod):
            events.append("snapshot-open")
            yield "00000003-0000001B-1", {"public.example": 2}
            events.append("snapshot-closed")
        def archive(client, journal, path, component, store, node=None):
            events.append(component + "@" + str(node))
            store(component + ".tar", producer=["reader"])
        class Transport:
            def checked_repository(self, settings): events.append("identity")
            def ensure_escrow(self, settings): events.append("escrow")
            def restic(self, settings, *args): events.append(args[0])
        pods = {"rustfs": {"metadata": {"name": "flow-like-rustfs-0"}, "spec": {"nodeName": "node-a"}},
                "redis": {"metadata": {"name": "flow-like-redis-1"}, "spec": {"nodeName": "node-b"}}}
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "BASE", Path(temporary)), \
                patch.object(app, "run", return_value=b'{"values": true}'), patch.object(app, "database_snapshot", side_effect=database), \
                patch.object(app, "snapshot", side_effect=snapshot), patch.object(app, "archive_volume", side_effect=archive), \
                patch.object(app, "running_pod", side_effect=lambda client, record, component: pods[component]), \
                patch.object(app, "redis_archive", side_effect=lambda client, pod, destination: (events.append("redis@" + pod), destination.write(b"rdb-tar"), destination.seek(0))), \
                patch.object(app, "retain", side_effect=lambda transport, settings: (events.append("retain"), (1, 0))[1]), \
                patch.object(app, "pause", side_effect=AssertionError("hot mode must not pause")), \
                patch.object(app, "resume", side_effect=AssertionError("hot mode must not resume")), \
                patch("sys.stdout", new_callable=io.StringIO):
            app.backup(client, Transport(), {"sourceNode": "test"}, "hot")
            journal = json.loads(next(Path(temporary).glob("operations/*/journal.json")).read_text())
        self.assertFalse(any(call[0] == "patch" for call in client.calls))
        self.assertEqual(events, ["identity", "escrow", "snapshot-open", "metadata.json", "database.dump", "snapshot-closed",
                                  "rustfs@node-a", "rustfs.tar", "redis@flow-like-redis-1", "redis.tar", "check", "manifest.json", "retain"])
        self.assertIn("--snapshot=00000003-0000001B-1", stored["database.dump"]["producer"])
        self.assertEqual(json.loads(stored["metadata.json"]["data"])["databaseCounts"], {"public.example": 2})
        self.assertEqual(stored["redis.tar"]["source"], b"rdb-tar")
        self.assertEqual(json.loads(stored["manifest.json"]["data"])["scope"], "hot-application-backup")
        self.assertEqual(set(json.loads(stored["manifest.json"]["data"])["snapshots"]), app.COMPONENTS - {"manifest.json"})
        self.assertTrue(all(value["mode"] == "hot" for value in stored.values()))
        self.assertEqual((journal["mode"], journal["state"], journal["readers"]), ("hot", "complete", []))

    def test_cold_inventory_still_refuses_autoscalers_and_runs_that_hot_mode_tolerates(self):
        client = Client()
        client.objects[("hpa", None)] = {"items": [{"metadata": metadata("flow-like-api")}]}
        app.inventory(client, hot=True)
        with self.assertRaisesRegex(ValueError, "HPAs"):
            app.inventory(client)
        journal = {"mode": "hot", "inventory": app.inventory(client, hot=True)}
        app.check_uids(client, journal)
        journal["mode"] = "cold"
        with self.assertRaisesRegex(ValueError, "autoscaling"):
            app.check_uids(client, journal)

    def test_live_reader_runs_on_the_writer_node_and_running_pod_must_be_unique(self):
        self.assertNotIn("nodeName", app.reader_pod(config(), "a" * 32, "rustfs")["spec"])
        pod = app.reader_pod(config(), "a" * 32, "rustfs", "node-a")
        self.assertEqual(pod["spec"]["nodeName"], "node-a")
        self.assertTrue(pod["spec"]["volumes"][0]["persistentVolumeClaim"]["readOnly"])
        client = Client()
        record = app.inventory(client, hot=True)
        running = {"metadata": {"name": "flow-like-rustfs-0"}, "spec": {"nodeName": "node-a"}, "status": {"phase": "Running"}}
        leaving = {"metadata": {"name": "old", "deletionTimestamp": "now"}, "spec": {"nodeName": "node-b"}, "status": {"phase": "Running"}}
        for items, expected in (([running, leaving], "flow-like-rustfs-0"), ([leaving], None), ([running, dict(running)], None)):
            client.command = lambda *args, input_value=None, items=items: json.dumps({"items": items}).encode()
            with self.subTest(items=len(items)):
                if expected:
                    self.assertEqual(app.running_pod(client, record, "rustfs")["metadata"]["name"], expected)
                else:
                    with self.assertRaisesRegex(ValueError, "exactly one running rustfs"):
                        app.running_pod(client, record, "rustfs")

    def test_live_archive_tolerates_only_concurrent_file_changes(self):
        with tempfile.TemporaryDirectory() as temporary:
            executable(temporary, "find", 'exit "$FIND_STATUS"\n')
            executable(temporary, "tar", 'exit "$TAR_STATUS"\n')
            for script, find, tar, ok in ((app.LIVE_ARCHIVE, 0, 0, True), (app.LIVE_ARCHIVE, 0, 1, True), (app.LIVE_ARCHIVE, 0, 2, False),
                                          (app.LIVE_ARCHIVE, 1, 0, False), (app.COLD_ARCHIVE, 0, 1, False), (app.COLD_ARCHIVE, 0, 0, True)):
                result = subprocess.run(["bash", "-euo", "pipefail", "-c", script.replace("cd /data", "cd " + temporary)],
                                        env={**os.environ, "PATH": temporary + ":" + os.environ["PATH"], "FIND_STATUS": str(find), "TAR_STATUS": str(tar)})
                with self.subTest(live=script == app.LIVE_ARCHIVE, find=find, tar=tar):
                    self.assertEqual(result.returncode == 0, ok)
        self.assertIn("! -name lost+found", app.LIVE_ARCHIVE)
        self.assertNotIn("--ignore-failed-read", app.LIVE_ARCHIVE)

    def test_redis_snapshot_waits_for_a_fresh_successful_save_and_streams_it(self):
        with tempfile.TemporaryDirectory() as temporary:
            (Path(temporary) / "dump.rdb").write_bytes(b"REDIS0011-point-in-time")
            state = Path(temporary) / "polls"
            executable(temporary, "redis-cli", f'''[ "$REDISCLI_AUTH" = test-password ] || exit 9
case "$*" in
  TIME) printf '100\\n5\\n' ;;
  "BGSAVE SCHEDULE") printf '%s\\n' "$BGSAVE_REPLY" ;;
  "INFO persistence") echo x >> {state}; if [ "$(wc -l < {state})" -lt 3 ]; then printf 'rdb_bgsave_in_progress:1\\r\\n'; else printf 'rdb_bgsave_in_progress:0\\r\\nrdb_last_bgsave_status:ok\\r\\n'; fi ;;
  LASTSAVE) echo 101 ;;
  "CONFIG GET dir") printf 'dir\\n{temporary}\\n' ;;
  "CONFIG GET dbfilename") printf 'dbfilename\\ndump.rdb\\n' ;;
esac
''')
            executable(temporary, "sleep", "exit 0\n")
            environment = {**os.environ, "PATH": temporary + ":" + os.environ["PATH"], "REDIS_PASSWORD": "test-password"}
            for reply, ok in (("Background saving started", True), ("ERR Background save already in progress", True), ("ERR unknown command", False)):
                state.write_text("")
                result = subprocess.run(["sh", "-ec", app.REDIS_SNAPSHOT], env={**environment, "BGSAVE_REPLY": reply}, capture_output=True)
                with self.subTest(reply=reply):
                    self.assertEqual(result.returncode == 0, ok)
                    if ok:
                        self.assertEqual(result.stdout, b"REDIS0011-point-in-time")
                        self.assertGreaterEqual(len(state.read_text().splitlines()), 3)

    def test_redis_archive_restores_for_aof_and_rdb_startup(self):
        client = Client()
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "BASE", Path(temporary)):
            client.prefix = [sys.executable, "-c", "import sys; sys.stdout.buffer.write(b'REDIS0011' + b'x' * 70000)"]
            with tempfile.TemporaryFile() as destination:
                app.redis_archive(client, "flow-like-redis-1", destination)
                with tarfile.open(fileobj=destination) as archive:
                    members = {member.name: member for member in archive.getmembers()}
                    self.assertEqual(list(members), ["./dump.rdb", "./appendonlydir/appendonly.aof.1.base.rdb",
                                                     "./appendonlydir/appendonly.aof.manifest"])
                    self.assertTrue(all(m.isfile() and m.uid == m.gid == 999 and m.mode == 0o600 for m in members.values()))
                    self.assertEqual(archive.extractfile("./dump.rdb").read(), b"REDIS0011" + b"x" * 70000)
                    self.assertEqual(archive.extractfile("./appendonlydir/appendonly.aof.1.base.rdb").read(), b"REDIS0011" + b"x" * 70000)
                    self.assertEqual(archive.extractfile("./appendonlydir/appendonly.aof.manifest").read(),
                                     b"file appendonly.aof.1.base.rdb seq 1 type b\n")
            for producer in ("import sys; sys.stdout.write('ERR denied')", "import sys; sys.exit(1)"):
                client.prefix = [sys.executable, "-c", producer]
                with self.subTest(producer=producer), tempfile.TemporaryFile() as destination, self.assertRaisesRegex(ValueError, "Redis"):
                    app.redis_archive(client, "flow-like-redis-1", destination)
            self.assertEqual(list(Path(temporary).iterdir()), [])

    def test_database_counts_and_dump_share_one_exported_snapshot(self):
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / "session.log"
            fake = Path(temporary) / "psql.py"
            fake.write_text(f'''import sys
log = open({str(log)!r}, "a")
for line in sys.stdin:
    log.write(line); log.flush()
    if "pg_export_snapshot" in line:
        print(sys.argv[1], flush=True)
    elif line.startswith("SELECT coalesce"):
        print('{{"public.example": 2}}', flush=True)
''')
            client = Client()
            client.prefix = [sys.executable, str(fake), "00000003-0000001B-1"]
            with app.database_snapshot(client, "flow-like-db-1") as (name, counts):
                self.assertEqual((name, counts), ("00000003-0000001B-1", {"public.example": 2}))
            session = log.read_text()
            self.assertTrue(session.startswith("BEGIN ISOLATION LEVEL REPEATABLE READ;\nSELECT pg_export_snapshot();\n"))
            self.assertTrue(session.endswith("ROLLBACK;\n"))
            client.prefix = [sys.executable, str(fake), "00000003; DROP"]
            with self.assertRaisesRegex(ValueError, "snapshot identifier"):
                with app.database_snapshot(client, "flow-like-db-1"):
                    pass
        reader, writer = os.pipe()
        with os.fdopen(reader, "rb") as stream, os.fdopen(writer, "wb"):
            with self.assertRaisesRegex(ValueError, "did not answer"):
                app.read_line(stream, 0.05)

    def test_interrupted_hot_run_releases_only_its_recorded_reader(self):
        client = Client()
        removed = []
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "BASE", Path(temporary)), \
                patch.object(app, "remove_reader", side_effect=lambda client, reader: removed.append(reader["name"])):
            journals = {"a" * 32: {"mode": "hot", "state": "running", "readers": [{"name": "reader-a", "uid": "1"}]},
                        "b" * 32: {"mode": "hot", "state": "complete", "readers": []},
                        "c" * 32: {"state": "resumed", "readers": [{"name": "cold-reader", "uid": "2"}]}}
            for name, journal in journals.items():
                (Path(temporary) / "operations" / name).mkdir(parents=True)
                app.save(Path(temporary) / "operations" / name / "journal.json", journal)
            app.release_interrupted(client)
            states = {name: json.loads((Path(temporary) / "operations" / name / "journal.json").read_text()) for name in journals}
        self.assertEqual(removed, ["reader-a"])
        self.assertEqual((states["a" * 32]["state"], states["a" * 32]["readers"]), ("interrupted", []))
        self.assertEqual(states["b" * 32]["state"], "complete")
        self.assertEqual(states["c" * 32]["readers"], [{"name": "cold-reader", "uid": "2"}])


class RetentionTests(unittest.TestCase):
    def settings(self, **values):
        return {"sourceNode": "test", "keepDaily": 7, "keepWeekly": 4, "keepMonthly": 6, **values}

    def test_buckets_keep_newest_set_per_day_week_and_month(self):
        start = datetime.datetime(2026, 1, 1, 1, 30, tzinfo=datetime.timezone.utc)
        times = {f"{day}-{run}": start + datetime.timedelta(days=day, hours=run * 6) for day in range(200) for run in (0, 1)}
        def newest_per_bucket(bucket, count):
            latest = {}
            for key, moment in times.items():
                if bucket(moment) not in latest or moment > times[latest[bucket(moment)]]:
                    latest[bucket(moment)] = key
            return {latest[value] for value in sorted(latest, reverse=True)[:count]}
        expected = (newest_per_bucket(lambda t: t.date(), 7) | newest_per_bucket(lambda t: t.isocalendar()[:2], 4)
                    | newest_per_bucket(lambda t: (t.year, t.month), 6))
        keep = app.retained(times, self.settings())
        self.assertEqual(keep, expected)
        self.assertTrue({f"{day}-1" for day in range(193, 200)} <= keep)
        self.assertTrue(all(key.endswith("-1") for key in keep))
        self.assertEqual(app.retained(times, self.settings(keepDaily=1, keepWeekly=1, keepMonthly=0)), {"199-1"})

    def test_forget_removes_whole_expired_sets_and_keeps_the_newest_cold_set(self):
        now = datetime.datetime(2026, 12, 7, 1, 30, tzinfo=datetime.timezone.utc)
        snapshots, sets = [], {}
        def add(operation, moment, mode="hot", components=app.COMPONENTS):
            sets[operation] = [operation + "-" + component for component in sorted(components)]
            snapshots.extend(snapshot_record(operation + "-" + component, operation, component, moment, mode) for component in sorted(components))
        add("newest", now)
        add("same-day-older", now - datetime.timedelta(hours=1))
        add("yesterday", now - datetime.timedelta(days=1))
        add("old-cold", now - datetime.timedelta(days=400), mode="cold")
        add("old-hot", now - datetime.timedelta(days=401))
        add("interrupted", now - datetime.timedelta(days=2), components=app.COMPONENTS - {"manifest.json", "redis.tar"})
        calls = []
        class Transport:
            def restic(self, settings, *args):
                calls.append(args)
                return json.dumps(snapshots).encode() if args[0] == "snapshots" else b""
        kept, removed = app.retain(Transport(), self.settings(keepDaily=2, keepWeekly=1, keepMonthly=0))
        self.assertEqual(calls[0], ("snapshots", "--json", "--host", "test", "--tag", app.OWNER))
        self.assertEqual(calls[1][:2], ("forget", "--prune"))
        self.assertEqual(sorted(calls[1][2:]), sorted(sets["same-day-older"] + sets["old-hot"] + sets["interrupted"]))
        self.assertEqual((kept, removed), (3, 3))

    def test_unrecognized_snapshot_or_no_committed_set_stops_before_forget(self):
        now = datetime.datetime(2026, 12, 7, tzinfo=datetime.timezone.utc)
        complete = [snapshot_record(f"id-{c}", "set-a", c, now) for c in sorted(app.COMPONENTS)]
        broken_tags = dict(complete[0], tags=[app.OWNER, "component:database.dump"])
        duplicate = dict(complete[0], id="other")
        for snapshots in ([*complete, broken_tags], [*complete, duplicate], complete[1:]):
            calls = []
            class Transport:
                def restic(self, settings, *args):
                    calls.append(args[0])
                    return json.dumps(snapshots).encode()
            with self.subTest(count=len(snapshots)), self.assertRaises(ValueError):
                app.retain(Transport(), self.settings())
            self.assertEqual(calls, ["snapshots"])


if __name__ == "__main__":
    unittest.main()
