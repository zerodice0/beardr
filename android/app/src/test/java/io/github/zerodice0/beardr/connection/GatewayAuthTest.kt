package io.github.zerodice0.beardr.connection

import io.github.zerodice0.beardr.storage.CredentialStore
import io.github.zerodice0.beardr.storage.DeviceKeyAliasExists
import io.github.zerodice0.beardr.storage.DeviceSigner
import io.github.zerodice0.beardr.storage.StoredCredential
import io.github.zerodice0.beardr.storage.signDeviceMessage
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.spec.ECGenParameterSpec
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

internal val TEST_HOST_ID = "ab".repeat(16)
internal val TEST_DEVICE = "cd".repeat(16)
internal val TEST_TOKEN = "ef".repeat(32)

internal class TestDeviceKeys {
    private val identities = mutableMapOf(TEST_HOST_ID to generate())
    var newKeys = 0
        private set

    @Synchronized fun contains(hostId: String) = identities.containsKey(hostId)

    @Synchronized fun signer(hostId: String, create: Boolean): DeviceSigner {
        if (create && identities.containsKey(hostId)) throw DeviceKeyAliasExists()
        val key = identities[hostId] ?: run {
            check(create)
            generate().also { identities[hostId] = it; newKeys++ }
        }
        return object : DeviceSigner {
            override fun publicKey() = key.public.encoded
            override fun sign(message: ByteArray) = signDeviceMessage(key.private, message)
            override fun delete() { synchronized(this@TestDeviceKeys) { identities.remove(hostId) } }
        }
    }

    private fun generate(): KeyPair = KeyPairGenerator.getInstance("EC").run {
        initialize(ECGenParameterSpec("secp256r1"))
        generateKeyPair()
    }
}

internal class TestCredentialStore(keys: TestDeviceKeys) : CredentialStore {
    var credential: StoredCredential? = StoredCredential.App(TEST_HOST_ID, TEST_DEVICE,
        AppSignature.keyId(keys.signer(TEST_HOST_ID, false).publicKey()), TEST_TOKEN)
    var saveFailure: Exception? = null
    var lastAttempt: StoredCredential.App? = null
        private set
    override fun save(host: HostIdentity, credential: StoredCredential.App) {
        lastAttempt = credential
        saveFailure?.let { throw it }
        this.credential = credential
    }
    override fun load(host: HostIdentity) = credential
    var moved: Pair<HostIdentity, HostIdentity>? = null
        private set
    override fun moveLanAddress(previous: HostIdentity, next: HostIdentity, credential: StoredCredential.App) {
        check(credential === this.credential)
        moved = previous to next
    }
}

class GatewayAuthTest {
    private val host = HostIdentity.parse("https://fixture.test")!!
    private val keys = TestDeviceKeys()
    private val store = TestCredentialStore(keys)
    private fun auth(identity: HostIdentity = host) = SignedGatewayAuth(identity, store, keys::signer)

    @Test fun legacyCredentialRequiresPairingAndMissingKeyIsNotRegenerated() {
        val previous = store.credential
        store.credential = StoredCredential.Legacy
        assertEquals("app_repair_required", assertThrows(GatewayFailure::class.java) { auth().restore() }.code)
        store.credential = previous
        keys.signer(TEST_HOST_ID, false).delete()
        assertEquals("device_key_unavailable", assertThrows(GatewayFailure::class.java) { auth().restore() }.code)
        assertEquals(0, keys.newKeys)
    }

    @Test fun restoreOnlyAcceptsTheMatchingAppSession() {
        val restored = auth().apply { restore() }
        restored.checkSession(JSONObject(mapOf("role" to "app_device", "deviceId" to TEST_DEVICE)))
        val wrongId = JSONObject(mapOf("role" to "app_device", "deviceId" to "ff".repeat(16)))
        val owner = JSONObject(mapOf("role" to "owner", "deviceId" to TEST_DEVICE))
        assertEquals("unauthenticated", assertThrows(GatewayFailure::class.java) { restored.checkSession(wrongId) }.code)
        assertEquals("app_auth_unsupported", assertThrows(GatewayFailure::class.java) { restored.checkSession(owner) }.code)
        assertEquals(0, keys.newKeys)
    }

    @Test fun restoredRegistrationMatchesReloadedCredentialValuesButNotARotatedToken() {
        val credential = store.credential as StoredCredential.App
        val restored = auth().apply { restore() }
        assertTrue(restored.usesCredential(StoredCredential.App(credential.hostId, credential.deviceId, credential.keyId, credential.token)))
        assertFalse(restored.usesCredential(StoredCredential.App(credential.hostId, credential.deviceId, credential.keyId, "22".repeat(32))))
    }

    @Test fun pushChallengeDistinguishesProxyUnauthorizedFromDeviceRejection() {
        val request = Request.Builder().url(host.origin + AppSignature.PUSH).build()
        for ((structured, expected) in listOf(false to "gateway_http_error", true to "unauthenticated")) {
            val restored = SignedGatewayAuth(host, store, keys::signer, elapsed = { 0L }).apply { restore() }
            val failure = assertThrows(GatewayFailure::class.java) {
                restored.execute(request, { challenge ->
                    Response.Builder().request(challenge).protocol(Protocol.HTTP_1_1)
                        .code(401).message("Unauthorized").apply {
                            if (structured) {
                                header("WWW-Authenticate", "Beardr")
                                body("""{"error":{"code":"unauthenticated"}}""".toResponseBody())
                            }
                        }.build()
                }, { error("A failed challenge must not send the signed push request") })
            }
            assertEquals(expected, failure.code)
        }
    }

    @Test fun refusesToSendOutsideThePairedScope() {
        val restored = auth().apply { restore() }
        for (url in listOf("http://fixture.test/api/panes", "https://other.test/api/panes", "https://fixture.test:8443/api/panes")) {
            assertThrows(IllegalStateException::class.java) {
                restored.execute(Request.Builder().url(url).build(), { error("Unexpected challenge") }, { error("Unexpected request") })
            }
        }
        val lan = auth(HostIdentity.parse("https://10.0.0.1", "ab".repeat(32))!!).apply { restore() }
        assertThrows(IllegalStateException::class.java) {
            lan.execute(Request.Builder().url("https://10.0.0.2/api/panes").build(), { error("Unexpected challenge") }, { error("Unexpected request") })
        }
    }

    @Test fun moveOnlyPersistsAfterMatchingAppSession() {
        val previous = HostIdentity.parse("https://10.0.0.1", "ab".repeat(32))!!
        val next = previous.lanAddress("https://10.0.0.2:8443")!!
        val auth = SignedGatewayAuth(next, store, keys::signer, previousHost = previous).apply { restore() }
        val wrong = JSONObject(mapOf("role" to "app_device", "deviceId" to "ff".repeat(16)))
        assertThrows(GatewayFailure::class.java) { auth.checkSession(wrong) }
        assertNull(store.moved)
        auth.checkSession(JSONObject(mapOf("role" to "app_device", "deviceId" to TEST_DEVICE)))
        assertEquals(previous to next, store.moved)
        assertEquals(0, keys.newKeys)
        assertThrows(IllegalArgumentException::class.java) {
            SignedGatewayAuth(HostIdentity.parse(next.origin, "ef".repeat(32))!!, store, keys::signer, previousHost = previous)
        }
    }
}
