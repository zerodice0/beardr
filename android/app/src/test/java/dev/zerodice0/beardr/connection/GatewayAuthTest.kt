package dev.zerodice0.beardr.connection

import dev.zerodice0.beardr.storage.CredentialStore
import okhttp3.Request
import org.junit.Assert.*
import org.junit.Test

class GatewayAuthTest {
    private val host = HostIdentity.parse("https://fixture.test")!!
    private val token = "T".repeat(43)
    private val store = object : CredentialStore {
        override fun save(host: HostIdentity, value: String) = Unit
        override fun load(host: HostIdentity) = token.takeIf { host == this@GatewayAuthTest.host }
    }

    @Test fun cookieRequiresTheExactHttpsOrigin() {
        val auth = WebCookieAuth(host, store)
        auth.restore()
        val request = Request.Builder().url("https://fixture.test/api/panes").also(auth::apply).build()
        assertEquals("__Host-beardr_device=$token", request.header("Cookie"))
        for (url in listOf("https://fixture.test:8443/api/panes", "http://fixture.test/api/panes", "https://outside.test/api/panes")) {
            val other = Request.Builder().url(url)
            assertThrows(IllegalStateException::class.java) { auth.apply(other) }
            assertNull(other.build().header("Cookie"))
        }
    }

    @Test fun cookieAdapterRejectsLanFingerprintIdentity() {
        val lan = HostIdentity.parse("https://10.0.0.1", "ab".repeat(32))!!
        assertThrows(IllegalStateException::class.java) {
            WebCookieAuth(lan, store).apply(Request.Builder().url("https://10.0.0.1/api/panes"))
        }
    }
}
