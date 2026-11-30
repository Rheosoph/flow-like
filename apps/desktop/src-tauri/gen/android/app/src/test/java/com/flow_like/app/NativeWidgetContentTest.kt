package com.flow_like.app

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.time.Instant
import java.time.ZoneOffset
import java.util.Locale

class NativeWidgetContentTest {
    private val now = Instant.parse("2026-11-29T09:30:00Z")
    private val content = NativeWidgetContent(now, ZoneOffset.UTC, Locale.GERMANY)
    private val future = Instant.now().plusSeconds(3600).toString()

    private fun message(id: String, from: String, text: String) =
        JSONObject().put("id", id).put("from", from).put("text", text).put("at", "2026-11-29T09:0${id.last()}:00Z")

    private fun snapshot() = JSONObject().put("scope", "alice").put("staleAt", future).put("generatedAt", now.toString())
        .put("bots", JSONArray().put(JSONObject().put("id", "joerg").put("title", "Joerg"))
            .put(JSONObject().put("id", "vault").put("title", "Vault")))
        .put("apps", JSONArray().put(JSONObject().put("id", "orders").put("title", "Orders")))
        .put("conversations", JSONArray()
            .put(JSONObject().put("id", "old").put("botId", "joerg").put("kind", "direct").put("updatedAt", "2026-11-20T08:00:00Z"))
            .put(JSONObject().put("id", "room").put("botId", "joerg").put("kind", "group").put("updatedAt", "2026-11-29T09:20:00Z")
                .put("preview", "group chatter"))
            .put(JSONObject().put("id", "watched").put("botId", "joerg").put("kind", "direct").put("watching", true)
                .put("updatedAt", "2026-11-29T09:25:00Z").put("preview", "someone else's chat"))
            .put(JSONObject().put("id", "chat").put("botId", "joerg").put("kind", "direct").put("encrypted", false)
                .put("unread", 3).put("updatedAt", "2026-11-29T09:05:00Z").put("preview", "Sure, here it is").put("previewFrom", "bot")
                .put("messages", JSONArray().put(message("m1", "you", "first")).put(message("m2", "bot", "second"))
                    .put(message("m3", "you", "third")).put(message("m4", "bot", "fourth")).put(message("m5", "bot", " fifth \n line "))))
            .put(JSONObject().put("id", "sealed").put("botId", "vault").put("kind", "direct").put("encrypted", true)
                .put("unread", 1).put("updatedAt", "2026-11-28T10:00:00Z")))
        .put("sections", JSONArray()
            .put(JSONObject().put("kind", "bots").put("title", "Bots").put("state", "ready")
                .put("items", JSONArray().put(JSONObject().put("id", "vault")).put(JSONObject().put("id", "joerg"))))
            .put(JSONObject().put("kind", "inbox").put("title", "Inbox").put("state", "ready").put("items", JSONArray()
                .put(JSONObject().put("id", "n1").put("title", "Invoice approved").put("subtitle", "Finance")
                    .put("icon", JSONObject().put("png", "iVBORw0KGgo=").put("template", true)))
                .put(JSONObject().put("id", "n2").put("title", "Hello").put("icon", JSONObject().put("text", "🎉")))
                .put(JSONObject().put("id", "n3").put("title", "Plain"))))
            .put(JSONObject().put("kind", "recent_apps").put("title", "Recently used apps").put("state", "ready").put("items", JSONArray()
                .put(JSONObject().put("id", "orders").put("title", "Orders").put("subtitle", "2026-11-29T07:00:00Z")
                    .put("action", JSONObject().put("kind", "open_app").put("appId", "orders")))))
            .put(JSONObject().put("kind", "attention").put("title", "Needs attention").put("state", "unavailable").put("items", JSONArray())))

    private fun config(kind: String, id: String = "", scope: String = "alice") =
        JSONObject().put("scope", scope).put("kind", kind).put("id", id).put("title", "Saved")

    @Test fun sizeClassesCoverOneCellRowsSquaresAndPanels() {
        assertEquals(WidgetSize.TINY, WidgetSize.of(70f, 80f))
        assertEquals(WidgetSize.TINY, WidgetSize.of(90f, 200f))
        assertEquals(WidgetSize.TINY, WidgetSize.of(120f, 80f))
        assertEquals(WidgetSize.STRIP, WidgetSize.of(300f, 80f))
        assertEquals(WidgetSize.SQUARE, WidgetSize.of(160f, 170f))
        assertEquals(WidgetSize.PANEL, WidgetSize.of(340f, 170f))
    }

