package com.flow_like.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest

/** App icons for widgets: PNGs of apps in the current account's catalog, dropped when the account changes. */
internal object NativeAppIcons {
    private const val DIRECTORY = "native-app-icons"
    private const val MAX_ICONS = 128
    private const val MAX_IMAGE_BYTES = 32_768
    private val PNG_SIGNATURE = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    private val lock = Any()

    private fun directory(context: Context) = File(context.noBackupFilesDir, DIRECTORY)
    private fun manifest(context: Context) = File(directory(context), "manifest.json")
    private fun name(appId: String) = MessageDigest.getInstance("SHA-256").digest(appId.toByteArray())
        .joinToString("") { "%02x".format(it) } + ".png"

    private fun scope(context: Context): String? = try {
        JSONObject(manifest(context).readText()).optString("scope").takeIf { it.isNotEmpty() }
    } catch (_: Exception) { null }

    /** Accepts `{scope, icons: [{appId, data: base64 PNG | null}]}` for the published catalog only. */
    fun publish(context: Context, publication: JSONObject) {
        val snapshot = BotNativeStore(context).snapshot() ?: error("The native catalog expired")
        val scope = publication.getString("scope")
        require(scope.isNotEmpty() && scope == snapshot.optString("scope")) { "App icons belong to another account" }
        val icons = publication.getJSONArray("icons")
        require(icons.length() <= MAX_ICONS) { "Too many app icons" }
        val allowed = NativeSurfacePolicy.array(snapshot.optJSONArray("apps")).map { it.optString("id") }
            .filter { it.isNotEmpty() && it.length <= 512 }.take(MAX_ICONS).toSet()
        synchronized(lock) {
            val folder = directory(context)
            if (scope(context) != scope) folder.deleteRecursively()
            folder.mkdirs()
            for (index in 0 until icons.length()) {
                val icon = icons.optJSONObject(index) ?: continue
                val appId = icon.optString("appId")
                if (appId !in allowed) continue
                val target = File(folder, name(appId))
                val data = if (icon.isNull("data")) null else icon.optString("data")
                if (data.isNullOrEmpty()) { target.delete(); continue }
                val bytes = try { Base64.decode(data, Base64.DEFAULT) } catch (_: IllegalArgumentException) { continue }
                if (bytes.size > MAX_IMAGE_BYTES || bytes.size < PNG_SIGNATURE.size ||
                    !bytes.copyOfRange(0, PNG_SIGNATURE.size).contentEquals(PNG_SIGNATURE)) continue
                val staged = File(folder, target.name + ".tmp")
                staged.writeBytes(bytes)
                if (!staged.renameTo(target)) staged.delete()
            }
            val keep = allowed.map(::name).toSet() + "manifest.json"
            folder.listFiles().orEmpty().filter { it.isFile && it.name !in keep }.forEach { it.delete() }
            manifest(context).writeText(JSONObject().put("scope", scope).toString())
        }
    }

    fun bitmap(context: Context, scope: String, appId: String): Bitmap? = synchronized(lock) {
        if (scope.isEmpty() || scope(context) != scope) return@synchronized null
        val file = File(directory(context), name(appId))
        if (!file.isFile || file.length() > MAX_IMAGE_BYTES) return@synchronized null
        try {
            val bytes = file.readBytes()
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
            if (bounds.outWidth !in 1..1024 || bounds.outHeight !in 1..1024) null
            else BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
        } catch (_: Exception) { null }
    }

    fun clear(context: Context) = synchronized(lock) { directory(context).deleteRecursively() }
}
