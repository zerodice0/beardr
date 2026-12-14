package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.diagnostics.Diagnostic
import io.github.zerodice0.beardr.diagnostics.Stage
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.*
import org.junit.Test

class GatewayStartupTest {
    private val host = HostIdentity.parse("https://startup.test")!!
    private val keys = TestDeviceKeys()
    private val store = TestCredentialStore(keys)
    private val requests = mutableListOf<String>()
    private val buildPreferences = mutableListOf<List<String>>()
    private val buildId = "a1".repeat(32)

    private fun gateway(vararg replies: Pair<Int, String>, expectedGatewayId: String? = null): Gateway {
        val pending = ArrayDeque(replies.toList())
        // Exercise list/refresh and the session identity check without making a network call.
        val transport = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            assertNotNull(request.tag(SignedWrite::class.java))
            requests += request.url.encodedPath
            buildPreferences += request.headers("Prefer")
            assertNull(request.url.encodedQuery)
            val (status, body) = pending.removeFirst()
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(status)
                .message("fixture").body(body.toResponseBody()).build()
        }.build()
        return Gateway(host, SignedGatewayAuth(host, store, keys::signer), transport, expectedGatewayId)
    }

    private fun session(fields: String = "", deviceId: String = TEST_DEVICE) =
        """{"role":"app_device","deviceId":"$deviceId"$fields}"""

    @Test fun validatedSessionBuildSkipsOnlyTheSeparateBuildProbe() = runBlocking {
        val diagnostics = mutableListOf<Diagnostic>()
        gateway(200 to session(""","buildId":"$buildId","capabilities":["pane-catalog","attach-focus"]"""),
            200 to """{"panes":[],"hosts":[]}""").use { client ->
            assertTrue(client.list(null, diagnostics::add).panes.isEmpty())
            assertTrue(client.supports("attach-focus"))
        }
        assertEquals(listOf("/api/session", AppSignature.CATALOG), requests)
        assertEquals(listOf(listOf("include-build-id"), emptyList()), buildPreferences)
        assertEquals(listOf(Stage.DNS, Stage.TCP, Stage.TLS, Stage.AUTH, Stage.VERSION, Stage.HERDR), diagnostics.map { it.stage })
        assertTrue(diagnostics.all { it.code == null })
    }

    @Test fun onlyAnAbsentBuildFieldRunsTheLegacyProbe() = runBlocking {
        gateway(200 to session(), 200 to """{"id":"$buildId"}""", 200 to "[]", 200 to "[]").use { client ->
            assertTrue(client.list(null) {}.panes.isEmpty())
        }
        assertEquals(listOf("/api/session", "/api/build", "/api/panes", "/api/hosts"), requests)
        assertEquals(listOf(listOf("include-build-id"), emptyList(), emptyList(), emptyList()), buildPreferences)
    }

    @Test fun sessionDenialsDoNotTriggerTheLegacyProbe() = runBlocking {
        for ((status, code) in listOf(400 to "invalid_app_request", 401 to "unauthenticated")) {
            requests.clear()
            gateway(status to """{"error":{"code":"$code"}}""").use { client ->
                val failure = runCatching { client.list(null) {} }.exceptionOrNull() as GatewayFailure
                assertEquals(code, failure.code)
                assertEquals(status, failure.httpStatus)
            }
            assertEquals(listOf("/api/session"), requests)
        }
    }

    @Test fun absentBuildFieldPreservesTheLegacyMissingFrontendDiagnostic() = runBlocking {
        val diagnostics = mutableListOf<Diagnostic>()
        gateway(200 to session(), 404 to """{"error":{"code":"build_unavailable"}}""").use { client ->
            val failure = runCatching { client.list(null, diagnostics::add) }.exceptionOrNull() as GatewayFailure
            assertEquals("frontend_build_missing", failure.code)
        }
        assertEquals(Stage.VERSION, diagnostics.last().stage)
        assertEquals(listOf("/api/session", "/api/build"), requests)
    }

    @Test fun malformedPresentBuildIdsFailVersionWithoutFallback() = runBlocking {
        val invalid = listOf("null", "123", "1".repeat(64), "true", "[]", "{}", "\"\"", "\"${"a".repeat(63)}\"",
            "\"${buildId.uppercase()}\"", "\"$buildId\\n\"")
        for (value in invalid) {
            requests.clear()
            val diagnostics = mutableListOf<Diagnostic>()
            gateway(200 to session(""","buildId":$value""")).use { client ->
                val failure = runCatching { client.list(null, diagnostics::add) }.exceptionOrNull() as GatewayFailure
                assertEquals(value, "gateway_version_unsupported", failure.code)
            }
            assertEquals(value, Stage.VERSION, diagnostics.last().stage)
            assertEquals(value, listOf("/api/session"), requests)
            assertTrue(value, diagnostics.any { it.stage == Stage.AUTH && it.code == null })
        }
    }

    @Test fun sessionDeviceAndRouteAreCheckedBeforeAnyBuildDecision() = runBlocking {
        val diagnostics = mutableListOf<Diagnostic>()
        gateway(200 to session(",\"buildId\":\"$buildId\"", deviceId = "ff".repeat(16))).use { client ->
            val failure = runCatching { client.list(null, diagnostics::add) }.exceptionOrNull() as GatewayFailure
            assertEquals("unauthenticated", failure.code)
        }
        assertEquals(Stage.AUTH, diagnostics.last().stage)
        assertEquals(listOf("/api/session"), requests)
        requests.clear()
        diagnostics.clear()
        val routed = session(""","buildId":null,"capabilities":["gateway-id"],"gatewayPath":"tailscale"""" +
            ",\"gatewayId\":\"$buildId\"")
        gateway(200 to routed, expectedGatewayId = "b".repeat(64)).use { client ->
            val failure = runCatching { client.list(null, diagnostics::add) }.exceptionOrNull() as GatewayFailure
            assertEquals("gateway_identity_changed", failure.code)
        }
        assertEquals(Stage.AUTH, diagnostics.last().stage)
        assertEquals(listOf("/api/session"), requests)
    }

    @Test fun capabilityRefreshIgnoresTheBuildFieldAndDoesNotCacheItForNextList() = runBlocking {
        gateway(200 to session(""","buildId":"$buildId","capabilities":["attach-focus"]"""), 200 to "[]", 200 to "[]",
            200 to session(""","buildId":null"""),
            200 to session(), 200 to """{"id":"$buildId"}""", 200 to "[]", 200 to "[]").use { client ->
            client.list(null) {}
            assertTrue(client.supports("attach-focus"))
            client.refreshCapabilities()
            assertFalse(client.supports("attach-focus"))
            client.list(null) {}
        }
        assertEquals(listOf("/api/session", "/api/panes", "/api/hosts", "/api/session", "/api/session", "/api/build",
            "/api/panes", "/api/hosts"), requests)
        assertEquals(listOf(0, 4), buildPreferences.indices.filter { buildPreferences[it].isNotEmpty() })
        assertTrue(buildPreferences.filter { it.isNotEmpty() }.all { it == listOf("include-build-id") })
    }
}
