import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
    "cargo_queue", Path(__file__).resolve().parents[1] / "cargo_queue.py"
)
queue = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(queue)

START = 1_000_000.0
TICK = 2.0


class WakefulnessTests(unittest.TestCase):
    def runner_ticks_until(self, end):
        wakefulness = queue.Wakefulness(START)
        now = START
        while now < end:
            wakefulness.awake_since(now)
            now += TICK
        return wakefulness

    def unattended(self, wakefulness, heartbeat, now):
        with (
            patch.object(queue, "wakefulness", wakefulness),
            patch.object(queue, "last_heartbeat", return_value=heartbeat),
        ):
            return queue.unattended(7, now)

    def test_a_silent_client_is_abandoned_while_the_runner_stays_awake(self):
        now = START + 300
        wakefulness = self.runner_ticks_until(now)
        self.assertTrue(self.unattended(wakefulness, START + 100, now))
        self.assertFalse(self.unattended(wakefulness, START + 250, now))

    def test_a_client_paused_by_sleep_gets_a_fresh_grace_period(self):
        asleep = START + 300
        wakefulness = self.runner_ticks_until(asleep)
        woke = asleep + 16 * 60
        self.assertFalse(self.unattended(wakefulness, asleep - 1, woke))

    def test_a_client_that_never_returns_after_sleep_is_abandoned_later(self):
        asleep = START + 300
        wakefulness = self.runner_ticks_until(asleep)
        woke = asleep + 16 * 60
        self.unattended(wakefulness, asleep - 1, woke)
        now = woke
        while now < woke + queue.ABANDON_AFTER_SECONDS + TICK:
            now += TICK
            abandoned = self.unattended(wakefulness, asleep - 1, now)
        self.assertTrue(abandoned)


if __name__ == "__main__":
    unittest.main()
