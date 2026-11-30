package com.flow_like.app

import android.content.Context
import com.google.android.play.core.splitcompat.SplitCompatApplication

class FlowLikeApplication : SplitCompatApplication() {
    override fun onCreate() {
        super.onCreate()
        application = this
    }

    companion object {
        @Volatile private var application: FlowLikeApplication? = null

        @JvmStatic fun context(): Context = NativeRuntimeInstaller.freshContext(
            checkNotNull(application) { "Flow-Like has not finished starting." }
        )
    }
}
