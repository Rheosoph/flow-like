package com.flow_like.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffColorFilter
import android.graphics.RectF
import android.graphics.Shader
import android.util.Base64
import android.widget.RemoteViews
import androidx.core.content.ContextCompat
import androidx.core.content.res.ResourcesCompat
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Turns widget images into views. One instance serves one update pass and hands out the same bitmap for the same
 * image and size, so RemoteViews parcels each picture once across all size variants.
 */
internal class NativeWidgetImages(private val context: Context, private val scope: String) {
    private val density = min(context.resources.displayMetrics.density, 2.5f)
    private val cache = HashMap<String, Bitmap?>()
    private val palette = intArrayOf(0xffc2410c.toInt(), 0xff1d4ed8.toInt(), 0xff0f766e.toInt(), 0xff7e22ce.toInt(),
        0xff936100.toInt(), 0xffbe123c.toInt())

    fun apply(views: RemoteViews, viewId: Int, image: WidgetImage, sizeDp: Int) {
        when (image) {
            is WidgetImage.Glyph -> glyph(views, viewId, image, sizeDp)
            WidgetImage.Brand -> brand(views, viewId, sizeDp)
            else -> bitmap(image, sizeDp)?.let {
                views.setImageViewBitmap(viewId, it)
                views.setInt(viewId, "setBackgroundResource", 0)
                views.setViewPadding(viewId, 0, 0, 0, 0)
            } ?: brand(views, viewId, sizeDp)
        }
    }

    private fun glyph(views: RemoteViews, viewId: Int, image: WidgetImage.Glyph, sizeDp: Int) {
        val accented = image.accent && image.glyph == WidgetGlyph.SPARKLES
        views.setImageViewResource(viewId, if (accented) R.drawable.widget_glyph_sparkles_accent else glyphResource(image.glyph))
        views.setInt(viewId, "setBackgroundResource", R.drawable.widget_icon_tile)
        val padding = px(sizeDp * 0.24f)
        views.setViewPadding(viewId, padding, padding, padding, padding)
    }

    private fun brand(views: RemoteViews, viewId: Int, sizeDp: Int) {
        views.setImageViewResource(viewId, R.drawable.ic_notification)
        views.setInt(viewId, "setBackgroundResource", R.drawable.native_widget_logo)
        val padding = px(sizeDp * 0.14f)
        views.setViewPadding(viewId, padding, padding, padding, padding)
    }

    private fun bitmap(image: WidgetImage, sizeDp: Int): Bitmap? {
        val size = px(sizeDp.toFloat()).coerceIn(24, 192)
        val key = when (image) {
            is WidgetImage.Bot -> "bot:${image.id}:${image.png?.hashCode()}:$size"
            is WidgetImage.App -> "app:${image.id}:$size"
            is WidgetImage.Picture -> "png:${image.png.hashCode()}:${image.template}:$size"
            is WidgetImage.Emoji -> "emoji:${image.text}:$size"
            else -> return null
        }
        return cache.getOrPut(key) {
            try {
                when (image) {
                    is WidgetImage.Bot -> (decode(image.png) ?: BotAvatars.cached(context, image.id))?.let { crop(it, size, round = true) }
                        ?: initials(image.title, image.id, size, round = true)
                    is WidgetImage.App -> NativeAppIcons.bitmap(context, scope, image.id)?.let { crop(it, size, round = false) }
                        ?: initials(image.title, image.id, size, round = false)
                    is WidgetImage.Picture -> decode(image.png)?.let { if (image.template) template(it, size) else crop(it, size, round = false) }
                    is WidgetImage.Emoji -> emoji(image.text, size)
                    else -> null
                }
            } catch (_: Exception) { null }
        }
    }

    private fun px(dp: Float) = (dp * density).roundToInt()

