package dev.zerodice0.beardr.diagnostics

import org.junit.Assert.*
import org.junit.Test

class DiagnosticReportTest {
    @Test fun excludesSensitiveDataEvenWhenMixedWithKnownCodes() {
        val samples = listOf("sample-host", "001234", "secret-token", "test-node.example.ts.net", "100.64.1.2")
        val report = DiagnosticReport.format(listOf("dns_ok", "invalid_code") + samples.map { "tls_failed $it" },
            35, listOf("arm64-v8a", samples[0]), "1.0.0", listOf("native_crash", samples[2]))
        samples.forEach { assertFalse(report.contains(it)) }
        listOf("dns_ok", "invalid_code", "arm64-v8a", "native_crash").forEach { assertTrue(report.contains(it)) }
    }
}
