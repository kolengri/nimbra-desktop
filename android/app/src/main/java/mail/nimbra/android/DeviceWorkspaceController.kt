package mail.nimbra.android

import android.os.Handler
import android.os.Looper
import android.os.SystemClock

/** Owns the sole portal page and its Auth client across native and workspace screens. */
internal class DeviceWorkspaceController(private val app: MailApplication) {
    private val handler = Handler(Looper.getMainLooper())
    private var page: DeviceWorkspacePage? = null
    private var workspace: DeviceWorkspaceActivity? = null
    private var mailbox: MainActivity? = null
    private var checkingSession = false
    private var lastAttempt: Long? = null
    private val tick = object : Runnable {
        override fun run() {
            attemptBackground()
            if (mailbox != null) handler.postDelayed(this, INTERVAL_MS)
        }
    }

    fun mailVisible(activity: MainActivity) {
        mailbox = activity
        handler.removeCallbacks(tick)
        handler.post(tick)
    }

    fun mailHidden(activity: MainActivity) {
        if (mailbox !== activity) return
        mailbox = null
        handler.removeCallbacks(tick)
    }

    fun open(activity: DeviceWorkspaceActivity) {
        workspace = activity
        if (page == null) create(activity)
    }

    fun close(activity: DeviceWorkspaceActivity) {
        if (workspace !== activity) return
        workspace = null
        page?.detach(activity)
    }

    fun notifyProviderReturn(activity: DeviceWorkspaceActivity) {
        page?.notifyProviderReturn(activity)
    }

    fun localPreferenceChanged() {
        lastAttempt = null
        attemptBackground()
    }

    private fun attemptBackground() {
        if (mailbox == null || workspace != null || page != null || checkingSession ||
            BuildConfig.NIMBRA_SUPABASE_URL.isEmpty()
        ) return
        val now = SystemClock.elapsedRealtime()
        if (lastAttempt?.let { now - it < INTERVAL_MS } == true) return
        lastAttempt = now
        checkingSession = true
        app.worker.execute {
            val signedIn = runCatching {
                val recorded = app.secretStore.get(workspaceAuthService, WORKSPACE_SESSION)
                recorded.isNotEmpty().also { recorded.fill(0) }
            }.getOrDefault(false)
            handler.post {
                checkingSession = false
                if (signedIn && mailbox != null && page == null && workspace == null) create(null)
            }
        }
    }

    private fun create(activity: DeviceWorkspaceActivity?) {
        val html = try {
            app.assets.open("index.html").bufferedReader().use { it.readText() }
        } catch (_: java.io.IOException) {
            activity?.report("The device workspace is missing from this build.")
            return
        }
        val opened = DeviceWorkspacePage(app, activity, onFinished = ::finished)
        page = opened
        opened.load(html)
    }

    private fun finished(source: DeviceWorkspacePage, reconciled: Boolean, reopen: Boolean) {
        if (page !== source) return
        source.destroy()
        page = null
        // The retiring page drains its native operations before returning the lease.
        if (reopen) workspace?.let(::create)
        if (reconciled) mailbox?.workspaceReconciled()
        if (lastAttempt == null) attemptBackground()
    }

    companion object {
        private const val INTERVAL_MS = 5 * 60 * 1000L
    }
}

internal const val WORKSPACE_SESSION = "nimbra-auth"
internal val workspaceAuthService get() = "nimbra-device-workspace-" + BuildConfig.NIMBRA_SUPABASE_URL
