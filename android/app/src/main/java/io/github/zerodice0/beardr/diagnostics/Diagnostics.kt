package io.github.zerodice0.beardr.diagnostics

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import java.time.Instant
import io.github.zerodice0.beardr.BuildConfig
import io.github.zerodice0.beardr.connection.streamErrorHelp

enum class Stage(val label: String) {
    DNS("주소 해석"), TCP("TCP"), TLS("TLS"), AUTH("인증"), VERSION("게이트웨이 버전"), HERDR("herdr 연결")
}

data class Diagnostic(val stage: Stage, val code: String? = null, val guidance: String? = null, val httpStatus: Int? = null)

/** Export only enumerated events and metadata; never redact arbitrary peer text after the fact. */
internal data class ExitRecord(val kind: String, val timestampMs: Long)
internal data class DiagnosticEvent(val code: String, val httpStatus: Int? = null)

internal object DiagnosticReport {
    private val safeEvents = setOf(
        "dns_ok", "tcp_ok", "tls_ok", "auth_ok", "version_ok", "herdr_ok",
        "address_invalid", "pairing_input_invalid", "pairing_qr_legacy", "crash_reporting_failed", "tls_pin_mismatch", "lan_tls_failed", "lan_connection_failed", "lan_android_version_unsupported", "dns_failed", "tcp_failed", "tls_failed",
        "gateway_not_running", "frontend_build_missing", "gateway_version_unsupported", "gateway_request_failed",
        "invalid_code", "invalid_qr_secret", "invalid_pairing_credential", "gateway_http_error", "unauthenticated", "invalid_origin", "identity_rate_limited", "rate_limited",
        "pairing_unavailable", "pairing_not_open", "request_body_timeout", "pairing_result_unknown", "credential_store_failed", "device_key_unavailable",
        "app_auth_unsupported", "app_repair_required", "app_revoke_unconfirmed", "invalid_app_request", "invalid_device_key", "app_body_digest_mismatch",
        "app_nonce_invalid", "app_clock_skew", "app_auth_unavailable", "app_rate_limited", "owner_required", "herdr_unavailable", "connection_failed",
        "ws_ready", "ws_observer", "ws_protocol", "ws_gateway_error", "ws_input_rejected", "ws_ended",
        "ws_input_timeout", "ws_input_limit", "ws_send", "ws_closed", "tls_ws", "auth_ws", "ws_connect",
        "native_render_error", "native_link", "native_init", "native_started"
    ) + streamErrorHelp.keys

    fun format(events: List<DiagnosticEvent>, sdk: Int, abis: List<String>, version: String, exits: List<ExitRecord>?): String = buildString {
        appendLine("beardr ${version.takeIf { it.matches(Regex("[0-9.]+")) } ?: "?"}; Android API $sdk")
        appendLine("ABI: ${abis.filter { it in setOf("arm64-v8a", "armeabi-v7a", "x86_64", "x86") }.joinToString()}")
        val exitSummary = exits?.filter { it.kind in setOf("crash", "native_crash", "anr") }
            ?.joinToString { "${it.kind} (${Instant.ofEpochMilli(it.timestampMs)})" }?.ifEmpty { "확인된 기록 없음" }
        appendLine("이전 종료: ${exitSummary ?: "읽을 수 없음"}")
        appendLine("연결·렌더러 로그:")
        events.filter { it.code.lowercase() in safeEvents }.takeLast(128).forEach {
            append(it.code.lowercase())
            it.httpStatus?.takeIf { value -> value in 100..599 }?.let { value -> append(" (HTTP $value)") }
            appendLine()
        }
    }
}

class Diagnostics(private val context: Context) {
    private val events = ArrayDeque<DiagnosticEvent>()
    @Synchronized fun record(event: String, httpStatus: Int? = null) {
        if (events.size == 128) events.removeFirst()
        events.addLast(DiagnosticEvent(event, httpStatus))
    }

    @Synchronized fun report(): String {
        val exits = if (Build.VERSION.SDK_INT >= 30) runCatching {
            context.getSystemService(ActivityManager::class.java).getHistoricalProcessExitReasons(null, 0, 12)
                .mapNotNull {
                    when (it.reason) {
                        ApplicationExitInfo.REASON_CRASH -> ExitRecord("crash", it.timestamp)
                        ApplicationExitInfo.REASON_CRASH_NATIVE -> ExitRecord("native_crash", it.timestamp)
                        ApplicationExitInfo.REASON_ANR -> ExitRecord("anr", it.timestamp)
                        else -> null
                    }
                }
        }.getOrNull() else null
        return DiagnosticReport.format(events.toList(), Build.VERSION.SDK_INT, Build.SUPPORTED_ABIS.toList(), BuildConfig.VERSION_NAME, exits)
    }
}
