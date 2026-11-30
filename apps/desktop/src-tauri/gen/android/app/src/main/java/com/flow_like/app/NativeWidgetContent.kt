package com.flow_like.app

import org.json.JSONObject
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale

/** Size classes in dp: one cell, one row of cells, a small square, and anything larger. */
internal enum class WidgetSize {
    TINY, STRIP, SQUARE, PANEL;

    companion object {
        fun of(width: Float, height: Float): WidgetSize = when {
            width < 110 -> TINY
            height < 110 -> if (width < 130) TINY else STRIP
            width < 230 -> SQUARE
            else -> PANEL
        }
    }
}

internal enum class WidgetGlyph { BOT, BELL, SPARKLES, MESSAGE, CLOCK, GRID, CHART, STAR, ALERT, CHECKS, SHIELD, LOCK, ZAP, PEN, MIC, ARROW }

internal sealed interface WidgetImage {
    data class Glyph(val glyph: WidgetGlyph, val accent: Boolean = false) : WidgetImage
    data class Picture(val png: String, val template: Boolean) : WidgetImage
    data class Emoji(val text: String) : WidgetImage
    data class Bot(val id: String, val title: String, val png: String?) : WidgetImage
    data class App(val id: String, val title: String) : WidgetImage
    object Brand : WidgetImage
}

internal sealed interface WidgetLaunch {
    data class Surface(val choice: NativeSurfaceChoice, val itemId: String? = null, val path: String? = null) : WidgetLaunch
    object Configure : WidgetLaunch
    object Home : WidgetLaunch
}

internal data class WidgetRow(
    val title: String,
    val detail: String = "",
    val time: String = "",
    val badge: String = "",
    val image: WidgetImage? = null,
    val launch: WidgetLaunch,
)

internal data class WidgetBubble(val text: String, val mine: Boolean)
internal data class WidgetMetric(val value: String, val label: String, val launch: WidgetLaunch)
internal data class WidgetAction(val label: String, val glyph: WidgetGlyph, val primary: Boolean, val launch: WidgetLaunch)

/** What a widget shows, independent of its size; the renderer drops what does not fit. */
internal data class WidgetModel(
    val title: String,
    val image: WidgetImage,
    val launch: WidgetLaunch,
    val subtitle: String = "",
    val time: String = "",
    val badge: String = "",
    val summary: String = "",
    val hint: String = "",
    val rows: List<WidgetRow> = emptyList(),
    val bubbles: List<WidgetBubble> = emptyList(),
    val metrics: List<WidgetMetric> = emptyList(),
    val actions: List<WidgetAction> = emptyList(),
    val status: String = "",
    val custom: JSONObject? = null,
    val configurable: Boolean = false,
) {
    /** One line for a single-row widget: the summary, else the first row. */
    val line: String
        get() = summary.ifBlank {
            rows.firstOrNull()?.let { listOf(it.title, it.detail).filter(String::isNotBlank).joinToString(" · ") }
                ?: metrics.firstOrNull()?.let { "${it.value} ${it.label}" } ?: hint
        }
}

