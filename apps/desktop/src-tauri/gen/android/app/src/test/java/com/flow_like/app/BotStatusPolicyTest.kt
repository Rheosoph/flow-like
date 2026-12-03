package com.flow_like.app

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.time.Instant

class BotStatusPolicyTest {
    private val now = Instant.parse("2026-12-03T10:00:00Z")
    private fun turn(status: String?, updatedAt: String? = null, live: Boolean = true, id: String = "turn") =
        JSONObject().put("id", id).put("live", live).apply {
            if (status != null) put("status", status)
            if (updatedAt != null) put("updatedAt", updatedAt)
        }

    @Test fun runningTurnShowsALoadingBarWhateverItsAge() {
        assertTrue(BotStatusPolicy.showsProgress(turn("running", "2026-12-03T09:59:30Z"), now))
        assertTrue(BotStatusPolicy.showsProgress(turn("running", "2026-12-03T08:00:00Z"), now))
        assertTrue(BotStatusPolicy.showsProgress(turn("running"), now))
        assertTrue(BotStatusPolicy.showsProgress(turn(null), now))
    }

    @Test fun botWaitingForItsOwnerNeverShowsALoadingBar() {
        assertFalse(BotStatusPolicy.showsProgress(turn("waiting", "2026-12-03T09:59:59Z"), now))
        assertFalse(BotStatusPolicy.showsProgress(turn("waiting", "2026-11-28T10:00:00Z"), now))
        assertFalse(BotStatusPolicy.showsProgress(turn("waiting"), now))
    }

    @Test fun queuedTurnShowsALoadingBarOnlyWhileRecent() {
        assertTrue(BotStatusPolicy.showsProgress(turn("queued", "2026-12-03T09:59:00Z"), now))
        assertTrue(BotStatusPolicy.showsProgress(turn("queued", "2026-12-03T09:55:01Z"), now))
        assertFalse(BotStatusPolicy.showsProgress(turn("queued", "2026-12-03T09:55:00Z"), now))
        assertFalse(BotStatusPolicy.showsProgress(turn("queued", "2026-11-27T10:00:00Z"), now))
        assertTrue(BotStatusPolicy.showsProgress(turn("queued"), now))
        assertTrue(BotStatusPolicy.showsProgress(turn("queued", "not a date"), now))
        val started = turn("queued").put("startedAt", "2026-12-03T06:00:00Z")
        assertFalse(BotStatusPolicy.showsProgress(started, now))
    }

    @Test fun onlyLiveWorkCounts() {
        assertFalse(BotStatusPolicy.showsProgress(turn("running", live = false), now))
        for (status in listOf("done", "failed", "cancelled", "scheduled", "paused"))
            assertFalse(status, BotStatusPolicy.showsProgress(turn(status), now))
    }

    @Test fun parkedTurnsDoNotTakeTheLoadingBarsOfRunningOnes() {
        val items = JSONArray()
        repeat(5) { items.put(turn("waiting", "2026-11-30T10:00:00Z", id = "approval-$it")) }
        repeat(2) { items.put(turn("queued", "2026-11-30T10:00:00Z", id = "parked-$it")) }
        repeat(6) { items.put(turn("running", id = "run-$it")) }
        val shown = BotStatusPolicy.progressItems(items, now).map { it.getString("id") }
        assertEquals(listOf("run-0", "run-1", "run-2", "run-3"), shown)
        assertEquals(BotStatusPolicy.PROGRESS_LIMIT, shown.size)
        assertTrue(BotStatusPolicy.progressItems(JSONArray(), now).isEmpty())
    }

    @Test fun loadingBarSaysWhatTheBotIsDoing() {
        assertEquals("Running", BotStatusPolicy.progressText(turn("running")))
        assertEquals("Queued", BotStatusPolicy.progressText(turn("queued")))
        assertEquals("Working", BotStatusPolicy.progressText(turn(null)))
    }

    @Test fun unconfirmedLoadingBarOutlivesOneMissedRefreshButNotTwo() {
        val refresh = 15 * 60 * 1000L
        assertTrue(BotStatusPolicy.PROGRESS_TIMEOUT_MS > refresh)
        assertTrue(BotStatusPolicy.PROGRESS_TIMEOUT_MS <= 2 * refresh)
    }

    @Test fun statusRefreshReplacesLiveRowsAndPreservesOtherFreshness() {
        val snapshot = JSONObject("""{"scope":"[\"https://hub.example\",\"profile\",\"alice\"]",
          "generatedAt":"2026-11-01T00:00:00Z","expiresAt":"2026-12-01T00:00:00Z",
          "bots":[{"id":"bot","title":"My bot"},{"id":"local","title":"Local","local":true}],
          "sections":[{"kind":"bot_tasks","state":"ready","items":[
            {"id":"finished","live":true,"action":{"botId":"bot"}},
            {"id":"local-run","live":true,"action":{"botId":"local"}},
            {"id":"schedule","status":"scheduled"}]},
            {"kind":"bot_approvals","updatedAt":"2026-11-01T00:00:00Z","items":[]}]}""")
        val turns = JSONArray("""[
          {"id":"run","bot_id":"bot","conversation_id":"chat","owner_id":"alice","status":"running"},
          {"id":"foreign","bot_id":"bot","conversation_id":"chat","owner_id":"bob","status":"running"},
          {"id":"finished","bot_id":"bot","conversation_id":"chat","owner_id":"alice","status":"done"}]""")
        val merged = BotStatusPolicy.merge(snapshot, turns, Instant.parse("2026-11-04T00:00:00Z"))
        assertEquals(snapshot.getString("generatedAt"), merged.getString("generatedAt"))
        assertEquals(snapshot.getString("expiresAt"), merged.getString("expiresAt"))
        val sections = merged.getJSONArray("sections")
        assertEquals("2026-11-01T00:00:00Z", sections.getJSONObject(1).getString("updatedAt"))
        val tasks = sections.getJSONObject(0)
        assertEquals("2026-11-04T00:30:00Z", tasks.getString("staleAt"))
        val items = tasks.getJSONArray("items")
        assertEquals(listOf("run"), (0 until items.length()).map { items.getJSONObject(it).getString("id") })
        assertFalse(items.getJSONObject(0).has("progress"))
        val completed = BotStatusPolicy.merge(merged, JSONArray(), Instant.parse("2026-11-04T00:15:00Z"))
        assertEquals(0, completed.getJSONArray("sections").getJSONObject(0).getJSONArray("items").length())
        snapshot.put("expiresAt", "2026-11-04T00:10:00Z")
        val nearExpiry = BotStatusPolicy.merge(snapshot, turns, Instant.parse("2026-11-04T00:00:00Z"))
            .getJSONArray("sections").getJSONObject(0)
        assertEquals("2026-11-04T00:10:00Z", nearExpiry.getString("expiresAt"))
        assertEquals("2026-11-04T00:10:00Z", nearExpiry.getString("staleAt"))
    }
}