    private fun decode(png: String?): Bitmap? {
        if (png.isNullOrBlank() || png.length > 43_692) return null
        val bytes = Base64.decode(png, Base64.DEFAULT)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth !in 1..1024 || bounds.outHeight !in 1..1024) return null
        return BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
    }

    private fun canvas(size: Int): Pair<Bitmap, Canvas> = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888).let { it to Canvas(it) }

    private fun crop(source: Bitmap, size: Int, round: Boolean): Bitmap {
        val (bitmap, canvas) = canvas(size)
        val scale = max(size.toFloat() / source.width, size.toFloat() / source.height)
        val shader = BitmapShader(source, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
            setLocalMatrix(Matrix().apply {
                setScale(scale, scale)
                postTranslate((size - source.width * scale) / 2f, (size - source.height * scale) / 2f)
            })
        }
        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply { this.shader = shader }
        shape(canvas, size, round, paint)
        return bitmap
    }

    private fun shape(canvas: Canvas, size: Int, round: Boolean, paint: Paint) {
        val bounds = RectF(0f, 0f, size.toFloat(), size.toFloat())
        val radius = if (round) size / 2f else size * 0.26f
        canvas.drawRoundRect(bounds, radius, radius, paint)
    }

    private fun tile(size: Int): Pair<Bitmap, Canvas> = canvas(size).also { (_, canvas) ->
        shape(canvas, size, false, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ContextCompat.getColor(context, R.color.widget_inset) })
    }

    private fun template(source: Bitmap, size: Int): Bitmap {
        val (bitmap, canvas) = tile(size)
        val inset = size * 0.2f
        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply {
            colorFilter = PorterDuffColorFilter(ContextCompat.getColor(context, R.color.setup_accent), PorterDuff.Mode.SRC_IN)
        }
        canvas.drawBitmap(source, null, RectF(inset, inset, size - inset, size - inset), paint)
        return bitmap
    }

    private fun emoji(text: String, size: Int): Bitmap {
        val (bitmap, canvas) = tile(size)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = size * 0.55f; textAlign = Paint.Align.CENTER }
        canvas.drawText(text, size / 2f, size / 2f - (paint.descent() + paint.ascent()) / 2f, paint)
        return bitmap
    }

    private fun initials(title: String, seed: String, size: Int, round: Boolean): Bitmap {
        val (bitmap, canvas) = canvas(size)
        shape(canvas, size, round, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = palette[Math.floorMod(seed.hashCode(), palette.size)] })
        val letters = title.split(Regex("\\s+")).filter { it.isNotBlank() }.take(2)
            .mapNotNull { word -> word.firstOrNull { it.isLetterOrDigit() }?.uppercaseChar() }.joinToString("")
        val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = 0xffffffff.toInt(); textAlign = Paint.Align.CENTER
            textSize = size * if (letters.length > 1) 0.36f else 0.44f
            typeface = ResourcesCompat.getFont(context, R.font.flow_inter_medium)
        }
        canvas.drawText(letters.ifEmpty { "?" }, size / 2f, size / 2f - (paint.descent() + paint.ascent()) / 2f, paint)
        return bitmap
    }

    companion object {
        fun glyphResource(glyph: WidgetGlyph): Int = when (glyph) {
            WidgetGlyph.BOT -> R.drawable.widget_glyph_bot
            WidgetGlyph.BELL -> R.drawable.widget_glyph_bell
            WidgetGlyph.SPARKLES -> R.drawable.widget_glyph_sparkles
            WidgetGlyph.MESSAGE -> R.drawable.widget_glyph_message
            WidgetGlyph.CLOCK -> R.drawable.widget_glyph_clock
            WidgetGlyph.GRID -> R.drawable.widget_glyph_grid
            WidgetGlyph.CHART -> R.drawable.widget_glyph_chart
            WidgetGlyph.STAR -> R.drawable.widget_glyph_star
            WidgetGlyph.ALERT -> R.drawable.widget_glyph_alert
            WidgetGlyph.CHECKS -> R.drawable.widget_glyph_checks
            WidgetGlyph.SHIELD -> R.drawable.widget_glyph_shield
            WidgetGlyph.LOCK -> R.drawable.widget_glyph_lock
            WidgetGlyph.ZAP -> R.drawable.widget_glyph_zap
            WidgetGlyph.PEN -> R.drawable.widget_glyph_pen
            WidgetGlyph.MIC -> R.drawable.widget_glyph_mic
            WidgetGlyph.ARROW -> R.drawable.widget_glyph_arrow
        }
    }
}
