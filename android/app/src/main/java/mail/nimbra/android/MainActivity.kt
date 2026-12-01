package mail.nimbra.android

import android.annotation.TargetApi
import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.Html
import android.text.InputType
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.inputmethod.InputMethodManager
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import java.text.DateFormat
import java.util.Date
import org.json.JSONObject
import uniffi.nimbra_ffi.Account
import uniffi.nimbra_ffi.AccountKind
import uniffi.nimbra_ffi.ActionOutcome
import uniffi.nimbra_ffi.AnswerKind
import uniffi.nimbra_ffi.Engine
import uniffi.nimbra_ffi.MailThread
import uniffi.nimbra_ffi.Mailbox
import uniffi.nimbra_ffi.NimbraException
import uniffi.nimbra_ffi.OutgoingMessage
import uniffi.nimbra_ffi.OutgoingSend
import uniffi.nimbra_ffi.ReplyRef
import uniffi.nimbra_ffi.SendOutcome
import uniffi.nimbra_ffi.ThreadAction
import uniffi.nimbra_ffi.ThreadRow

internal class MainActivity : Activity() {
    private val app get() = application as MailApplication
    private val views by lazy { MailActivityViews(this) }
    private val date = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT)
    private val handler = Handler(Looper.getMainLooper())
    private var accounts = emptyList<Account>()
    private var pendingMenuAction: (() -> Unit)? = null
    private var active: Account? = null
    private var folder = INBOX
    private var folders = DEFAULT_FOLDERS
    private var rows = emptyList<ThreadRow>()
    private var nextPage: String? = null
    private var loaded = false
    private var busy = false
    private var reloadAfterWorkspace = false
    private var workspaceUpdate = false
    private var resumed = false
    private var readerThread: String? = null
    private var presentation = Presentation()
    private var unregisterBack: (() -> Unit)? = null
    private var back: (() -> Unit)? = null
        set(value) {
            field = value
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                if (value == null) {
                    unregisterBack?.invoke()
                    unregisterBack = null
                } else if (unregisterBack == null) {
                    unregisterBack = registerBackCallback()
                }
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(views.root)
        applyWindowInsets()
        views.screen("Nimbra", null)
        reloadAccounts()
    }

    @Suppress("DEPRECATION")
    private fun applyWindowInsets() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (Build.VERSION.SDK_INT < 35) window.setDecorFitsSystemWindows(false)
            views.root.setOnApplyWindowInsetsListener { view, insets ->
                val edges = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                val keyboard = insets.getInsets(WindowInsets.Type.ime())
                view.setPadding(edges.left, edges.top, edges.right, maxOf(edges.bottom, keyboard.bottom))
                insets
            }
        }
    }

    override fun onStop() {
        super.onStop()
        app.flush()
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        app.workspace.mailVisible(this)
        if (reloadAfterWorkspace) {
            reloadAfterWorkspace = false
            workspaceReconciled()
        }
    }

    override fun onPause() {
        resumed = false
        app.workspace.mailHidden(this)
        super.onPause()
    }

    internal fun workspaceReconciled() {
        workspaceUpdate = true
        applyWorkspaceIfIdle()
    }

    private fun applyWorkspaceIfIdle() {
        if (!workspaceUpdate || !resumed || busy || back != null) return
        workspaceUpdate = false
        submit("Updating workspace…", { accounts() to Presentation.read(androidSyncSettings()) }, { (found, preferences) ->
            if (accounts == found && presentation == preferences) return@submit
            accounts = found
            presentation = preferences
            updateAppearance()
            val retained = found.firstOrNull { it.id == active?.id }
            val next = retained ?: found.firstOrNull { it.isDefault } ?: found.firstOrNull()
            if (next == null) {
                active = null
                welcome()
            } else if (retained == null) {
                selectAccount(next)
            } else {
                active = retained
                renderMailbox()
            }
        })
    }

    @Deprecated("Handles Back for the native screens.")
    @SuppressLint("GestureBackNavigation") // Android 13 and later use registerBackCallback.
    @Suppress("DEPRECATION")
    override fun onBackPressed() {
        if (busy) return
        back?.invoke() ?: super.onBackPressed()
    }

    @TargetApi(Build.VERSION_CODES.TIRAMISU)
    private fun registerBackCallback(): () -> Unit {
        val dispatcher = onBackInvokedDispatcher
        val callback = OnBackInvokedCallback { if (!busy) back?.invoke() }
        dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback)
        return { dispatcher.unregisterOnBackInvokedCallback(callback) }
    }

    private fun reloadAccounts(preferred: String? = null) {
        submit("Opening Nimbra…", { accounts() to Presentation.read(androidSyncSettings()) }, { (found, preferences) ->
            presentation = preferences
            updateAppearance()
            accounts = found
            val account = found.firstOrNull { it.id == preferred }
                ?: found.firstOrNull { it.isDefault }
                ?: found.firstOrNull()
            if (account == null) {
                active = null
                welcome()
            } else {
                selectAccount(account)
            }
        })
    }

    private fun updateAppearance() {
        val dark = when (presentation.theme) {
            "dark" -> true
            "light" -> false
            else -> resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        }
        views.applyTheme(dark)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val flags = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
            window.insetsController?.setSystemBarsAppearance(if (dark) 0 else flags, flags)
        }
    }

    private fun welcome() {
        back = null
        val screen = views.screen("Nimbra", null, "Menu" to ::showMenu)
        val content = views.scrolling(screen)
        content.addView(views.text("Add a mailbox", 22, bold = true))
        content.addView(views.text("Choose your email provider.", 16))
        content.addView(views.button("Google") { openWorkspace("google") })
        content.addView(views.button("Outlook") { openWorkspace("microsoft") })
        content.addView(views.button("Add IMAP account", ::showSetup))
        if (workspaceUpdate) handler.post(::applyWorkspaceIfIdle)
    }

    private fun showSetup() {
        val leave = { if (active == null) welcome() else renderMailbox() }
        back = leave
        val screen = views.screen("Add mailbox", null, "Back" to leave)
        val content = views.scrolling(screen)
        val form = ImapAccountForm(views, content)
        content.addView(views.button("Connect") {
            val credentials = try {
                form.credentials()
            } catch (error: IllegalArgumentException) {
                views.report(error.message)
                return@button
            }
            val (email, servers, password) = credentials
            hideKeyboard()
            form.password.text.clear()
            submit("Checking both mail servers…", {
                addImapAccount(email, servers, password).also { androidSyncFlushSettings() }
            }, { account -> reloadAccounts(account.id) }, ::reportSignInFailure)
        })
    }

    private fun showMenu() {
        val options = mutableListOf<Pair<String, () -> Unit>>()
        if (accounts.size > 1) options.add("Switch mailbox account" to ::chooseAccount)
        options.add("Add mailbox" to ::chooseProvider)
        options.add("Appearance" to ::chooseAppearance)
        active?.let { account ->
            if (account.kind == AccountKind.IMAP) {
                options.add("Update mailbox password" to { updatePassword(account) })
                options.add("Remove mailbox from this device" to { removeAccount(account) })
            }
        }
        options.add("Account and calendars" to { openWorkspace() })
        AlertDialog.Builder(views.context).setTitle("Nimbra")
            .setItems(options.map { it.first }.toTypedArray()) { _, i -> options[i].second() }
            .show()
    }

    private fun chooseProvider() {
        val options = listOf("Google" to { openWorkspace("google") },
            "Outlook" to { openWorkspace("microsoft") }, "IMAP" to ::showSetup)
        AlertDialog.Builder(views.context).setTitle("Add mailbox")
            .setItems(options.map { it.first }.toTypedArray()) { _, index -> options[index].second() }
            .show()
    }

    private fun openWorkspace(provider: String? = null) {
        reloadAfterWorkspace = true
        SharedAccountEntry.open(this, provider)
    }

    private fun chooseAccount() {
        mailboxPicker(views.context, accounts) { id ->
            whenIdle {
                submit("Switching account…", {
                    accounts().firstOrNull { it.id == id }?.also { setDefaultAccount(it.id) }
                }, { current ->
                    if (current == null) reloadAccounts(active?.id) else selectAccount(current)
                })
            }
        }.show()
    }

    private fun chooseAppearance() {
        val choices = listOf("system" to "System", "light" to "Light", "dark" to "Dark")
        val selected = choices.indexOfFirst { it.first == presentation.theme }
        AlertDialog.Builder(views.context).setTitle("Appearance")
            .setSingleChoiceItems(choices.map { it.second }.toTypedArray(), selected) { dialog, index ->
                dialog.dismiss()
                whenIdle { setAppearance(choices[index].first) }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun setAppearance(theme: String) {
        submit("Saving appearance…", {
            val before = JSONObject(androidSyncSettings()).getString("theme")
            if (before != theme) {
                val expected = JSONObject().put("theme", before).toString()
                val next = JSONObject().put("theme", theme).toString()
                check(androidSyncApplySettings(expected, next))
            }
            Presentation.read(androidSyncSettings()) to (before != theme)
        }, { (current, changed) ->
            presentation = current
            updateAppearance()
            if (active == null) welcome() else renderMailbox()
            if (changed) app.workspace.localPreferenceChanged()
        })
    }

    private fun whenIdle(action: () -> Unit) {
        if (busy) pendingMenuAction = action else action()
    }

    private fun selectAccount(account: Account) {
        active = account
        folders = DEFAULT_FOLDERS
        openFolder(INBOX)
    }

    private fun updatePassword(account: Account) {
        val content = views.column().apply { setPadding(views.dp(24), 0, views.dp(24), 0) }
        val password = views.field(content, "Password or app password", ImapAccountForm.PASSWORD_INPUT)
        val dialog = AlertDialog.Builder(views.context).setTitle("Update mailbox password")
            .setView(content).setNegativeButton("Cancel", null).setPositiveButton("Connect", null).create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val secret = password.text.toString()
                if (secret.isEmpty()) {
                    password.error = "Enter a password or app password."
                    return@setOnClickListener
                }
                password.text.clear()
                dialog.dismiss()
                submit("Checking both mail servers…", {
                    updateImapPassword(account.id, secret)
                }, { refreshMailbox() }, ::reportSignInFailure)
            }
        }
        dialog.setOnDismissListener { password.text.clear() }
        dialog.show()
    }

    private fun removeAccount(account: Account) {
        AlertDialog.Builder(views.context).setTitle("Remove ${account.email}?")
            .setMessage("This removes the saved sign-in and downloaded mail from this device.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Remove") { _, _ ->
                whenIdle {
                    submit("Removing mailbox…", { RemovedMailboxes(app.secretStore).remove(this, account.id) }, { reloadAccounts() })
                }
            }.show()
    }

    private fun openFolder(selected: Folder) {
        val account = active ?: return
        folder = selected
        rows = emptyList()
        nextPage = null
        loaded = false
        renderMailbox()
        submit("Opening ${selected.title}…", {
            cachedThreads(account.id, selected.mailbox) to mailboxes(account.id).mapNotNull { entry ->
                Folder.of(entry.mailbox, entry.name)
            }
        }, { (cached, available) ->
            folders = available.ifEmpty { DEFAULT_FOLDERS }
            rows = cached
            renderMailbox()
            refreshMailbox()
        })
    }

    private fun chooseFolder() {
        val choices = folders
        AlertDialog.Builder(views.context).setTitle("Folders")
            .setItems(choices.map { it.title }.toTypedArray()) { _, i -> openFolder(choices[i]) }
            .show()
    }

    private fun refreshMailbox() {
        val account = active ?: return
        val mailbox = folder.mailbox
        submit("Refreshing ${folder.title}…", {
            val changes = catchUp(account.id)
            val page = refreshMailbox(account.id, mailbox)
            val available = mailboxes(account.id).mapNotNull { Folder.of(it.mailbox, it.name) }
            Triple(page, available, changes.done)
        }, { (page, available, caughtUp) ->
            rows = page.threads
            nextPage = page.nextPage
            loaded = true
            folders = available.ifEmpty { DEFAULT_FOLDERS }
            renderMailbox()
            if (!caughtUp) views.report("Some mailbox changes are still waiting to sync.")
        })
    }

    private fun loadMore() {
        val account = active ?: return
        val page = nextPage ?: return
        val mailbox = folder.mailbox
        submit("Loading more mail…", { loadMore(account.id, mailbox, page) }, { next ->
            rows = (rows + next.threads).distinctBy { it.id }
            nextPage = next.nextPage
            renderMailbox()
        })
    }

    private fun renderMailbox() {
        val account = active ?: return
        readerThread = null
        back = null
        val screen = views.screen(folder.title, account.email, "Menu" to ::showMenu)
        views.bar(screen, "Folders" to ::chooseFolder, "Refresh" to ::refreshMailbox, "Compose" to ::newMessage)
        val content = views.scrolling(screen)
        if (rows.isEmpty() && loaded) content.addView(views.text("No messages in ${folder.title}.", 16))
        rows.forEach { row ->
            val details = listOfNotNull(
                date.format(Date(row.timestampMs)),
                "Unread".takeIf { row.unread },
                "Starred".takeIf { row.starred },
                "Attachment".takeIf { row.hasAttachments == true },
            ).joinToString(" · ")
            val headline = if (presentation.subjectOwnLine || row.snippet.isBlank()) subject(row.subject)
                else "${subject(row.subject)} · ${row.snippet}"
            val preview = row.snippet.takeIf { presentation.subjectOwnLine }.orEmpty()
            content.addView(views.cell(row.sender, headline, preview, details, row.unread) { read(row) })
        }
        if (nextPage != null) content.addView(views.button("Load more", ::loadMore))
        if (workspaceUpdate) handler.post(::applyWorkspaceIfIdle)
    }

    private fun read(row: ThreadRow) {
        val account = active ?: return
        submit("Opening message…", {
            cachedThread(account.id, row.id) ?: readThread(account.id, row.id)
        }, { thread ->
            showThread(row, thread)
            if (row.unread && presentation.markRead != "never") {
                val delay = if (presentation.markRead == "delay") 2000L else 0L
                handler.postDelayed({
                    if (!isDestroyed && !busy && active?.id == account.id && readerThread == row.id &&
                        rows.any { it.id == row.id && it.unread }
                    ) changeThread(row, thread, ThreadAction.MARK_READ)
                }, delay)
            }
        })
    }

    private fun showThread(row: ThreadRow, thread: MailThread) {
        val account = active ?: return
        readerThread = row.id
        back = ::renderMailbox
        val screen = views.screen(subject(row.subject), folder.title, "Back" to ::renderMailbox)
        views.bar(screen, "Reply" to {
            val dateText = date.format(Date(row.timestampMs))
            submit("Preparing reply…", {
                startAnswer(account.id, row.id, AnswerKind.REPLY, dateText)
            }, { draft ->
                compose(
                    to = draft.to.joinToString(", "),
                    subject = draft.subject,
                    body = signatureBody(draft.signature?.html) + draft.quoted?.let { "\n\n$it" }.orEmpty(),
                    reply = draft.reply,
                    returnTo = { showThread(row, thread) },
                )
            })
        }, "Actions" to { showThreadActions(row, thread) })
        val content = views.scrolling(screen)
        val messages = if (presentation.newestFirst) thread.messages.asReversed() else thread.messages
        messages.forEach { message ->
            content.addView(views.text(message.from.name.ifBlank { message.from.address }, 17, bold = true))
            content.addView(views.text(message.from.address, 14, color = views.muted))
            content.addView(views.text(date.format(Date(message.timestampMs)), 13, color = views.muted))
            val recipients = message.to.joinToString(", ") { it.address }
            if (recipients.isNotEmpty()) content.addView(views.text("To $recipients", 14))
            content.addView(views.text(message.text.ifBlank { "No text content." }, presentation.readerSize).apply {
                setPadding(0, views.dp(12), 0, views.dp(16))
                setTextIsSelectable(true)
            })
            message.attachments.forEach { attachment ->
                content.addView(views.text("Attachment · ${attachment.name}", 14, color = views.muted))
            }
        }
    }

    private fun showThreadActions(row: ThreadRow, thread: MailThread) {
        val read = if (row.unread) "Mark as read" to ThreadAction.MARK_READ else "Mark as unread" to ThreadAction.MARK_UNREAD
        val star = if (row.starred) "Remove star" to ThreadAction.UNSTAR else "Star" to ThreadAction.STAR
        val options = listOf(read, star)
        AlertDialog.Builder(views.context).setTitle("Message actions")
            .setItems(options.map { it.first }.toTypedArray()) { _, i ->
                changeThread(row, thread, options[i].second)
            }.show()
    }

    private fun changeThread(row: ThreadRow, thread: MailThread, action: ThreadAction) {
        val account = active ?: return
        submit("Updating message…", { apply(account.id, row.id, action) }, { result ->
            val current = rows.firstOrNull { it.id == row.id } ?: row
            val updated = when (action) {
                ThreadAction.MARK_READ -> current.copy(unread = false)
                ThreadAction.MARK_UNREAD -> current.copy(unread = true)
                ThreadAction.STAR -> current.copy(starred = true)
                ThreadAction.UNSTAR -> current.copy(starred = false)
                else -> current
            }
            rows = rows.map { if (it.id == row.id) updated else it }
            showThread(updated, thread)
            if (result == ActionOutcome.QUEUED) views.report("Change saved for the next refresh.")
        })
    }

    private fun newMessage() {
        val account = active ?: return
        submit("Opening composer…", { signatures(account.id).firstOrNull { it.isDefault }?.html }, {
            compose(body = signatureBody(it))
        })
    }

    private fun compose(
        to: String = "",
        subject: String = "",
        body: String = "",
        reply: ReplyRef? = null,
        returnTo: () -> Unit = ::renderMailbox,
    ) {
        val account = active ?: return
        readerThread = null
        val screen = views.screen(if (reply == null) "New message" else "Reply", account.email)
        val content = views.scrolling(screen)
        val toField = views.field(content, "To", ImapAccountForm.ADDRESS_INPUT, to)
        val subjectField = views.field(content, "Subject", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES, subject)
        val bodyField = views.field(content, "Message", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES, body, lines = 6)
        val cancel: () -> Unit = {
            if (toField.text.toString() == to && subjectField.text.toString() == subject && bodyField.text.toString() == body) {
                hideKeyboard()
                returnTo()
            } else {
                AlertDialog.Builder(views.context).setTitle("Discard this message?")
                    .setNegativeButton("Keep writing", null)
                    .setPositiveButton("Discard") { _, _ -> hideKeyboard(); returnTo() }
                    .show()
            }
        }
        back = cancel
        views.bar(screen, "Cancel" to cancel, "Send" to {
            val outgoing = OutgoingMessage(toField.text.toString(), "", "", subjectField.text.toString(), bodyField.text.toString(), null, emptyList(), emptyList(), reply)
            if (outgoing.to.isBlank() || (outgoing.subject.isBlank() && outgoing.body.isBlank())) {
                views.report("Enter a recipient and add a subject or message.")
            } else {
                AlertDialog.Builder(views.context).setTitle("Send this message?")
                    .setMessage("From ${account.email}\nTo ${outgoing.to}")
                    .setNegativeButton("Keep writing", null)
                    .setPositiveButton("Send") { _, _ ->
                        hideKeyboard()
                        send(account.id, outgoing, returnTo)
                    }.show()
            }
        })
    }

    private fun send(accountId: String, message: OutgoingMessage, returnTo: () -> Unit) {
        submit("Preparing to send…", { queueSend(accountId, message, null) }, { pending ->
            val delay = (pending.deliverAtMs() - System.currentTimeMillis()).coerceIn(0L, 60_000L)
            if (delay == 0L) deliver(pending, returnTo) else offerUndo(pending, delay, returnTo)
        })
    }

    private fun offerUndo(pending: OutgoingSend, delay: Long, returnTo: () -> Unit) {
        val dialog = AlertDialog.Builder(views.context).setTitle("Sending shortly")
            .setCancelable(false).setPositiveButton("Undo send", null).create()
        val delivery = Runnable {
            if (isDestroyed || isFinishing) {
                app.worker.execute { pending.use { it.undo() } }
            } else {
                dialog.dismiss()
                deliver(pending, returnTo)
            }
        }
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                handler.removeCallbacks(delivery)
                dialog.dismiss()
                submit("Taking back message…", { pending.use { it.undo() } }, { undone ->
                    views.report(if (undone) "Send undone." else "Check Sent before trying again.")
                })
            }
        }
        dialog.show()
        handler.postDelayed(delivery, delay)
    }

    private fun deliver(pending: OutgoingSend, returnTo: () -> Unit) {
        submit("Sending message…", {
            pending.use { send ->
                val result = send.deliver()
                val editable = when (result) {
                    SendOutcome.WaitingForConnection, SendOutcome.SignedOut, is SendOutcome.Refused -> send.undo()
                    else -> false
                }
                result to editable
            }.also { flush() }
        }, { (result, editable) ->
            val status = when (result) {
                SendOutcome.Sent -> "Message sent."
                SendOutcome.WaitingForConnection -> "Your mail server is offline. Try again when it is reachable."
                SendOutcome.SignedOut -> "Your mail server refused the sign-in. Update the mailbox password."
                is SendOutcome.Refused -> "The mail server refused the message."
                is SendOutcome.MaybeSent -> if (result.inDrafts) {
                    "Delivery is unconfirmed. A copy is in Drafts. Check Sent before trying again."
                } else {
                    "Delivery is unconfirmed. Check Sent before trying again."
                }
                SendOutcome.NotWaiting -> "Delivery is unconfirmed. Check Sent before trying again."
            }
            if (!editable) returnTo()
            views.report(status)
        })
    }

    private fun <T> submit(
        progress: String,
        action: Engine.() -> T,
        success: (T) -> Unit,
        failure: (Throwable) -> Unit = ::reportFailure,
    ) {
        if (busy) return
        busy = true
        views.report(progress, inProgress = true)
        app.worker.execute {
            val result = runCatching { app.engine.action() }
            runOnUiThread {
                if (!isDestroyed && !isFinishing) {
                    busy = false
                    views.report(null, inProgress = false)
                    result.fold(success, failure)
                    if (!busy) {
                        val next = pendingMenuAction
                        pendingMenuAction = null
                        next?.invoke()
                    }
                    applyWorkspaceIfIdle()
                }
            }
        }
    }

    private fun reportSignInFailure(error: Throwable) {
        val message = when (error) {
            is NimbraException.Failed -> "Could not connect securely to both mail servers. Check the server names, ports, and TLS settings."
            else -> userError(error)
        }
        views.report(message)
    }

    private fun reportFailure(error: Throwable) = views.report(userError(error))

    private fun userError(error: Throwable): String = when (error) {
        is NimbraException.SignedOut -> "The server refused the sign-in. Check the username and password."
        is NimbraException.NeedsAppPassword -> "This provider requires an app password."
        is NimbraException.Offline -> "Could not reach the mail server. Check your connection and try again."
        is NimbraException.NotFound -> "The item is no longer on the mail server."
        is NimbraException.Busy -> "The mail server is busy. Try again in a moment."
        is NimbraException.Keychain -> "Nimbra could not access its secure storage."
        is NimbraException.Invalid -> error.detail
        else -> "Nimbra could not complete this operation."
    }

    private fun hideKeyboard() {
        val focus = currentFocus ?: return
        (getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager)
            .hideSoftInputFromWindow(focus.windowToken, 0)
        focus.clearFocus()
    }

    private fun subject(value: String) = value.ifBlank { "(No subject)" }

    private fun signatureBody(html: String?): String {
        val text = html?.let { Html.fromHtml(it, Html.FROM_HTML_MODE_COMPACT).toString().replace("\uFFFC", "").trim() }
        return text?.takeIf { it.isNotBlank() }?.let { "\n\n$it" }.orEmpty()
    }

    private data class Presentation(
        val theme: String = "system",
        val newestFirst: Boolean = true,
        val subjectOwnLine: Boolean = true,
        val markRead: String = "never",
        val readerSize: Int = 16,
    ) {
        companion object {
            fun read(json: String): Presentation {
                val settings = JSONObject(json)
                val readerSize = when (settings.getString("reader_text")) {
                    "small" -> 14
                    "large" -> 18
                    "extralarge" -> 20
                    else -> 16
                }
                return Presentation(
                    settings.getString("theme"), settings.getBoolean("newest_first"),
                    settings.getBoolean("subject_own_line"), settings.getString("mark_read"), readerSize,
                )
            }
        }
    }

    private data class Folder(val mailbox: Mailbox, val title: String) {
        companion object {
            fun of(mailbox: Mailbox, name: String?): Folder? = when (mailbox) {
                Mailbox.Inbox -> INBOX
                Mailbox.Starred -> Folder(mailbox, "Starred")
                Mailbox.Sent -> Folder(mailbox, "Sent")
                Mailbox.Drafts -> Folder(mailbox, "Drafts")
                Mailbox.Done -> Folder(mailbox, "Archive")
                Mailbox.Spam -> Folder(mailbox, "Spam")
                Mailbox.Trash -> Folder(mailbox, "Trash")
                is Mailbox.Label -> name?.let { Folder(mailbox, it) }
                else -> null
            }
        }
    }

    private companion object {
        val INBOX = Folder(Mailbox.Inbox, "Inbox")
        val DEFAULT_FOLDERS = listOf(INBOX, Folder(Mailbox.Sent, "Sent"), Folder(Mailbox.Drafts, "Drafts"))
    }
}
