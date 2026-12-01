package mail.nimbra.android

import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.MutableContextWrapper
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsIntent
import java.security.MessageDigest
import org.json.JSONArray
import org.json.JSONObject
import uniffi.device_sync.SyncException
import uniffi.nimbra_ffi.SecretException

internal class DeviceWorkspacePage(
    private val app: MailApplication,
    activity: DeviceWorkspaceActivity?,
    private val onFinished: (DeviceWorkspacePage, Boolean, Boolean) -> Unit,
) {
    private val handler = Handler(Looper.getMainLooper())
    @Volatile private var host = activity
    private val initialBackground = activity == null
    @Volatile private var background = initialBackground
    @Volatile private var retired = false
    private var reconciled = false
    private val context = MutableContextWrapper(activity ?: app)
    private val view = WebView(context)

    @SuppressLint("SetJavaScriptEnabled") // The bridge is available only in the packaged CSP-pinned portal.
    fun load(html: String) {
        view.settings.apply {
            javaScriptEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            javaScriptCanOpenWindowsAutomatically = false
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(view, false)
        view.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true

            override fun onPageFinished(view: WebView, url: String) {
                if (background && !initialBackground) requestRetirement()
            }

            override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
                if (request.isForMainFrame) failed()
            }

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                failed()
                return true
            }
        }
        view.addJavascriptInterface(Bridge(), "NimbraAndroid")
        host?.showPage(view)
        view.loadDataWithBaseURL(PORTAL_ORIGIN, if (initialBackground) hidePortal(html) else html, "text/html", "UTF-8", null)
    }

    fun detach(activity: DeviceWorkspaceActivity) {
        if (host !== activity) return
        host = null
        background = true
        detachView()
        context.baseContext = app
        requestRetirement()
    }

    fun notifyProviderReturn(activity: DeviceWorkspaceActivity) {
        if (host === activity && !retired) {
            view.evaluateJavascript("window.dispatchEvent(new Event('nimbraProviderReturn'))", null)
        }
    }

    private fun requestRetirement() {
        if (retired) return
        if (BuildConfig.NIMBRA_SUPABASE_URL.isEmpty()) {
            retired = true
            app.worker.execute { handler.post { onFinished(this, reconciled, true) } }
        } else {
            view.evaluateJavascript("window.nimbraSetBackground?.(true)", null)
        }
    }

    fun destroy() {
        retired = true
        detachView()
        view.removeJavascriptInterface("NimbraAndroid")
        view.destroy()
    }

    private fun detachView() {
        (view.parent as? ViewGroup)?.removeView(view)
    }

    private fun failed() {
        if (retired) return
        val reopen = host == null
        host?.report("The device workspace could not open.")
        retired = true
        // A renderer exit is terminal. Wait for any submitted native work before releasing it.
        app.worker.execute { handler.post { onFinished(this, reconciled, reopen) } }
    }

    private inner class Bridge {
        @JavascriptInterface
        fun postMessage(body: String) {
            if (retired || body.length > 65536) return
            val request = runCatching { JSONObject(body) }.getOrNull() ?: return
            val id = request.optInt("id", -1)
            if (id <= 0) return
            val hidden = background
            app.worker.execute {
                if (retired) return@execute
                try {
                    when (request.getString("method")) {
                        "backgroundDone" -> {
                            require(background)
                            retired = true
                            handler.post { onFinished(this@DeviceWorkspacePage, reconciled, true) }
                        }
                        "openProvider" -> {
                            require(!hidden)
                            openProvider(id, request.getString("url"))
                        }
                        else -> reply(id, true, dispatch(request, hidden))
                    }
                } catch (_: SyncException.CredentialRejected) {
                    reply(id, false, "Could not verify the app password with both mail servers. Check the password and connection, then try again.")
                } catch (_: Exception) {
                    reply(id, false, "The request could not be completed. Check your connection and account settings.")
                }
            }
        }
    }

    private fun dispatch(request: JSONObject, hidden: Boolean): Any {
        val method = request.getString("method")
        if (hidden) require(method in STORAGE_METHODS || method in HIDDEN_WORK)
        return when (method) {
            in STORAGE_METHODS -> authStorage(method, request, hidden)
            "listAccounts" -> JSONArray().apply {
                for (account in app.engine.accounts()) {
                    if (app.engine.androidSyncImapServers(account.id) == null) continue
                    put(JSONObject().put("id", account.id).put("email", account.email))
                }
            }
            "beginProviderReturn" -> app.providerReturn.begin(request.getString("resource"), request.getString("provider"))
            "takeProviderReturn" -> app.providerReturn.take()
            "takeProviderIntent" -> host?.takeProviderIntent() ?: JSONObject.NULL
            "sync" -> {
                if (hidden) require(request.getString("action") == "sync")
                synchronizeDevice(app, request).also { reconciled = true }
            }
            "mailSession" -> {
                app.broker.applySession(request)
                reconciled = true
                JSONObject.NULL
            }
            else -> throw IllegalArgumentException()
        }
    }

    private fun authStorage(method: String, request: JSONObject, hidden: Boolean): Any {
        val key = request.getString("key")
        require(key in AUTH_KEYS)
        if (key == ProviderReturn.PORTAL_PENDING) {
            require(!hidden)
            return when (method) {
                "storageGet" -> app.providerReturn.readPortalProof()
                "storageSet" -> app.providerReturn.storePortalProof(request.getString("value")).let { JSONObject.NULL }
                else -> app.providerReturn.clearPortalProof().let { JSONObject.NULL }
            }
        }
        return when (method) {
            "storageGet" -> try {
                val value = app.secretStore.get(workspaceAuthService, key)
                value.toString(Charsets.UTF_8).also { value.fill(0) }
            } catch (_: SecretException.NotFound) {
                JSONObject.NULL
            }
            "storageSet" -> {
                val value = request.getString("value")
                if (key == WORKSPACE_SESSION) {
                    app.providerReturn.beforeSessionChange(JSONObject(value).optJSONObject("user")?.optString("id"))
                }
                app.secretStore.set(workspaceAuthService, key, value.toByteArray(Charsets.UTF_8))
                JSONObject.NULL
            }
            else -> {
                if (key == WORKSPACE_SESSION) app.providerReturn.beforeSessionChange(null)
                try {
                    app.secretStore.delete(workspaceAuthService, key)
                } catch (_: SecretException.NotFound) {
                    // A replay of sign-out already removed it.
                }
                if (key == WORKSPACE_SESSION) {
                    app.broker.disconnect()
                    reconciled = true
                }
                JSONObject.NULL
            }
        }
    }

    private fun openProvider(id: Int, rawUrl: String) {
        val url = Uri.parse(rawUrl)
        require(url.scheme == "https" && url.userInfo == null && url.port == -1 && url.host in PROVIDERS)
        app.providerReturn.bindBrowserAttempt(url)
        handler.post {
            try {
                val activity = checkNotNull(host)
                val browserIntent = Intent(Intent.ACTION_VIEW, url).addCategory(Intent.CATEGORY_BROWSABLE)
                val browsers = activity.packageManager.queryIntentActivities(browserIntent, 0).map { it.activityInfo.packageName }
                val browser = CustomTabsClient.getPackageName(activity, browsers)
                if (browser == null) {
                    activity.startActivity(browserIntent)
                } else {
                    val tab = CustomTabsIntent.Builder().setShowTitle(true).build()
                    tab.intent.setPackage(browser)
                    try {
                        tab.launchUrl(activity, url)
                    } catch (_: ActivityNotFoundException) {
                        activity.startActivity(browserIntent)
                    }
                }
                reply(id, true, JSONObject.NULL)
            } catch (_: ActivityNotFoundException) {
                reply(id, false, "A browser is needed to continue provider sign-in.")
            } catch (_: Exception) {
                reply(id, false, "The browser sign-in page could not open.")
            }
        }
    }

    private fun reply(id: Int, ok: Boolean, value: Any) {
        val args = JSONArray().put(id).put(ok).put(value)
        handler.post { if (!retired) view.evaluateJavascript("window.nimbraReply(...$args)", null) }
    }

    private fun hidePortal(html: String): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(BACKGROUND_SCRIPT.toByteArray(Charsets.UTF_8))
        val hash = Base64.encodeToString(digest, Base64.NO_WRAP)
        return html.replaceFirst("script-src ", "script-src 'sha256-$hash' ")
            .replaceFirst("</head>", "<script>$BACKGROUND_SCRIPT</script></head>")
    }

    companion object {
        private const val PORTAL_ORIGIN = "https://nimbra-device.invalid/"
        private const val BACKGROUND_SCRIPT = "window.nimbraBackground=true;"
        private val STORAGE_METHODS = setOf("storageGet", "storageSet", "storageRemove")
        private val HIDDEN_WORK = setOf("sync", "mailSession")
        private val AUTH_KEYS = setOf(WORKSPACE_SESSION, "nimbra-auth-user", "nimbra-auth-code-verifier", ProviderReturn.PORTAL_PENDING)
        private val PROVIDERS = setOf("accounts.google.com", "login.microsoftonline.com")
    }
}
