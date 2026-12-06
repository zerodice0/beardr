package io.github.zerodice0.beardr.diagnostics

import org.junit.Assert.*
import org.junit.Test

class DiagnosticReportTest {
    @Test fun reportsUnreadableExitHistory() {
        assertTrue(DiagnosticReport.format(emptyList(), 26, emptyList(), "1", null).contains("읽을 수 없음"))
    }

    @Test fun excludesSensitiveDataEvenWhenMixedWithKnownCodes() {
        val samples = listOf("sample-host", "001234", "secret-token", "test-node.example.ts.net", "100.64.1.2")
        val report = DiagnosticReport.format(listOf(DiagnosticEvent("dns_ok"), DiagnosticEvent("invalid_code"), DiagnosticEvent("gateway_http_error", 502)) + samples.map { DiagnosticEvent("tls_failed $it") },
            35, listOf("arm64-v8a", samples[0]), "1.0.0", listOf(ExitRecord("native_crash", 0), ExitRecord(samples[2], 0)))
        samples.forEach { assertFalse(report.contains(it)) }
        listOf("dns_ok", "invalid_code", "arm64-v8a", "native_crash (1970-01-01T00:00:00Z)", "HTTP 502").forEach { assertTrue(report.contains(it)) }
    }
}
