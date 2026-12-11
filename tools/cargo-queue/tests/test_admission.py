import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
    "cargo_queue", Path(__file__).resolve().parents[1] / "cargo_queue.py"
)
queue = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(queue)


class AdmissionTests(unittest.TestCase):
    def test_unavailable_shared_queue_never_starts_an_unqueued_build(self):
        with (
            patch.object(queue, "job_key", return_value="test"),
            patch.object(queue, "queue_lock", side_effect=PermissionError("denied")),
            patch.object(queue, "exec_cargo") as direct,
            patch.object(queue, "say") as say,
        ):
            self.assertEqual(queue.submit(["check", "-p", "example"]), 1)
            direct.assert_not_called()
            self.assertIn("no cargo process was started", say.call_args.args[0])


if __name__ == "__main__":
    unittest.main()
