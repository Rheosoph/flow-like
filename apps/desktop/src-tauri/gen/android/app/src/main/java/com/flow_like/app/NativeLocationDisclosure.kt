package com.flow_like.app

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.graphics.Paint
import android.net.Uri
import android.widget.LinearLayout

/** Pure-Kotlin copy for Android's prominent location disclosure dialogs. */
internal object NativeLocationDisclosureCopy {
    const val PRIVACY_POLICY_URL = "https://flow-like.com/privacy-policy"

    data class Content(
        val title: String,
        val lead: String,
        val bullets: List<String>,
        val settingsHint: String?,
        val positiveLabel: String,
        val negativeLabel: String,
    )

    fun content(background: Boolean, opensSettings: Boolean): Content {
        if (background) {
            return Content(
                title = "Allow background location access",
                lead = "Flow-Like collects location data to enable Location Events and bot place reminders, even when the app is closed or not in use.",
                bullets = listOf(
                    "Monitors arrival and departure for the regions and bot place reminders you enable, including after a device restart.",
                    "For remote Events and bots, sends the region center, radius, enter or exit transition, and timestamp to your hub. Raw GPS tracks are not uploaded.",
                    "Never used for advertising or included in diagnostics. You can disable Events or revoke location access anytime in Android settings.",
                ),
                settingsHint = if (opensSettings) {
                    "In Android settings, open Permissions, tap Location, and choose Allow all the time."
                } else {
                    null
                },
                positiveLabel = if (opensSettings) "Open Android settings" else "Continue",
                negativeLabel = "Not now",
            )
        }
        return Content(
            title = "Allow location access",
            lead = "Flow-Like accesses your location only when you use location features such as a workflow location node, locating yourself on a map, or sharing location in a bot chat.",
            bullets = listOf(
                "Reads your current coordinates and accuracy only when requested.",
                "Stays on your device for local workflows, or is sent to your hub or bot when you run a cloud workflow or share in chat.",
                "Never used for advertising or included in diagnostics. You can revoke location access anytime in Android settings.",
            ),
            settingsHint = null,
            positiveLabel = "Continue",
            negativeLabel = "Not now",
        )
    }

    fun backgroundSettingsStep() = Content(
        title = "Enable background access in settings",
        lead = "To let Location Events and bot place reminders run while the app is closed or not in use, allow background location in Android settings.",
        bullets = listOf("Open Permissions, tap Location, and select Allow all the time."),
        settingsHint = null,
        positiveLabel = "Open Android settings",
        negativeLabel = "Not now",
    )
}

/** Flow-Like-styled prominent in-app disclosure shown before requesting Android location permissions. */
internal object NativeLocationDisclosure {
    fun show(
        activity: Activity,
        content: NativeLocationDisclosureCopy.Content,
        onAccept: () -> Unit,
        onDecline: () -> Unit,
    ): AlertDialog {
        check(!activity.isFinishing && !activity.isDestroyed) { "The location disclosure needs an activity that is still running." }
        val card = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            val pad = NativeUi.dp(activity, 14)
            setPadding(pad, pad, pad, pad)
            background = NativeUi.rounded(activity, R.color.setup_background, 12).apply {
                setStroke(NativeUi.dp(activity, 1), NativeUi.color(activity, R.color.setup_border))
            }
        }
        content.bullets.forEachIndexed { index, bullet ->
            val view = NativeUi.text(activity, "• $bullet", size = 14f, muted = true)
            if (index == 0) card.addView(view) else NativeUi.add(card, view, 8)
        }
        content.settingsHint?.let { hint ->
            NativeUi.add(card, NativeUi.text(activity, hint, size = 14f, emphasized = true), 12)
        }
        val policyLink = NativeUi.text(activity, "Read our Privacy Policy", size = 14f, emphasized = true).apply {
            setTextColor(NativeUi.color(activity, R.color.setup_accent))
            paintFlags = paintFlags or Paint.UNDERLINE_TEXT_FLAG
            setOnClickListener {
                try {
                    activity.startActivity(
                        Intent(Intent.ACTION_VIEW, Uri.parse(NativeLocationDisclosureCopy.PRIVACY_POLICY_URL)),
                    )
                } catch (_: Exception) {
                }
            }
        }
        NativeUi.add(card, policyLink, 12)

        var settled = false
        val accept = {
            if (!settled) {
                settled = true
                onAccept()
            }
        }
        val decline = {
            if (!settled) {
                settled = true
                onDecline()
            }
        }
        return NativeUi.dialog(activity)
            .setTitle(content.title)
            .setMessage(content.lead)
            .setView(card)
            .setCanceledOnTouchOutside(false)
            .setPositiveButton(content.positiveLabel) { _, _ -> accept() }
            .setNegativeButton(content.negativeLabel) { _, _ -> decline() }
            .setOnCancelListener { decline() }
            .show()
    }
}
