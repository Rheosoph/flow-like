package com.flow_like.app

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import org.json.JSONObject
import java.util.UUID

/** Android Auto reads a bot message aloud and sends a spoken reply; nothing here may open a screen on the phone. */
internal object BotCarPolicy {
    const val REPLY = "bot-car-reply"
    const val MARK_READ = "bot-car-read"
    const val REPLY_KEY = "reply"
    const val MAX_REPLY_CHARS = 64000

    fun command(action: String?): String? =
        listOf(REPLY, MARK_READ).firstOrNull { action?.startsWith("$it:") == true }

    /** The car offers a reply only where the background sender would accept it, so a spoken reply never waits for the phone. */
    fun offersReply(action: JSONObject, scope: String, snapshot: JSONObject): Boolean = try {
        val probe = JSONObject().put("id", UUID.randomUUID().toString()).put("scope", scope).put("backgroundDelivery", true)
            .put("action", JSONObject(action.toString()).put("text", "reply"))
        BotDeliveryPolicy.request(probe, snapshot) != null
    } catch (_: Exception) { false }

    /** The stored bot question with the driver's words, or null when this notification may not be answered from the car. */
    fun reply(stored: JSONObject?, text: CharSequence?): JSONObject? {
        val action = stored?.optJSONObject("action") ?: return null
        if (!stored.optBoolean("backgroundDelivery") || action.optString("kind") != "ask_bot" || action.optBoolean("requiresReview")) return null
        val words = text?.toString()?.trim().orEmpty()
        if (words.isEmpty() || words.length > MAX_REPLY_CHARS) return null
        return JSONObject(action.toString()).put("text", words)
    }

    /** A bot's stack leaves the shade with its last message. `active` pairs each shown notification's tag with its group. */
    fun emptiesStack(active: List<Pair<String?, String?>>, tag: String, group: String): Boolean =
        active.none { (other, stack) -> stack == group && other != tag && other != BotSurfaces.stackTag(group) }

    fun actions(context: Context, id: String, notificationId: String, group: String): List<NotificationCompat.Action> {
        fun intent(command: String) = Intent(context, BotCarActionReceiver::class.java).setAction("$command:$id")
            .putExtra("action_id", id).putExtra("notification_id", notificationId).putExtra("group", group)
        val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
        val reply = NotificationCompat.Action.Builder(R.drawable.ic_notification, "Reply",
                PendingIntent.getBroadcast(context, 0, intent(REPLY), PendingIntent.FLAG_UPDATE_CURRENT or mutable))
            .setSemanticAction(NotificationCompat.Action.SEMANTIC_ACTION_REPLY).setShowsUserInterface(false)
            .addRemoteInput(RemoteInput.Builder(REPLY_KEY).setLabel("Reply to bot").build())
            .setAllowGeneratedReplies(false).build()
        val read = NotificationCompat.Action.Builder(R.drawable.ic_notification, "Mark as read",
                PendingIntent.getBroadcast(context, 0, intent(MARK_READ), PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE))
            .setSemanticAction(NotificationCompat.Action.SEMANTIC_ACTION_MARK_AS_READ).setShowsUserInterface(false).build()
        return listOf(reply, read)
    }
}

/** Private to the app: only the pending intents on a bot message reach it, and each names encrypted, scoped state. */
class BotCarActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val command = BotCarPolicy.command(intent.action) ?: return
        val notificationId = intent.getStringExtra("notification_id") ?: return
        val group = intent.getStringExtra("group") ?: return
        try {
            if (command == BotCarPolicy.REPLY) {
                val store = BotNativeStore(context)
                val id = intent.getStringExtra("action_id") ?: throw IllegalArgumentException()
                val stored = store.resolveAction(id) ?: throw IllegalStateException()
                val words = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(BotCarPolicy.REPLY_KEY)
                stored.put("action", BotCarPolicy.reply(stored, words) ?: throw IllegalStateException())
                BotSurfaces.queue(context, store, id, stored)
            }
            BotSurfaces.dismiss(context, notificationId, group)
        } catch (_: Exception) {
            BotSurfaces.deliveryFailure(context)
        }
    }
}
