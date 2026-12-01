package mail.nimbra.android

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/** Receives only a scoped browser completion. The visible portal completes the exchange. */
class ProviderCallbackActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val completion = intent.takeIf { it.action == Intent.ACTION_VIEW }?.data?.let { ProviderReturn.parse(it) }
        if (completion == null) {
            finish()
            return
        }
        val app = application as MailApplication
        app.worker.execute {
            val accepted = runCatching { app.providerReturn.accept(completion) }.getOrDefault(false)
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                if (accepted) {
                    startActivity(Intent(this, DeviceWorkspaceActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP))
                }
                finish()
            }
        }
    }
}
