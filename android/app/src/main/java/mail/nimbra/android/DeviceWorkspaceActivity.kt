package mail.nimbra.android

import android.app.Activity
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.WindowInsets
import android.view.WindowManager
import android.webkit.WebView
import android.widget.FrameLayout
import android.widget.TextView
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.roundToInt

class DeviceWorkspaceActivity : Activity() {
    private val controller get() = (application as MailApplication).workspace
    private lateinit var root: FrameLayout
    private val providerSelection = AtomicReference<String?>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        rememberProvider(intent)
        window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
        setTitle(R.string.device_workspace_title)
        root = FrameLayout(this)
        setContentView(root)
        applyWindowInsets()
        report(getString(R.string.device_workspace_opening))
        controller.open(this)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        rememberProvider(intent)
        providerSelection.get()?.let { intent.putExtra(PROVIDER, it) }
        setIntent(intent)
        controller.notifyProviderReturn(this)
    }

    override fun onResume() {
        super.onResume()
        controller.notifyProviderReturn(this)
    }

    private fun rememberProvider(intent: Intent) {
        val provider = intent.getStringExtra(PROVIDER)
        if (provider == "google" || provider == "microsoft") providerSelection.set(provider)
    }

    internal fun takeProviderIntent(): String? {
        val provider = providerSelection.getAndSet(null) ?: return null
        runOnUiThread {
            if (providerSelection.get() == null) intent.removeExtra(PROVIDER)
        }
        return provider
    }

    @Suppress("DEPRECATION")
    private fun applyWindowInsets() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (Build.VERSION.SDK_INT < 35) window.setDecorFitsSystemWindows(false)
            root.setOnApplyWindowInsetsListener { view, insets ->
                val edges = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                val keyboard = insets.getInsets(WindowInsets.Type.ime())
                view.setPadding(edges.left, edges.top, edges.right, maxOf(edges.bottom, keyboard.bottom))
                insets
            }
        }
    }

    internal fun report(message: String) {
        root.removeAllViews()
        root.addView(TextView(this).apply {
            text = message
            val inset = (20 * resources.displayMetrics.density).roundToInt()
            setPadding(inset, inset, inset, inset)
        })
    }

    internal fun showPage(page: WebView) {
        root.removeAllViews()
        root.addView(page, FrameLayout.LayoutParams(-1, -1))
    }

    override fun onDestroy() {
        controller.close(this)
        super.onDestroy()
    }

    internal companion object {
        const val PROVIDER = "mail.nimbra.android.provider"
    }
}
