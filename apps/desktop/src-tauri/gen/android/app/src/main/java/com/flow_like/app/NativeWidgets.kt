package com.flow_like.app

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.text.TextPaint
import android.util.SizeF
import android.util.TypedValue
import android.view.View
import android.widget.RemoteViews
import androidx.core.content.res.ResourcesCompat
import org.json.JSONObject
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min

/** A widget the picker offers: fixed content, or content chosen in its configuration activity. */
internal class NativeWidgetSpec(
    val provider: Class<out BotWidgetProvider>,
    val fixedKind: String? = null,
    val configure: Class<out NativeWidgetConfigureActivity>? = null,
    val prompt: String = "",
)

internal object NativeWidgets {
    val specs = listOf(
        NativeWidgetSpec(BotWidgetProvider::class.java, configure = NativeWidgetConfigureActivity::class.java,
            prompt = "Choose what this widget shows."),
        NativeWidgetSpec(BotChatWidgetProvider::class.java, configure = BotChatWidgetConfigureActivity::class.java,
            prompt = "Choose a bot to show its chat."),
        NativeWidgetSpec(InboxWidgetProvider::class.java, fixedKind = "inbox"),
        NativeWidgetSpec(FlowPilotWidgetProvider::class.java, fixedKind = "flowpilot"),
    )

    fun update(context: Context, only: IntArray? = null) {
        val manager = AppWidgetManager.getInstance(context)
        val snapshot = BotNativeStore(context).snapshot()
        val store = NativeSurfaceStore(context)
        val renderer = NativeWidgetLayout(context, snapshot)
        for (spec in specs) for (id in manager.getAppWidgetIds(ComponentName(context, spec.provider))) {
            if (only != null && id !in only) continue
            try {
                manager.updateAppWidget(id, renderer.views(id, spec, manager.getAppWidgetOptions(id), configuration(spec, snapshot, store, id)))
            } catch (_: Exception) { }
        }
    }

    private fun configuration(spec: NativeWidgetSpec, snapshot: JSONObject?, store: NativeSurfaceStore, id: Int): JSONObject? {
        val kind = spec.fixedKind ?: return store.get(id)
        return snapshot?.let {
            JSONObject().put("scope", it.optString("scope")).put("kind", kind).put("id", "")
                .put("title", NativeSurfacePolicy.sections[kind] ?: "Flow-Like")
        }
    }
}

