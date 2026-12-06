package io.github.zerodice0.beardr.ui

import org.junit.Assert.*
import org.junit.Test

class CrashReportingTest {
    @Test fun modeStartsOffAndNativeRevocationPersistsPurgeUntilRestore() {
        var saved = CrashConsent.OFF to false
        val seen = mutableListOf<Pair<CrashConsent, Boolean>>()
        val backend = object : CrashBackend {
            override fun restore(consent: CrashConsent, purge: Boolean): Boolean {
                seen.add(consent to purge)
                return true
            }
            override fun change(consent: CrashConsent, purge: Boolean): CrashChange {
                seen.add(consent to purge)
                return if (purge) CrashChange.RESTART_REQUIRED else CrashChange.APPLIED
            }
        }
        val report = CrashReporting.withBackend(backend, { saved }, { consent, purge -> saved = consent to purge; true })
        assertEquals(CrashConsent.OFF, report.consent)
        assertEquals(CrashChange.APPLIED, report.change(CrashConsent.MANAGED))
        assertEquals(CrashChange.APPLIED, report.change(CrashConsent.NATIVE))
        assertEquals(CrashChange.RESTART_REQUIRED, report.change(CrashConsent.MANAGED))
        assertEquals(CrashConsent.MANAGED to true, saved)
        report.restore()
        assertEquals(CrashConsent.MANAGED to true, seen.last())
        assertEquals(CrashConsent.MANAGED to false, saved)
    }

    @Test fun buildWithoutFirebaseNeverPersistsConsent() {
        val report = CrashReporting.withBackend(null, { CrashConsent.NATIVE to false }, { _, _ -> error("Unexpected write") })
        assertFalse(report.available)
        assertEquals(CrashConsent.OFF, report.consent)
        assertEquals(CrashChange.FAILED, report.change(CrashConsent.NATIVE))
    }
}
