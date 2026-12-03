package com.flow_like.app

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.time.Instant

/** Plays Android Auto: reads the posted bot message the way a head unit does and fires its actions. */
@RunWith(AndroidJUnit4::class)
class BotCarHeadUnitTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val manager: NotificationManager get() = context.getSystemService(NotificationManager::class.java)
    private val scope = JSONArray().put("https://hub.example").put("profile").put("alice").toString()
    private var seeded = false

    @Before fun seedSignedOutInstall() {
        assumeTrue("This test replaces the native snapshot, so it runs only on an install without a workspace.",
            BotNativeStore(context).snapshot() == null)
        if (Build.VERSION.SDK_INT >= 33) InstrumentationRegistry.getInstrumentation().uiAutomation
            .grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
        BotNativeStore(context).publish(JSONObject().put("version", 1).put("scope", scope).put("userId", "alice")
            .put("expiresAt", Instant.now().plusSeconds(3600).toString())
            .put("bots", JSONArray().put(JSONObject().put("id", "bot").put("title", "Atlas"))))
        seeded = true
    }

    @After fun signOut() {
        if (!seeded) return
        BotSurfaces.clear(context)
        BotNativeStore(context).clear()
    }

    private fun message(id: String, text: String, encryption: String = "plain") = mapOf(
        "category" to "flow_like_bot_message", "user_id" to "alice", "bot_id" to "bot", "conversation_id" to "room",
        "native_scope" to scope, "conversation_encryption" to encryption, "app_name" to "Atlas", "title" to "Atlas",
        "body" to text, "message_id" to id)

    private fun <T> eventually(what: String, read: () -> T?): T {
        val deadline = SystemClock.elapsedRealtime() + 5000
        while (true) {
            read()?.let { return it }
            if (SystemClock.elapsedRealtime() > deadline) throw AssertionError("Timed out waiting for $what")
            Thread.sleep(50)
        }
    }

    private fun shown(tag: String): Notification? = manager.activeNotifications.firstOrNull { it.tag == tag }?.notification
    private fun post(data: Map<String, String>): Notification {
        assertTrue(BotSurfaces.push(context, data))
        val id = data["message_id"] ?: data.getValue("approval_id")
        return eventually("the notification for $id") { shown(BotSurfaces.messageTag(id)) }
    }
    private fun gone(tag: String) = eventually("$tag to leave the shade") { if (shown(tag) == null) true else null }

    private fun carActions(notification: Notification) = NotificationCompat.getInvisibleActions(notification)
    private fun carReply(notification: Notification) =
        carActions(notification).single { it.semanticAction == NotificationCompat.Action.SEMANTIC_ACTION_REPLY }
    private fun carRead(notification: Notification) =
        carActions(notification).single { it.semanticAction == NotificationCompat.Action.SEMANTIC_ACTION_MARK_AS_READ }

    private fun speak(reply: NotificationCompat.Action, words: String) {
        val inputs = reply.remoteInputs!!
        val fill = Intent()
        RemoteInput.addResultsToIntent(inputs, fill, Bundle().apply { putCharSequence(inputs.single().resultKey, words) })
        reply.actionIntent!!.send(context, 0, fill)
    }

    @Test fun plainBotMessageMeetsTheAndroidAutoMessagingContract() {
        val notification = post(message("m1", "The build finished. Should I deploy it?"))

        val style = NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(notification)!!
        assertEquals("The build finished. Should I deploy it?", style.messages.single().text.toString())
        assertEquals("Atlas", style.messages.single().person!!.name.toString())
        assertFalse(style.user.name.isNullOrBlank())

        assertEquals(2, carActions(notification).size)
        val reply = carReply(notification)
        assertFalse(reply.showsUserInterface)
        assertEquals(1, reply.remoteInputs!!.size)
        assertTrue(reply.remoteInputs!!.single().allowFreeFormInput)
        val read = carRead(notification)
        assertFalse(read.showsUserInterface)
        assertTrue(read.remoteInputs.isNullOrEmpty())
        if (Build.VERSION.SDK_INT >= 31) {
            for (action in listOf(reply, read)) {
                assertTrue(action.actionIntent!!.isBroadcast)
                assertFalse(action.actionIntent!!.isActivity)
            }
            assertFalse("Android Auto writes the dictated text into the reply intent", reply.actionIntent!!.isImmutable)
            assertTrue(read.actionIntent!!.isImmutable)
        }

        assertEquals(1, NotificationCompat.getActionCount(notification))
        val phoneReply = NotificationCompat.getAction(notification, 0)!!
        assertEquals(NotificationCompat.Action.SEMANTIC_ACTION_NONE, phoneReply.semanticAction)
        if (Build.VERSION.SDK_INT >= 31) {
            assertTrue(phoneReply.actionIntent!!.isActivity)
            assertTrue(notification.actions.single().isAuthenticationRequired)
        }
    }

    @Test fun spokenReplyIsQueuedForBackgroundDeliveryAndClearsTheMessage() {
        val notification = post(message("m1", "The build finished. Should I deploy it?"))
        speak(carReply(notification), "Yes, deploy it to staging")

        val store = BotNativeStore(context)
        val queued = eventually("the queued reply") { store.pending().takeIf { it.length() == 1 }?.getJSONObject(0) }
        val action = queued.getJSONObject("action")
        assertEquals("ask_bot", action.getString("kind"))
        assertEquals("bot", action.getString("botId"))
        assertEquals("room", action.getString("conversationId"))
        assertEquals("Yes, deploy it to staging", action.getString("text"))
        assertEquals(scope, queued.getString("scope"))
        assertEquals(0, store.foregroundActions().length())
        assertNotNull(BotDeliveryPolicy.request(JSONObject(queued.toString()).put("backgroundDelivery", true), store.snapshot()!!))

        gone(BotSurfaces.messageTag("m1"))
        gone(BotSurfaces.stackTag("bot:bot"))
    }

    @Test fun hearingAMessageClearsItAndTheStackLeavesWithTheLast() {
        val first = post(message("m1", "Good morning. Two invoices need a look."))
        val second = post(message("m2", "The second one is overdue."))

        carRead(first).actionIntent!!.send()
        gone(BotSurfaces.messageTag("m1"))
        assertNotNull(shown(BotSurfaces.messageTag("m2")))
        assertNotNull(shown(BotSurfaces.stackTag("bot:bot")))

        carRead(second).actionIntent!!.send()
        gone(BotSurfaces.messageTag("m2"))
        gone(BotSurfaces.stackTag("bot:bot"))
        assertEquals(0, BotNativeStore(context).pending().length())
    }

    @Test fun emptyDictationSendsNothingAndKeepsTheMessage() {
        val notification = post(message("m1", "Should I send the report?"))
        speak(carReply(notification), "   ")

        eventually("the failure notice") { shown("flow-bot:delivery-error") }
        assertEquals(0, BotNativeStore(context).pending().length())
        assertNotNull(shown(BotSurfaces.messageTag("m1")))
    }

    @Test fun encryptedChatsAndApprovalsStayOnThePhone() {
        val encrypted = post(message("m1", "Sealed message", encryption = "e2e"))
        assertTrue(carActions(encrypted).isEmpty())
        assertEquals(1, NotificationCompat.getActionCount(encrypted))

        val approval = post(mapOf("category" to "flow_like_bot_approval", "user_id" to "alice", "bot_id" to "bot",
            "conversation_id" to "room", "native_scope" to scope, "conversation_encryption" to "plain",
            "app_name" to "Atlas", "title" to "Atlas", "body" to "Send the invoice to ACME?",
            "approval_id" to "approval-1", "turn_id" to "turn-1"))
        assertTrue(carActions(approval).isEmpty())
        assertEquals(2, NotificationCompat.getActionCount(approval))
    }

    @Test fun botTheBackgroundSenderRefusesGetsNoCarReply() {
        val snapshot = BotNativeStore(context).snapshot()!!
        snapshot.getJSONArray("bots").getJSONObject(0).put("local", true)
        BotNativeStore(context).publish(snapshot)

        val notification = post(message("m1", "I run on your laptop."))
        assertTrue(carActions(notification).isEmpty())
        assertEquals(1, NotificationCompat.getActionCount(notification))
    }
}