/** Lays a [WidgetModel] out for each size the launcher may show, dropping what does not fit. */
private class NativeWidgetLayout(private val context: Context, private val snapshot: JSONObject?) {
    private val scope = snapshot?.optString("scope").orEmpty()
    private val images = NativeWidgetImages(context, scope)
    private val content = NativeWidgetContent()
    private val metrics = context.resources.displayMetrics
    private val fontScale = context.resources.configuration.fontScale
    private val bodyPaint = TextPaint(TextPaint.ANTI_ALIAS_FLAG).apply {
        textSize = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, 14f, metrics)
        typeface = ResourcesCompat.getFont(context, R.font.flow_inter_regular)
    }

    fun views(id: Int, spec: NativeWidgetSpec, options: Bundle, config: JSONObject?): RemoteViews {
        val model = content.build(snapshot, config, spec.configure != null, spec.prompt)
        val sizes = sizes(options)
        if (model.custom != null) return render(id, spec, model, sizes.maxBy { it.width * it.height })
        if (Build.VERSION.SDK_INT >= 31 && sizes.size > 1) return RemoteViews(sizes.associateWith { render(id, spec, model, it) })
        return render(id, spec, model, sizes.first())
    }

    private fun sizes(options: Bundle): List<SizeF> {
        if (Build.VERSION.SDK_INT >= 31) {
            @Suppress("DEPRECATION")
            val sizes = options.getParcelableArrayList<SizeF>(AppWidgetManager.OPTION_APPWIDGET_SIZES)
            if (!sizes.isNullOrEmpty()) return sizes.distinct().take(6)
        }
        val portrait = context.resources.configuration.orientation != Configuration.ORIENTATION_LANDSCAPE
        val width = options.getInt(if (portrait) AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH else AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH)
        val height = options.getInt(if (portrait) AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT else AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT)
        return listOf(SizeF(if (width > 0) width.toFloat() else 250f, if (height > 0) height.toFloat() else 180f))
    }

    private fun render(id: Int, spec: NativeWidgetSpec, model: WidgetModel, size: SizeF): RemoteViews =
        when (val kind = WidgetSize.of(size.width, size.height)) {
            WidgetSize.TINY -> tiny(id, spec, model, size)
            WidgetSize.STRIP -> strip(id, spec, model, size)
            else -> panel(id, spec, model, size, kind == WidgetSize.SQUARE)
        }

    private fun tiny(id: Int, spec: NativeWidgetSpec, model: WidgetModel, size: SizeF): RemoteViews {
        val views = RemoteViews(context.packageName, R.layout.widget_tiny)
        images.apply(views, R.id.widget_icon, model.image, 40)
        val labelled = size.height >= 88 && size.width >= 72
        views.setTextViewText(R.id.widget_title, model.title.take(60))
        views.setViewVisibility(R.id.widget_title, if (labelled) View.VISIBLE else View.GONE)
        badge(views, R.id.widget_badge, model.badge)
        views.setOnClickPendingIntent(android.R.id.background, pending(id, spec, model.launch))
        views.setContentDescription(android.R.id.background, spoken(model.title, model.badge, model.line))
        return views
    }

    private fun strip(id: Int, spec: NativeWidgetSpec, model: WidgetModel, size: SizeF): RemoteViews {
        val views = RemoteViews(context.packageName, R.layout.widget_strip)
        images.apply(views, R.id.widget_icon, model.image, 36)
        views.setTextViewText(R.id.widget_title, model.title.take(100))
        text(views, R.id.widget_time, model.time)
        text(views, R.id.widget_subtitle, model.line.take(200))
        badge(views, R.id.widget_badge, model.badge)
        val action = model.actions.firstOrNull { !it.primary }?.takeIf { size.width >= 200 }
        views.setViewVisibility(R.id.widget_action, if (action != null) View.VISIBLE else View.GONE)
        if (action != null) {
            views.setImageViewResource(R.id.widget_action, NativeWidgetImages.glyphResource(action.glyph))
            views.setContentDescription(R.id.widget_action, action.label)
            views.setOnClickPendingIntent(R.id.widget_action, pending(id, spec, action.launch))
        }
        views.setOnClickPendingIntent(android.R.id.background, pending(id, spec, model.launch))
        views.setContentDescription(android.R.id.background, spoken(model.title, model.badge, model.line))
        return views
    }

    /**
     * Launchers reapply an update onto the views they already show when the layout id is unchanged, so every
     * container is emptied and every toggled view gets an explicit visibility before this pass adds to it.
     */
    private fun panel(id: Int, spec: NativeWidgetSpec, model: WidgetModel, size: SizeF, compact: Boolean): RemoteViews {
        val views = RemoteViews(context.packageName, R.layout.widget_panel)
        views.removeAllViews(R.id.widget_body)
        views.removeAllViews(R.id.widget_footer)
        views.setViewVisibility(R.id.widget_body, View.VISIBLE)
        views.setViewVisibility(R.id.widget_image, View.GONE)
        views.setViewVisibility(R.id.widget_footer, View.GONE)
        images.apply(views, R.id.widget_icon, model.image, 32)
        views.setTextViewText(R.id.widget_title, model.title.take(100))
        text(views, R.id.widget_subtitle, model.subtitle)
        badge(views, R.id.widget_badge, model.badge)
        views.setOnClickPendingIntent(android.R.id.background, pending(id, spec, model.launch))
        // Android 12 launchers offer "Reconfigure" on long press; older ones need the button.
        val configure = model.configurable && (!compact || Build.VERSION.SDK_INT < 31)
        views.setViewVisibility(R.id.widget_configure, if (configure) View.VISIBLE else View.GONE)
        if (configure) views.setOnClickPendingIntent(R.id.widget_configure, pending(id, spec, WidgetLaunch.Configure))
        text(views, R.id.widget_status, model.status)

        val width = size.width - 28
        val header = max(40f, line(16f) + if (model.subtitle.isNotBlank()) line(12f) + 2 else 0f)
        val status = if (model.status.isNotBlank()) line(12f) + 6 else 0f
        var body = size.height - 28 - header - 2 - status
        val listed = model.bubbles.isNotEmpty() || model.rows.isNotEmpty() || model.metrics.isNotEmpty() || model.custom != null
        val footer = 48f
        // Buttons only where the content keeps at least one line beside them.
        if (model.actions.isNotEmpty() && body >= footer + if (listed) line(14f) * 1.15f + 22 else 0f) {
            footer(views, id, spec, model.actions, labelled = width >= 170)
            body -= footer
        }

        if (model.custom != null && custom(views, model.custom, width, body)) return views
        val shown = when {
            model.bubbles.isNotEmpty() -> bubbles(views, model.bubbles, width, body)
            model.rows.isNotEmpty() -> rows(views, id, spec, model.rows, body, compact)
            model.metrics.isNotEmpty() -> metrics(views, id, spec, model.metrics, width, body)
            else -> false
        }
        if (!shown) paragraph(views, model, body)
        return views
    }

    private fun custom(views: RemoteViews, widget: JSONObject, width: Float, height: Float): Boolean {
        if (width < 144 || height < 88) return false
        val image = NativeWidgetRenderer.render(context, widget, width.toInt(), height.toInt())
        views.setImageViewBitmap(R.id.widget_image, image)
        views.setContentDescription(R.id.widget_image, NativeWidgetRenderer.description(widget))
        views.setViewVisibility(R.id.widget_image, View.VISIBLE)
        views.setViewVisibility(R.id.widget_body, View.GONE)
        return true
    }

    /** Newest messages that fit, shown oldest first like the chat. */
    private fun bubbles(views: RemoteViews, bubbles: List<WidgetBubble>, width: Float, height: Float): Boolean {
        var remaining = height
        val fitted = ArrayDeque<WidgetBubble>()
        for (bubble in bubbles.asReversed()) {
            val needed = bubbleHeight(bubble.text, width)
            if (needed > remaining) break
            remaining -= needed
            fitted.addFirst(bubble)
        }
        for (bubble in fitted) {
            val item = RemoteViews(context.packageName, if (bubble.mine) R.layout.widget_bubble_mine else R.layout.widget_bubble_theirs)
            item.setTextViewText(R.id.bubble_text, bubble.text)
            item.setContentDescription(R.id.bubble_text, if (bubble.mine) "You: ${bubble.text}" else bubble.text)
            views.addView(R.id.widget_body, item)
        }
        return fitted.isNotEmpty()
    }

    private fun bubbleHeight(text: String, width: Float): Float {
        val available = max(40f, width - 28 - 24) * metrics.density
        val lines = ceil(bodyPaint.measureText(text) * 1.1f / available).toInt().coerceIn(1, 3)
        return lines * line(14f) * 1.15f + 16 + 6
    }

    private fun rows(views: RemoteViews, id: Int, spec: NativeWidgetSpec, rows: List<WidgetRow>, height: Float, compact: Boolean): Boolean {
        val rowHeight = max(48f, line(14f) + line(12f) + 18) + 6
        val count = floor(height / rowHeight).toInt().coerceIn(0, 8)
        for (row in rows.take(count)) {
            val item = RemoteViews(context.packageName, R.layout.widget_row)
            item.setTextViewText(R.id.row_title, row.title.take(120))
            text(item, R.id.row_detail, row.detail)
            text(item, R.id.row_time, row.time)
            badge(item, R.id.row_badge, row.badge)
            if (row.image != null && !compact) {
                images.apply(item, R.id.row_icon, row.image, 30)
                item.setViewVisibility(R.id.row_icon, View.VISIBLE)
            }
            item.setOnClickPendingIntent(R.id.row_root, pending(id, spec, row.launch))
            item.setContentDescription(R.id.row_root, spoken(row.title, row.badge, row.detail))
            views.addView(R.id.widget_body, item)
        }
        return count > 0
    }

    private fun metrics(views: RemoteViews, id: Int, spec: NativeWidgetSpec, metrics: List<WidgetMetric>, width: Float, height: Float): Boolean {
        if (height < line(26f) + line(12f) + 28) return false
        val group = RemoteViews(context.packageName, R.layout.widget_metrics)
        for (metric in metrics.take(min(3, max(1, (width / 96).toInt())))) {
            val item = RemoteViews(context.packageName, R.layout.widget_metric)
            item.setTextViewText(R.id.metric_value, metric.value.take(24))
            item.setTextViewText(R.id.metric_label, metric.label.take(80))
            item.setOnClickPendingIntent(R.id.metric_root, pending(id, spec, metric.launch))
            group.addView(R.id.metrics_root, item)
        }
        views.addView(R.id.widget_body, group)
        return true
    }

    private fun paragraph(views: RemoteViews, model: WidgetModel, height: Float) {
        val hint = model.hint.isNotBlank() && model.bubbles.isEmpty() && model.rows.isEmpty()
        val value = if (hint) model.hint else model.line
        if (value.isBlank()) return
        val lines = floor((height - 6) / (line(14f) * 1.15f)).toInt()
        if (lines < 1) return
        val item = RemoteViews(context.packageName, if (hint) R.layout.widget_hint else R.layout.widget_text)
        item.setTextViewText(R.id.text_body, value.take(400))
        item.setInt(R.id.text_body, "setMaxLines", lines.coerceAtMost(8))
        views.addView(R.id.widget_body, item)
    }

    private fun footer(views: RemoteViews, id: Int, spec: NativeWidgetSpec, actions: List<WidgetAction>, labelled: Boolean) {
        for (action in actions.take(2)) {
            val item = RemoteViews(context.packageName, if (action.primary) R.layout.widget_button_primary else R.layout.widget_button_icon)
            item.setImageViewResource(R.id.action_icon, NativeWidgetImages.glyphResource(action.glyph))
            item.setTextViewText(R.id.action_label, action.label)
            item.setViewVisibility(R.id.action_label, if (action.primary && labelled) View.VISIBLE else View.GONE)
            item.setOnClickPendingIntent(R.id.action_root, pending(id, spec, action.launch))
            item.setContentDescription(R.id.action_root, action.label)
            views.addView(R.id.widget_footer, item)
        }
        views.setViewVisibility(R.id.widget_footer, View.VISIBLE)
    }

    private fun pending(id: Int, spec: NativeWidgetSpec, launch: WidgetLaunch): PendingIntent {
        val intent = when (launch) {
            is WidgetLaunch.Surface -> NativeSurfaceLauncher.intent(context, launch.choice, scope, launch.itemId)
                .apply { launch.path?.let { putExtra("path", it) } }
            WidgetLaunch.Configure -> Intent(context, spec.configure ?: NativeWidgetConfigureActivity::class.java)
                .setData(Uri.parse("flow-like://widget/$id")).putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id)
            WidgetLaunch.Home -> Intent(context, MainActivity::class.java)
        }
        return PendingIntent.getActivity(context, id, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    }

    private fun text(views: RemoteViews, viewId: Int, value: String) {
        views.setTextViewText(viewId, value)
        views.setViewVisibility(viewId, if (value.isBlank()) View.GONE else View.VISIBLE)
    }

    private fun badge(views: RemoteViews, viewId: Int, value: String) = text(views, viewId, value)

    private fun spoken(title: String, badge: String, detail: String) = listOfNotNull(
        title, badge.takeIf { it.isNotBlank() }?.let { "$it new" }, detail.takeIf { it.isNotBlank() }).joinToString(". ")

    /** Height of one text line in dp at the user's font scale. */
    private fun line(sp: Float) = sp * fontScale * 1.25f
}

open class BotWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        try { NativeWidgets.update(context, ids) } catch (_: Exception) { }
    }
    override fun onAppWidgetOptionsChanged(context: Context, manager: AppWidgetManager, id: Int, options: Bundle) {
        try { NativeWidgets.update(context, intArrayOf(id)) } catch (_: Exception) { }
    }
    override fun onDeleted(context: Context, ids: IntArray) {
        NativeSurfaceStore(context).delete(ids)
    }
}

class BotChatWidgetProvider : BotWidgetProvider()
class InboxWidgetProvider : BotWidgetProvider()
class FlowPilotWidgetProvider : BotWidgetProvider()
