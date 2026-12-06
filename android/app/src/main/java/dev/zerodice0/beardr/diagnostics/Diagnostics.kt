package dev.zerodice0.beardr.diagnostics

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import dev.zerodice0.beardr.BuildConfig

enum class Stage(val label: String) {
    DNS("주소 해석"), TCP("TCP"), TLS("TLS"), AUTH("인증"), VERSION("게이트웨이 버전"), HERDR("herdr 연결")
}

data class Diagnostic(val stage: Stage, val code: String? = null, val guidance: String? = null)

/** Export only enumerated events and metadata; never redact arbitrary peer text after the fact. */
internal object DiagnosticReport {
    private val safeEvents = setOf(
        "dns_ok", "tcp_ok", "tls_ok", "auth_ok", "version_ok", "herdr_ok",
        "address_invalid", "pairing_input_invalid", "lan_not_supported", "dns_failed", "tcp_failed", "tls_failed",
        "gateway_not_running", "frontend_build_missing", "gateway_version_unsupported", "gateway_request_failed",
        "invalid_code", "unauthenticated", "invalid_origin", "identity_rate_limited", "rate_limited",
        "pairing_unavailable", "credential_store_failed", "herdr_unavailable", "connection_failed",
        "ws_ready", "ws_observer", "ws_protocol", "ws_gateway_error", "ws_input_rejected", "ws_ended",
        "ws_input_timeout", "ws_input_limit", "ws_send", "ws_closed", "tls_ws", "auth_ws", "ws_connect",
        "native_render_error", "native_link", "native_init", "native_started"
    )

    fun format(events: List<String>, sdk: Int, abis: List<String>, version: String, exits: List<String>): String = buildString {
        appendLine("beardr ${version.takeIf { it.matches(Regex("[0-9.]+")) } ?: "?"}; Android API $sdk")
        appendLine("ABI: ${abis.filter { it in setOf("arm64-v8a", "armeabi-v7a", "x86_64", "x86") }.joinToString()}")
        appendLine("이전 종료: ${exits.filter { it in setOf("crash", "native_crash", "anr") }.joinToString().ifEmpty { "확인된 기록 없음" }}")
        appendLine("연결·렌더러 로그:")
        events.map { it.lowercase() }.filter { it in safeEvents }.takeLast(128).forEach { appendLine(it) }
    }
}

class Diagnostics(private val context: Context) {
    private val events = ArrayDeque<String>()
    @Synchronized fun record(event: String) {
        if (events.size == 128) events.removeFirst()
        events.addLast(event)
    }

    @Synchronized fun report(): String {
        val exits = if (Build.VERSION.SDK_INT >= 30) runCatching {
            context.getSystemService(ActivityManager::class.java).getHistoricalProcessExitReasons(null, 0, 12)
                .mapNotNull {
                    when (it.reason) {
                        ApplicationExitInfo.REASON_CRASH -> "crash"
                        ApplicationExitInfo.REASON_CRASH_NATIVE -> "native_crash"
                        ApplicationExitInfo.REASON_ANR -> "anr"
                        else -> null
                    }
                }
        }.getOrDefault(emptyList()) else emptyList()
        return DiagnosticReport.format(events.toList(), Build.VERSION.SDK_INT, Build.SUPPORTED_ABIS.toList(), BuildConfig.VERSION_NAME, exits)
    }
}