internal class NativeWidgetContent(
    private val now: Instant = Instant.now(),
    private val zone: ZoneId = ZoneId.systemDefault(),
    private val locale: Locale = Locale.getDefault(),
) {
    private class SectionRead(val title: String, val items: List<JSONObject>, val status: String)

    fun build(snapshot: JSONObject?, config: JSONObject?, configurable: Boolean, prompt: String): WidgetModel {
        if (snapshot == null) return WidgetModel("Flow-Like", WidgetImage.Brand, WidgetLaunch.Home,
            summary = "Open Flow-Like to refresh", hint = "Open Flow-Like to sign in and refresh this widget.",
            configurable = configurable)
        if (config == null || config.optString("scope") != snapshot.optString("scope")) return WidgetModel("Flow-Like",
            WidgetImage.Brand, if (configurable) WidgetLaunch.Configure else WidgetLaunch.Home,
            summary = prompt, hint = prompt, configurable = configurable)
        val choice = NativeSurfaceChoice(config.optString("kind"), config.optString("id"), config.optString("title", "Flow-Like"))
        val model = when (choice.kind) {
            "bot" -> bot(snapshot, choice)
            "bots" -> bots(snapshot, choice)
            "inbox" -> inbox(snapshot, choice)
            "flowpilot" -> flowPilot(choice)
            "usage", "workspace" -> metrics(snapshot, choice)
            "app" -> app(snapshot, choice, config.optString("path").takeIf { it.isNotBlank() && it != "null" })
            "event" -> event(snapshot, choice)
            "custom" -> custom(snapshot, choice)
            in NativeSurfacePolicy.sections -> section(snapshot, choice)
            else -> unavailable(choice, "This entry is unavailable. Choose it again.")
        }
        return model.copy(configurable = configurable)
    }

    private fun bot(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val bot = bot(snapshot, choice.id) ?: return unavailable(choice, "This bot is no longer available. Choose it again.")
        val title = bot.optString("title").ifBlank { "Bot" }
        val chat = directChat(snapshot, choice.id)
        val target = NativeSurfaceChoice("bot", choice.id, title)
        val open = WidgetLaunch.Surface(target, chat?.let { "conversation:" + it.optString("id") })
        val actions = listOf(WidgetAction("Message", WidgetGlyph.PEN, true, open),
            WidgetAction("Voice", WidgetGlyph.MIC, false, WidgetLaunch.Surface(target, "voice")))
        val base = WidgetModel(title, botImage(bot), open, actions = actions, status = NativeSurfacePolicy.observedAge(snapshot))
        if (chat == null) return base.copy(summary = "Say hello to $title", hint = "No messages yet. Say hello to $title.")
        val time = time(chat.optString("updatedAt"))
        val opened = base.copy(subtitle = time, time = time, badge = badge(chat.optInt("unread")))
        if (chat.optBoolean("encrypted")) return opened.copy(summary = "Encrypted chat",
            hint = "This chat is end-to-end encrypted. Open it to read.")
        val bubbles = NativeSurfacePolicy.array(chat.optJSONArray("messages")).mapNotNull { message ->
            clean(message.optString("text")).takeIf { it.isNotBlank() }?.let { WidgetBubble(it, message.optString("from") == "you") }
        }.takeLast(4)
        val summary = preview(chat)
        return opened.copy(bubbles = bubbles, summary = summary.ifBlank { "No messages yet" },
            hint = if (summary.isBlank()) "No messages yet. Say hello to $title." else "")
    }

    private fun bots(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val read = read(snapshot, choice) ?: return refresh(snapshot, choice, WidgetGlyph.MESSAGE)
        val entries = read.items.mapNotNull { item -> bot(snapshot, item.optString("id")) }.map { bot ->
            val id = bot.optString("id")
            val title = bot.optString("title").ifBlank { "Bot" }
            val chat = directChat(snapshot, id)
            val detail = when {
                chat == null -> "No messages yet"
                chat.optBoolean("encrypted") -> "Encrypted chat"
                else -> preview(chat)
            }
            (instant(chat?.optString("updatedAt"))?.toEpochMilli() ?: 0L) to WidgetRow(title, detail,
                time(chat?.optString("updatedAt")), badge(chat?.optInt("unread") ?: 0), botImage(bot),
                WidgetLaunch.Surface(NativeSurfaceChoice("bot", id, title), chat?.let { "conversation:" + it.optString("id") }))
        }.sortedByDescending { it.first }
        val unread = entries.sumOf { it.second.badge.removeSuffix("+").toIntOrNull() ?: 0 }
        return WidgetModel(read.title, WidgetImage.Glyph(WidgetGlyph.MESSAGE), WidgetLaunch.Surface(choice),
            badge = badge(unread), rows = entries.map { it.second }, status = read.status,
            hint = if (entries.isEmpty()) "No bots yet. Create one in Flow-Like." else "")
    }

    private fun inbox(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val read = read(snapshot, choice) ?: return refresh(snapshot, choice, WidgetGlyph.BELL)
        val rows = read.items.map { item ->
            WidgetRow(item.optString("title", "Notification"), clean(item.optString("subtitle")),
                image = notificationImage(item.optJSONObject("icon")), launch = WidgetLaunch.Surface(choice, item.optString("id")))
        }
        return WidgetModel("Notifications", WidgetImage.Glyph(WidgetGlyph.BELL), WidgetLaunch.Surface(choice),
            badge = if (rows.size >= 8) "8+" else badge(rows.size), rows = rows, status = read.status,
            hint = if (rows.isEmpty()) "You're all caught up." else "")
    }

    private fun flowPilot(choice: NativeSurfaceChoice): WidgetModel {
        val target = NativeSurfaceChoice("flowpilot", choice.id, "FlowPilot")
        val ask = WidgetLaunch.Surface(target)
        return WidgetModel("FlowPilot", WidgetImage.Glyph(WidgetGlyph.SPARKLES, accent = true), ask,
            summary = "Type or talk", hint = "Ask about your apps, runs and data.",
            actions = listOf(WidgetAction("Ask", WidgetGlyph.PEN, true, ask),
                WidgetAction("Voice", WidgetGlyph.MIC, false, WidgetLaunch.Surface(target, "voice"))))
    }

    private fun metrics(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val read = read(snapshot, choice) ?: return refresh(snapshot, choice, WidgetGlyph.CHART)
        val metrics = read.items.map { item ->
            WidgetMetric(item.optString("value").ifBlank { "–" }, item.optString("title"), WidgetLaunch.Surface(choice, item.optString("id")))
        }
        return WidgetModel(read.title, WidgetImage.Glyph(WidgetGlyph.CHART), WidgetLaunch.Surface(choice),
            metrics = metrics, status = read.status, hint = if (metrics.isEmpty()) "Nothing to show yet." else "")
    }

    private fun section(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val glyph = sectionGlyph(choice.kind)
        val read = read(snapshot, choice) ?: return refresh(snapshot, choice, glyph)
        val rows = read.items.map { item ->
            val subtitle = item.optString("subtitle")
            val subtitleTime = time(subtitle)
            val detail = listOf(item.optString("value"), item.optString("status"), if (subtitleTime.isEmpty()) subtitle else "")
                .map(::clean).filter { it.isNotBlank() }.distinct().joinToString(" · ")
            val stamp = subtitleTime.ifEmpty { time(item.optString("updatedAt").ifBlank { item.optString("startedAt") }) }
            WidgetRow(item.optString("title", "Open"), detail.take(180), stamp, image = itemImage(snapshot, item, glyph),
                launch = WidgetLaunch.Surface(choice, item.optString("id")))
        }
        return WidgetModel(read.title, WidgetImage.Glyph(glyph), WidgetLaunch.Surface(choice), rows = rows,
            badge = if (choice.kind in setOf("attention", "bot_approvals")) badge(rows.size) else "",
            status = read.status, hint = if (rows.isEmpty()) "Nothing to show yet." else "")
    }

    private fun app(snapshot: JSONObject, choice: NativeSurfaceChoice, path: String?): WidgetModel {
        val app = NativeSurfacePolicy.array(snapshot.optJSONArray("apps")).firstOrNull { it.optString("id") == choice.id }
            ?: return unavailable(choice, "This app is unavailable. Choose it again.")
        val title = app.optString("title").ifBlank { choice.title }
        val launch = WidgetLaunch.Surface(NativeSurfaceChoice("app", choice.id, title), path = path)
        return WidgetModel(title, WidgetImage.App(choice.id, title), launch, subtitle = path ?: "",
            summary = path ?: "Tap to open", actions = listOf(WidgetAction("Open", WidgetGlyph.ARROW, true, launch)))
    }

    private fun event(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val event = NativeSurfacePolicy.array(snapshot.optJSONArray("events")).firstOrNull {
            it.optString("id") == choice.id && NativeSurfacePolicy.arrayStrings(it.optJSONArray("surfaces")).contains("widget")
        } ?: return unavailable(choice, "This Event is unavailable. Choose it again.")
        val title = event.optString("title").ifBlank { choice.title }
        val appTitle = event.optString("subtitle")
        val launch = WidgetLaunch.Surface(NativeSurfaceChoice("event", choice.id, title))
        val image = event.optString("appId").takeIf { it.isNotBlank() }?.let { WidgetImage.App(it, appTitle.ifBlank { title }) }
            ?: WidgetImage.Glyph(WidgetGlyph.ZAP)
        return WidgetModel(title, image, launch, subtitle = appTitle, summary = appTitle.ifBlank { "Tap to open this Event" },
            actions = listOf(WidgetAction("Open", WidgetGlyph.ZAP, true, launch)))
    }

    private fun custom(snapshot: JSONObject, choice: NativeSurfaceChoice): WidgetModel {
        val launch = WidgetLaunch.Surface(choice)
        val custom = NativeSurfacePolicy.custom(snapshot, choice.id)
            ?: return unavailable(choice, "This widget is unavailable. Choose it again.")
        val title = custom.optString("title", choice.title)
        val image = custom.optString("appId").takeIf { it.isNotBlank() }?.let { WidgetImage.App(it, title) }
            ?: WidgetImage.Glyph(WidgetGlyph.CHART)
        val age = NativeSurfacePolicy.observedAge(snapshot, custom)
        if (custom.optString("state") != "ready") {
            val message = custom.optString("message").ifBlank { "Open the app to refresh this widget" }
            return WidgetModel(title, image, launch, summary = message, hint = message)
        }
        val warned = (custom.optJSONArray("warnings")?.length() ?: 0) > 0
        val view = if (custom.optString("kind") == "chart") "Open app to view chart" else "Open app to view content"
        return WidgetModel(title, image, launch, summary = view, hint = view, custom = custom,
            status = age.ifEmpty { if (warned) "Open app for complete content" else "" })
    }

    private fun read(snapshot: JSONObject, choice: NativeSurfaceChoice): SectionRead? {
        val section = NativeSurfacePolicy.section(snapshot, choice.kind) ?: return null
        val title = section.optString("title").ifBlank { NativeSurfacePolicy.sections[choice.kind] ?: choice.title }
        val expired = section.has("expiresAt") && BotNativeStore.expired(section.getString("expiresAt"))
        if (section.optString("state") != "ready" || expired) return null
        return SectionRead(title, NativeSurfacePolicy.array(section.optJSONArray("items")), NativeSurfacePolicy.observedAge(snapshot, section))
    }

    private fun refresh(snapshot: JSONObject, choice: NativeSurfaceChoice, glyph: WidgetGlyph): WidgetModel {
        val section = NativeSurfacePolicy.section(snapshot, choice.kind)
        val title = section?.optString("title")?.ifBlank { null } ?: NativeSurfacePolicy.sections[choice.kind] ?: choice.title
        val message = if (section?.optString("state") == "signed_out") "Sign in to Flow-Like to see this." else "Open Flow-Like to refresh"
        return WidgetModel(title, WidgetImage.Glyph(glyph), WidgetLaunch.Surface(choice), summary = message, hint = message)
    }

    private fun unavailable(choice: NativeSurfaceChoice, message: String) = WidgetModel(choice.title.ifBlank { "Flow-Like" },
        WidgetImage.Brand, WidgetLaunch.Configure, summary = message, hint = message)

    private fun bot(snapshot: JSONObject, id: String): JSONObject? =
        NativeSurfacePolicy.array(snapshot.optJSONArray("bots")).firstOrNull { it.optString("id") == id && id.isNotBlank() }

    private fun botImage(bot: JSONObject) = WidgetImage.Bot(bot.optString("id"), bot.optString("title").ifBlank { "Bot" },
        bot.optJSONObject("icon")?.optString("png")?.takeIf { it.isNotBlank() })

    /** The reader's own direct chat with the bot; rooms and chats the reader only watches do not count. */
    private fun directChat(snapshot: JSONObject, botId: String): JSONObject? =
        NativeSurfacePolicy.array(snapshot.optJSONArray("conversations"))
            .filter { NativeSurfacePolicy.ownBotChat(it, botId) }
            .maxByOrNull { instant(it.optString("updatedAt"))?.toEpochMilli() ?: 0L }

    private fun preview(chat: JSONObject): String {
        val text = clean(chat.optString("preview"))
        if (text.isBlank()) return ""
        return if (chat.optString("previewFrom") == "you") "You: $text" else text
    }

    private fun notificationImage(icon: JSONObject?): WidgetImage {
        val png = icon?.optString("png").orEmpty()
        if (png.isNotBlank()) return WidgetImage.Picture(png, icon?.optBoolean("template") == true)
        val text = icon?.optString("text").orEmpty()
        if (text.isNotBlank()) return WidgetImage.Emoji(text.take(8))
        return WidgetImage.Brand
    }

    private fun itemImage(snapshot: JSONObject, item: JSONObject, glyph: WidgetGlyph): WidgetImage {
        val action = item.optJSONObject("action")
        action?.optString("botId")?.takeIf { it.isNotBlank() }?.let { id -> bot(snapshot, id)?.let { return botImage(it) } }
        val appId = action?.optString("appId")?.takeIf { it.isNotBlank() } ?: return WidgetImage.Glyph(glyph)
        val app = NativeSurfacePolicy.array(snapshot.optJSONArray("apps")).firstOrNull { it.optString("id") == appId }
            ?: return WidgetImage.Glyph(glyph)
        return WidgetImage.App(appId, app.optString("title").ifBlank { item.optString("title") })
    }

    private fun sectionGlyph(kind: String) = when (kind) {
        "attention" -> WidgetGlyph.ALERT
        "recent_runs" -> WidgetGlyph.CLOCK
        "recent_apps" -> WidgetGlyph.GRID
        "event_favorites" -> WidgetGlyph.STAR
        "bot_tasks" -> WidgetGlyph.CHECKS
        "bot_approvals" -> WidgetGlyph.SHIELD
        else -> WidgetGlyph.BOT
    }

    fun time(value: String?): String {
        val instant = instant(value) ?: return ""
        val date = instant.atZone(zone).toLocalDate()
        val today = now.atZone(zone).toLocalDate()
        return when {
            !date.isBefore(today) -> DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).format(instant.atZone(zone))
            date == today.minusDays(1) -> "Yesterday"
            date.isAfter(today.minusDays(7)) -> DateTimeFormatter.ofPattern("EEE", locale).format(date)
            else -> DateTimeFormatter.ofPattern("d MMM", locale).format(date)
        }
    }

    companion object {
        fun badge(count: Int): String = when {
            count <= 0 -> ""
            count > 99 -> "99+"
            else -> count.toString()
        }

        fun clean(value: String): String = value.replace(Regex("\\s+"), " ").trim().take(280)

        fun instant(value: String?): Instant? =
            value?.takeIf { it.length in 10..64 }?.let { try { Instant.parse(it) } catch (_: Exception) { null } }
    }
}
