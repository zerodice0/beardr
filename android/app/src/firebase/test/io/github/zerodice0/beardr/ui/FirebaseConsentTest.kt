package io.github.zerodice0.beardr.ui

import org.junit.Assert.assertTrue
import org.junit.Test

class FirebaseConsentTest {
    @Test fun pushWithoutCrashConsentDoesNotRegisterCrashOrSessionComponents() {
        assertTrue(ConsentedCrashRegistrar().components.isEmpty())
        assertTrue(ConsentedNdkRegistrar().components.isEmpty())
        assertTrue(ConsentedSessionsRegistrar().components.isEmpty())
    }
}
