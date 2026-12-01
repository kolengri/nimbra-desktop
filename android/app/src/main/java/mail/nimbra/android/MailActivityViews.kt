package mail.nimbra.android

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.text.TextUtils
import android.view.Gravity
import android.view.ContextThemeWrapper
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.math.roundToInt
import uniffi.nimbra_ffi.Account

internal fun mailboxPicker(context: Context, accounts: List<Account>, select: (String) -> Unit): AlertDialog {
    val displayed = accounts.map { it.id to it.email }
    return AlertDialog.Builder(context).setTitle("Mailbox accounts")
        .setItems(displayed.map { it.second }.toTypedArray()) { _, i -> select(displayed[i].first) }
        .create()
}

internal class MailActivityViews(private val activity: Activity) {
    private var actions = mutableListOf<View>()
    private lateinit var status: TextView
    private var busy = false
    private var dark = false

    var context: Context = activity
        private set
    val muted: Int get() = if (dark) Color.rgb(174, 193, 191) else MUTED
    private val ink: Int get() = if (dark) Color.rgb(235, 244, 241) else INK

    val root = column().apply {
        setBackgroundColor(PAPER)
    }

    fun applyTheme(useDark: Boolean) {
        dark = useDark
        context = if (dark) ContextThemeWrapper(activity, android.R.style.Theme_Material_NoActionBar) else activity
        root.setBackgroundColor(if (dark) Color.rgb(18, 30, 31) else PAPER)
    }

    fun screen(title: String, subtitle: String?, menu: Pair<String, () -> Unit>? = null): LinearLayout {
        root.removeAllViews()
        actions = mutableListOf()
        val header = row().apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), dp(12), dp(12), dp(8))
        }
        val heading = column()
        heading.addView(text(title, 28, bold = true).apply {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) isAccessibilityHeading = true
        })
        if (subtitle != null) {
            heading.addView(text(subtitle, 14, color = muted).apply {
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
            })
        }
        header.addView(heading, LinearLayout.LayoutParams(0, -2, 1f))
        menu?.let { (label, action) -> header.addView(button(label, action)) }
        root.addView(header)
        status = text("", 14, color = muted).apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            setPadding(dp(20), dp(5), dp(20), dp(9))
            visibility = View.GONE
        }
        root.addView(status)
        return root
    }

    fun scrolling(parent: LinearLayout = root): LinearLayout {
        val content = column().apply { setPadding(dp(20), dp(8), dp(20), dp(24)) }
        parent.addView(ScrollView(activity).apply {
            isFillViewport = true
            addView(content)
        }, LinearLayout.LayoutParams(-1, 0, 1f))
        return content
    }

    fun bar(parent: LinearLayout, vararg items: Pair<String, () -> Unit>) {
        val bar = row().apply { setPadding(dp(12), 0, dp(12), dp(4)) }
        items.forEach { (label, action) -> bar.addView(button(label, action), LinearLayout.LayoutParams(0, -2, 1f)) }
        parent.addView(bar)
    }

    fun text(value: String, size: Int, bold: Boolean = false, color: Int = ink): TextView = TextView(context).apply {
        text = value
        textSize = size.toFloat()
        setTextColor(color)
        if (bold) setTypeface(typeface, Typeface.BOLD)
    }

    fun button(label: String, action: () -> Unit): Button = Button(context).apply {
        text = label
        isAllCaps = false
        minimumHeight = dp(48)
        setOnClickListener { action() }
        manageAction(this)
    }

    fun field(container: LinearLayout, label: String, type: Int, value: String = "", lines: Int = 1): EditText {
        val field = EditText(context).apply {
            id = View.generateViewId()
            inputType = type
            setText(value)
            if (lines == 1) setSingleLine(true) else minLines = lines
            gravity = Gravity.TOP or Gravity.START
            isSaveEnabled = false
            imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        }
        container.addView(text(label, 14, bold = true).apply {
            labelFor = field.id
            setPadding(0, dp(10), 0, 0)
        })
        container.addView(field, ViewGroup.LayoutParams(-1, -2))
        return field
    }

    fun cell(sender: String, subject: String, preview: String, details: String, unread: Boolean, action: () -> Unit): View {
        return column().apply {
            setPadding(dp(15), dp(12), dp(15), dp(12))
            background = GradientDrawable().apply {
                val color = if (dark) (if (unread) Color.rgb(38, 63, 63) else Color.rgb(25, 41, 42))
                    else (if (unread) UNREAD else Color.WHITE)
                setColor(color)
                cornerRadius = dp(10).toFloat()
            }
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(6) }
            addView(text(sender, 14, bold = unread, color = muted).limited(1))
            addView(text(subject, 17, bold = unread).limited(2))
            if (preview.isNotBlank()) addView(text(preview, 14, color = muted).limited(2))
            addView(text(details, 12, color = muted))
            isFocusable = true
            setOnClickListener { action() }
            manageAction(this)
        }
    }

    fun report(message: String?, inProgress: Boolean = busy) {
        busy = inProgress
        actions.forEach { it.isEnabled = !busy }
        if (::status.isInitialized) {
            status.text = message.orEmpty()
            status.visibility = if (message.isNullOrBlank()) View.GONE else View.VISIBLE
        }
    }

    private fun manageAction(view: View) {
        view.isEnabled = !busy
        actions.add(view)
    }

    private fun TextView.limited(lines: Int) = apply {
        maxLines = lines
        ellipsize = TextUtils.TruncateAt.END
    }

    fun column() = LinearLayout(activity).apply { orientation = LinearLayout.VERTICAL }
    fun row() = LinearLayout(activity).apply { orientation = LinearLayout.HORIZONTAL }
    fun dp(value: Int): Int = (value * activity.resources.displayMetrics.density).roundToInt()

    companion object {
        val PAPER = Color.rgb(247, 249, 248)
        val INK = Color.rgb(22, 38, 40)
        val MUTED = Color.rgb(69, 92, 94)
        val UNREAD = Color.rgb(230, 241, 238)
    }
}
