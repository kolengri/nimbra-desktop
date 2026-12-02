package mail.nimbra.android

import android.text.InputType
import android.widget.ArrayAdapter
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.Spinner
import uniffi.nimbra_ffi.Discovery
import uniffi.nimbra_ffi.MailServer
import uniffi.nimbra_ffi.MailServers
import uniffi.nimbra_ffi.ServerSecurity
import uniffi.nimbra_ffi.knownServers

internal class ImapAccountForm(
    private val views: MailActivityViews,
    content: LinearLayout,
) {
    private val email = views.field(content, "Email address", ADDRESS_INPUT)
    private val username = views.field(content, "Username (optional)", ADDRESS_INPUT)
    val password = views.field(content, "Password or app password", PASSWORD_INPUT)

    init {
        content.addView(views.button("Fill known server settings") { fillKnownServers() })
    }

    private val imap = ServerFields(content, "Incoming IMAP", "993", ServerSecurity.TLS)
    private val smtp = ServerFields(content, "Outgoing SMTP", "587", ServerSecurity.START_TLS)

    fun credentials(): Triple<String, MailServers, String> {
        val address = email.text.toString().trim()
        require(address.contains('@')) { "Enter the account’s email address." }
        val secret = password.text.toString()
        require(secret.isNotEmpty()) { "Enter your password or app password." }
        val login = username.text.toString().trim().ifEmpty { address }
        return Triple(address, MailServers(login, imap.connection(), smtp.connection()), secret)
    }

    private fun fillKnownServers() {
        val discovery = knownServers(email.text.toString().trim())
        val servers = when (discovery) {
            is Discovery.Servers -> discovery.servers
            is Discovery.Google -> discovery.servers
            is Discovery.NeedsOAuth -> {
                views.report("${discovery.provider} requires browser sign-in. This build supports IMAP passwords and app passwords.")
                return
            }
            else -> {
                views.report("Enter the IMAP and SMTP details from your provider.")
                return
            }
        }
        username.setText(servers.username)
        imap.fill(servers.imap)
        smtp.fill(servers.smtp)
        val guidance = if (discovery is Discovery.Google) "Use a Google app password." else null
        views.report(guidance)
    }

    private inner class ServerFields(
        content: LinearLayout,
        private val name: String,
        defaultPort: String,
        defaultSecurity: ServerSecurity,
    ) {
        private val host: EditText = views.field(content, "$name server", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        private val port: EditText = views.field(content, "$name port", InputType.TYPE_CLASS_NUMBER, defaultPort)
        private val security = Spinner(views.context).apply {
            adapter = ArrayAdapter(views.context, android.R.layout.simple_spinner_dropdown_item, listOf("TLS", "STARTTLS"))
            setSelection(if (defaultSecurity == ServerSecurity.TLS) 0 else 1)
            contentDescription = "$name encryption"
            minimumHeight = views.dp(48)
        }

        init {
            content.addView(security)
        }

        fun connection(): MailServer {
            val hostname = host.text.toString().trim()
            require(hostname.isNotEmpty()) { "Enter the $name server name." }
            val number = port.text.toString().toUShortOrNull()
            require(number != null && number != 0.toUShort()) { "Enter a valid $name port." }
            val mode = if (security.selectedItemPosition == 0) ServerSecurity.TLS else ServerSecurity.START_TLS
            return MailServer(hostname, number, mode)
        }

        fun fill(server: MailServer) {
            host.setText(server.host)
            port.setText(server.port.toString())
            security.setSelection(if (server.security == ServerSecurity.TLS) 0 else 1)
        }
    }

    companion object {
        const val ADDRESS_INPUT = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
        const val PASSWORD_INPUT = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
    }
}
