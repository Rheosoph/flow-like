package com.flow_like.app

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files
import java.time.Instant
import javax.xml.parsers.DocumentBuilderFactory

class BotCarPolicyTest {
    private class Records : BotRecordStore {
        val values = mutableMapOf<String, ByteArray>()
        override fun read(key: String) = values[key]?.copyOf()
        override fun write(key: String, bytes: ByteArray) { values[key] = bytes.copyOf() }
        override fun delete(key: String) { values.remove(key) }
    }
    private val scope = "[\"https://hub.example\",\"profile\",\"alice\"]"
    private fun snapshot(owner: String = scope) = JSONObject().put("version", 1).put("scope", owner)
        .put("expiresAt", Instant.now().plusSeconds(3600).toString())
        .put("bots", JSONArray().put(JSONObject().put("id", "bot")))
    private fun ask() = JSONObject().put("kind", "ask_bot").put("botId", "bot").put("conversationId", "room")
    private fun stored(action: JSONObject = ask(), background: Boolean = true) =
        JSONObject().put("action", action).put("scope", scope).put("backgroundDelivery", background)

    @Test fun spokenReplyFillsTheStoredQuestionWithoutChangingIt() {
        val original = stored()
        val reply = BotCarPolicy.reply(original, "  On my way, start the report  ")!!
        assertEquals("On my way, start the report", reply.getString("text"))
        assertEquals("ask_bot", reply.getString("kind"))
        assertEquals("bot", reply.getString("botId"))
        assertEquals("room", reply.getString("conversationId"))
        assertFalse(original.getJSONObject("action").has("text"))
    }

    @Test fun refusesWhatOnlyThePhoneMaySend() {
        assertNull(BotCarPolicy.reply(null, "hello"))
        assertNull(BotCarPolicy.reply(JSONObject().put("backgroundDelivery", true), "hello"))
        assertNull(BotCarPolicy.reply(stored(background = false), "hello"))
        assertNull(BotCarPolicy.reply(stored(ask().put("requiresReview", true)), "hello"))
        val approval = JSONObject().put("kind", "respond_bot_approval").put("botId", "bot").put("turnId", "turn")
            .put("approvalId", "approval").put("decision", "once")
        assertNull(BotCarPolicy.reply(stored(approval), "yes"))
    }

    @Test fun refusesEmptyAndOversizedDictation() {
        assertNull(BotCarPolicy.reply(stored(), null))
        assertNull(BotCarPolicy.reply(stored(), ""))
        assertNull(BotCarPolicy.reply(stored(), " \n\t "))
        assertNull(BotCarPolicy.reply(stored(), "a".repeat(BotCarPolicy.MAX_REPLY_CHARS + 1)))
        assertNotNull(BotCarPolicy.reply(stored(), "a".repeat(BotCarPolicy.MAX_REPLY_CHARS)))
    }

    @Test fun offersReplyOnlyWhereTheBackgroundSenderAcceptsIt() {
        assertTrue(BotCarPolicy.offersReply(ask(), scope, snapshot()))
        for (flag in listOf("encrypted", "local")) {
            val snapshot = snapshot()
            snapshot.getJSONArray("bots").getJSONObject(0).put(flag, true)
            assertFalse(flag, BotCarPolicy.offersReply(ask(), scope, snapshot))
        }
        assertFalse(BotCarPolicy.offersReply(ask().put("botId", "stranger"), scope, snapshot()))
        assertFalse(BotCarPolicy.offersReply(ask(), scope.replace("alice", "bob"), snapshot()))
        assertFalse(BotCarPolicy.offersReply(ask().put("conversationId", "../admin"), scope, snapshot()))
        val insecure = scope.replace("https://", "http://")
        assertFalse(BotCarPolicy.offersReply(ask(), insecure, snapshot(insecure)))
        assertFalse(BotCarPolicy.offersReply(ask(), "not json", snapshot()))
    }

    @Test fun offeringAReplyLeavesTheStoredQuestionUntouched() {
        val question = ask()
        BotCarPolicy.offersReply(question, scope, snapshot())
        assertFalse(question.has("text"))
    }

    @Test fun carReplyReachesTheHubAsTheSameMessageAPhoneReplySends() {
        val root = Files.createTempDirectory("bot-car").toFile()
        try {
            val store = BotNativeStore(root, Records())
            store.publish(snapshot())
            val id = store.rememberAction(ask(), scope, backgroundDelivery = true)
            val resolved = store.resolveAction(id)!!
            val action = BotCarPolicy.reply(resolved, "Read me the summary")!!
            store.enqueue(action, resolved.getString("scope"), id, resolved.getBoolean("backgroundDelivery"), resolved.getString("expiresAt"))
            val pending = store.pending()
            assertEquals(1, pending.length())
            assertEquals(0, store.foregroundActions().length())
            val request = BotDeliveryPolicy.request(pending.getJSONObject(0), store.snapshot()!!)!!
            assertEquals("https://hub.example/api/v1/inbox/conversations/room/entries", request.url)
            assertEquals(id, request.body.getString("message_id"))
            val envelope = request.body.getJSONObject("envelope")
            assertEquals("none", envelope.getString("enc"))
            assertEquals("Read me the summary", envelope.getJSONObject("body").getString("text"))
            assertEquals("bot", envelope.getJSONObject("body").getJSONArray("mentions").getString(0))
        } finally { root.deleteRecursively() }
    }

