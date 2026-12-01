package mail.nimbra.android

import android.app.Activity
import android.content.Intent

internal object SharedAccountEntry {
    fun open(activity: Activity, provider: String? = null) {
        val intent = Intent(activity, DeviceWorkspaceActivity::class.java)
        if (provider != null) intent.putExtra(DeviceWorkspaceActivity.PROVIDER, provider)
        activity.startActivity(intent)
    }
}
