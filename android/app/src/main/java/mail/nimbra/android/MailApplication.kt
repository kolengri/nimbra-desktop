package mail.nimbra.android

import android.app.Application
import java.io.File
import java.util.concurrent.Executors
import uniffi.nimbra_ffi.Engine
import uniffi.nimbra_ffi.EngineConfig

internal class MailApplication : Application() {
    val worker = Executors.newSingleThreadExecutor()
    val secretStore by lazy { AndroidSecretStore(File(noBackupFilesDir, "secrets")) }
    val workspace by lazy { DeviceWorkspaceController(this) }
    val broker by lazy { AndroidMailBroker(this) }
    val providerReturn by lazy { ProviderReturn(secretStore, workspaceAuthService, worker) }

    val engine: Engine by lazy {
        Engine(
            EngineConfig(googleClientId = null, googleClientSecret = null, microsoftClientId = null, push = false),
            File(noBackupFilesDir, "mail").absolutePath,
            File(cacheDir, "mail").absolutePath,
            secretStore,
        )
    }

    fun flush() {
        worker.execute { runCatching { engine.flush() } }
    }
}