    @Test fun answeredNotificationCannotBeAnsweredTwiceOrAfterAnAccountChange() {
        val root = Files.createTempDirectory("bot-car-once").toFile()
        try {
            val store = BotNativeStore(root, Records())
            store.publish(snapshot())
            val id = store.rememberAction(ask(), scope, backgroundDelivery = true)
            store.enqueue(BotCarPolicy.reply(store.resolveAction(id), "first")!!, scope, id, true)
            store.acknowledge(id, scope)
            assertNull(BotCarPolicy.reply(store.resolveAction(id), "second"))
            val other = store.rememberAction(ask(), scope, backgroundDelivery = true)
            store.publish(snapshot(scope.replace("alice", "bob")))
            assertNull(BotCarPolicy.reply(store.resolveAction(other), "hello"))
        } finally { root.deleteRecursively() }
    }

    @Test fun expiredNotificationCannotBeAnswered() {
        val root = Files.createTempDirectory("bot-car-expired").toFile()
        try {
            val store = BotNativeStore(root, Records())
            store.publish(snapshot())
            val id = store.rememberAction(ask(), scope, Instant.now().minusSeconds(1).toString(), backgroundDelivery = true)
            assertNull(BotCarPolicy.reply(store.resolveAction(id), "too late"))
        } finally { root.deleteRecursively() }
    }

    @Test fun stackLeavesWithItsLastMessage() {
        val message = BotSurfaces.messageTag("m1")
        val stack = BotSurfaces.stackTag("bot:bot")
        assertTrue(BotCarPolicy.emptiesStack(listOf(message to "bot:bot", stack to "bot:bot"), message, "bot:bot"))
        assertTrue(BotCarPolicy.emptiesStack(emptyList(), message, "bot:bot"))
        assertFalse(BotCarPolicy.emptiesStack(
            listOf(message to "bot:bot", BotSurfaces.messageTag("m2") to "bot:bot", stack to "bot:bot"), message, "bot:bot"))
        assertTrue(BotCarPolicy.emptiesStack(
            listOf(message to "bot:bot", BotSurfaces.messageTag("m2") to "bot:other", null to null), message, "bot:bot"))
    }

    @Test fun recognisesOnlyItsOwnCommands() {
        assertEquals(BotCarPolicy.REPLY, BotCarPolicy.command("${BotCarPolicy.REPLY}:4f0c"))
        assertEquals(BotCarPolicy.MARK_READ, BotCarPolicy.command("${BotCarPolicy.MARK_READ}:4f0c"))
        assertNull(BotCarPolicy.command(null))
        assertNull(BotCarPolicy.command("bot-action:4f0c"))
        assertNull(BotCarPolicy.command(BotCarPolicy.REPLY))
        assertNull(BotCarPolicy.command("android.intent.action.BOOT_COMPLETED"))
    }

    @Test fun manifestDeclaresAndroidAutoMessagingAndKeepsTheReceiverPrivate() {
        val android = "http://schemas.android.com/apk/res/android"
        val factory = DocumentBuilderFactory.newInstance().apply { isNamespaceAware = true }
        val manifest = factory.newDocumentBuilder().parse(File("src/main/AndroidManifest.xml")).documentElement
        fun elements(name: String) = manifest.getElementsByTagName(name).let { nodes ->
            (0 until nodes.length).map { nodes.item(it) as org.w3c.dom.Element }
        }
        val car = elements("meta-data").single { it.getAttributeNS(android, "name") == "com.google.android.gms.car.application" }
        assertEquals("@xml/automotive_app_desc", car.getAttributeNS(android, "resource"))
        assertEquals("application", car.parentNode.nodeName)
        val receiver = elements("receiver").single { it.getAttributeNS(android, "name") == ".BotCarActionReceiver" }
        assertEquals("false", receiver.getAttributeNS(android, "exported"))
        assertEquals(0, receiver.getElementsByTagName("intent-filter").length)

        val description = factory.newDocumentBuilder().parse(File("src/main/res/xml/automotive_app_desc.xml")).documentElement
        assertEquals("automotiveApp", description.nodeName)
        val uses = description.getElementsByTagName("uses")
        assertEquals(1, uses.length)
        assertEquals("notification", (uses.item(0) as org.w3c.dom.Element).getAttribute("name"))
    }
}