    @Test fun botWidgetShowsItsDirectChatAndOpensIt() {
        val model = content.build(snapshot(), config("bot", "joerg"), configurable = true, prompt = "")
        assertEquals("Joerg", model.title)
        assertEquals("3", model.badge)
        assertEquals("09:05", model.time)
        assertEquals(listOf("second", "third", "fourth", "fifth line"), model.bubbles.map { it.text })
        assertEquals(listOf(false, true, false, false), model.bubbles.map { it.mine })
        assertEquals("Sure, here it is", model.summary)
        val open = model.launch as WidgetLaunch.Surface
        assertEquals("conversation:chat", open.itemId)
        assertEquals(open, model.actions.first { it.primary }.launch)
        assertEquals("voice", (model.actions.first { !it.primary }.launch as WidgetLaunch.Surface).itemId)
        assertEquals("joerg", (model.image as WidgetImage.Bot).id)
    }

    @Test fun encryptedChatsShowNoTextAndChatlessBotsInvite() {
        val sealed = content.build(snapshot(), config("bot", "vault"), configurable = true, prompt = "")
        assertTrue(sealed.bubbles.isEmpty())
        assertEquals("Encrypted chat", sealed.summary)
        val state = snapshot().put("conversations", JSONArray())
        val fresh = content.build(state, config("bot", "joerg"), configurable = true, prompt = "")
        assertNull((fresh.launch as WidgetLaunch.Surface).itemId)
        assertTrue(fresh.hint.contains("Say hello"))
    }

    @Test fun botListSortsByLatestChatAndSumsUnread() {
        val model = content.build(snapshot(), config("bots"), configurable = true, prompt = "")
        assertEquals(listOf("Joerg", "Vault"), model.rows.map { it.title })
        assertEquals("Encrypted chat", model.rows[1].detail)
        assertEquals("4", model.badge)
        assertEquals("conversation:chat", (model.rows[0].launch as WidgetLaunch.Surface).itemId)
    }

    @Test fun notificationsCarryTheirIcons() {
        val model = content.build(snapshot(), config("inbox"), configurable = false, prompt = "")
        assertEquals(WidgetImage.Picture("iVBORw0KGgo=", true), model.rows[0].image)
        assertEquals(WidgetImage.Emoji("🎉"), model.rows[1].image)
        assertEquals(WidgetImage.Brand, model.rows[2].image)
        assertEquals("3", model.badge)
    }

    @Test fun recentAppsShowAppIconsAndReadableTimes() {
        val row = content.build(snapshot(), config("recent_apps"), configurable = true, prompt = "").rows.single()
        assertEquals(WidgetImage.App("orders", "Orders"), row.image)
        assertEquals("07:00", row.time)
        assertEquals("", row.detail)
    }

    @Test fun unavailableSectionsAndAccountsAskToRefreshOrReconfigure() {
        val attention = content.build(snapshot(), config("attention"), configurable = true, prompt = "")
        assertEquals("Open Flow-Like to refresh", attention.hint)
        val other = content.build(snapshot(), config("bot", "joerg", scope = "bob"), configurable = true, prompt = "Choose a bot")
        assertEquals(WidgetLaunch.Configure, other.launch)
        assertEquals("Choose a bot", other.hint)
        assertEquals(WidgetLaunch.Home, content.build(null, null, configurable = false, prompt = "").launch)
        val missing = content.build(snapshot(), config("bot", "gone"), configurable = true, prompt = "")
        assertEquals(WidgetLaunch.Configure, missing.launch)
    }

    @Test fun timesFollowTheReadersCalendar() {
        assertEquals("Yesterday", content.time("2026-11-28T10:00:00Z"))
        assertEquals("Mo.", content.time("2026-11-23T10:00:00Z"))
        assertEquals("12 Nov.", content.time("2026-11-12T10:00:00Z"))
        assertEquals("", content.time("not a date"))
        assertEquals("99+", NativeWidgetContent.badge(150))
    }

    @Test fun botLaunchesResolveOnlyThatBotsOwnDirectChat() {
        val state = snapshot()
        val bot = NativeSurfaceChoice("bot", "joerg", "Joerg")
        assertEquals("open_conversation", NativeSurfacePolicy.action(state, bot, "conversation:chat")?.getString("kind"))
        assertEquals("chat", NativeSurfacePolicy.action(state, bot, "conversation:chat")?.getString("conversationId"))
        assertNull("A group room is not the bot's chat", NativeSurfacePolicy.action(state, bot, "conversation:room"))
        assertNull("A chat the reader only watches", NativeSurfacePolicy.action(state, bot, "conversation:watched"))
        assertNull("Another bot's chat", NativeSurfacePolicy.action(state, bot, "conversation:sealed"))
        assertEquals("capture_bot_voice", NativeSurfacePolicy.action(state, bot, "voice")?.getString("kind"))
        assertEquals("open_bot", NativeSurfacePolicy.action(state, bot)?.getString("kind"))
        assertNull(NativeSurfacePolicy.action(state, bot, "unknown"))
        val pilot = NativeSurfaceChoice("flowpilot", title = "FlowPilot")
        assertTrue(NativeSurfacePolicy.action(state, pilot, "voice")!!.getBoolean("voice"))
        assertFalse(NativeSurfacePolicy.action(state, pilot)!!.has("voice"))
    }
}
