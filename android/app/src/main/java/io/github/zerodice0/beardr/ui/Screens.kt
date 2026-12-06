package io.github.zerodice0.beardr.ui

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.widget.Toast
import io.github.zerodice0.beardr.R
import android.text.InputType
import android.view.View
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pairing
import io.github.zerodice0.beardr.connection.PairingInput
import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage

internal class Screens(private val activity: Activity) {
    fun button(label: String, action: () -> Unit) = Button(activity).apply { text = label; isAllCaps = false; setOnClickListener { action() } }
    fun text(label: String) = TextView(activity).apply { text = label; setPadding(0, dp(8), 0, dp(8)) }
    fun screen(title: String, build: LinearLayout.() -> Unit): View = ScrollView(activity).apply {
        isFillViewport = true
        addView(LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(12), dp(16), dp(16))
            isFocusableInTouchMode = true
            addView(text(title).apply { textSize = 24f; if (android.os.Build.VERSION.SDK_INT >= 28) isAccessibilityHeading = true })
            build()
            requestFocus()
        })
    }

    fun add(prefill: HostIdentity?, scan: () -> Unit, manual: (HostIdentity?) -> Unit, help: () -> Unit, back: () -> Unit) = screen("호스트 추가") {
        addView(text("호스트의 Phone setup에 표시된 QR을 스캔하거나 주소와 직접 입력 코드를 입력하세요."))
        prefill?.let { addView(text("$externalWarning\n${it.origin}")) }
        addView(button("QR 스캔", scan))
        addView(button("직접 입력") { manual(prefill) })
        addView(button("설치 안내", help))
        addView(button("호스트 목록", back))
    }

    fun manual(prefill: HostIdentity?, external: Boolean, confirm: (PairingInput) -> Unit, back: () -> Unit) = screen("직접 입력") {
        if (external) addView(text(externalWarning))
        val address = EditText(activity).apply {
            hint = "HTTPS 게이트웨이 주소"; setSingleLine(); inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setText(prefill?.origin.orEmpty())
        }
        val code = EditText(activity).apply {
            hint = "6자리 코드"; setSingleLine(); inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO; isSaveEnabled = false
        }
        val error = text("").apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        addView(address); addView(code); addView(error)
        addView(button("주소 확인") {
            val pairing = Pairing.manual(address.text.toString(), code.text.toString(), external)
            if (pairing == null) {
                error.text = "주소와 6자리 코드를 확인하세요.\npairing_input_invalid"
            } else {
                code.text.clear()
                activity.getSystemService(InputMethodManager::class.java).hideSoftInputFromWindow(address.windowToken, 0)
                confirm(pairing)
            }
        })
        addView(button("뒤로", back))
    }

    fun confirm(pairing: PairingInput, proceed: () -> Unit, back: () -> Unit) = screen("연결할 호스트 확인") {
        addView(text(pairing.host.name).apply { textSize = 24f })
        addView(text(pairing.host.origin))
        if (pairing.external) addView(text(externalWarning))
        val pin = pairing.host.fingerprint
        if (pin == null) addView(text("지문: QR에 없음. 연결할 때 Android에서 HTTPS 인증서를 확인합니다."))
        else addView(text("인증서 공개키 지문: ${pin.take(12)}…\nLAN은 아직 연결할 수 없습니다. 이 QR로 네트워크 요청을 보내지 않습니다."))
        val connect = button("확인하고 연결", proceed).apply {
            isEnabled = pin == null && !pairing.external
            filterTouchesWhenObscured = true
        }
        if (pairing.external && pin == null) addView(CheckBox(activity).apply {
            text = "Phone setup의 주소와 일치합니다"
            filterTouchesWhenObscured = true
            setOnCheckedChangeListener { _, checked -> connect.isEnabled = checked }
        })
        addView(connect)
        addView(button("취소", back))
    }

    fun help(back: () -> Unit) = screen("설치 안내") {
        addView(text(activity.getString(R.string.host_install_steps)))
        addView(text(activity.getString(R.string.host_install_readme_note)))
        addView(button(activity.getString(R.string.host_install_readme_button)) {
            val link = Intent(Intent.ACTION_VIEW, Uri.parse(activity.getString(R.string.host_install_readme_url)))
            try {
                activity.startActivity(link)
            } catch (_: ActivityNotFoundException) {
                Toast.makeText(activity, R.string.host_install_no_browser, Toast.LENGTH_LONG).show()
            }
        })
        addView(button("뒤로", back))
    }

    fun diagnosis(steps: Map<Stage, Diagnostic>, running: Boolean, ready: Boolean, next: () -> Unit, share: () -> Unit, back: () -> Unit) = screen("연결 진단") {
        for (stage in Stage.entries) {
            val result = steps[stage]
            val detail = when {
                result?.code != null -> "실패 · ${result.code}${result.httpStatus?.let { " (HTTP $it)" }.orEmpty()}\n${result.guidance}"
                result != null -> "완료"
                running && stage.ordinal == steps.size -> "확인 중"
                else -> "검사하지 않음"
            }
            addView(text("${stage.ordinal + 1}. ${stage.label}: $detail"))
        }
        if (ready) addView(button("pane 목록 열기", next))
        addView(button("진단 정보 공유", share))
        addView(button("호스트 목록", back))
    }

    private val externalWarning = "외부에서 받은 주소입니다. 호스트의 Phone setup에 표시된 주소와 같을 때만 계속하세요."

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density + 0.5f).toInt()
}
