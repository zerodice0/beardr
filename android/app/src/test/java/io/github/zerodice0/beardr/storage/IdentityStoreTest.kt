package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import java.security.KeyStoreException
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class IdentityStoreTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun legacyMarkerKeepsOnlyHostMetadataAndDoesNotRewriteAppRecords() {
        val host = HostIdentity.parse("https://10.1.2.3", "ab".repeat(32))!!
        val saved = JSONObject().put("origin", host.origin).put("fingerprint", host.fingerprint)
            .put("iv", "fixture iv").put("ciphertext", "fixture ciphertext")
        val marker = requireNotNull(legacyMarker(host, saved))
        assertEquals(setOf("origin", "fingerprint", "version"), marker.keys().asSequence().toSet())
        assertEquals(host.origin, marker.getString("origin"))
        assertEquals(host.fingerprint, marker.getString("fingerprint"))
        assertEquals("legacy-removed", marker.getString("version"))
        assertNull(legacyMarker(host, marker))
        assertNull(legacyMarker(host, saved.put("version", "app-v1")))
        assertThrows(IllegalStateException::class.java) { legacyMarker(HostIdentity.parse("https://other.test")!!, marker) }
    }

    @Test fun retriesKeyDeletionOnceAndStillDeletesCredentialFileOnPersistentFailure() {
        val credential = StoredCredential.App("ab".repeat(16), "cd".repeat(16), "ef".repeat(32), "01".repeat(32))
        for (failures in 0..2) {
            val file = folder.newFile("credential-$failures.json")
            var attempts = 0
            var keyExists = true
            removeStoredCredential(credential, deleteKey = { hostId ->
                assertEquals(credential.hostId, hostId)
                if (++attempts <= failures) throw KeyStoreException("fixture delete failure")
                keyExists = false
            }) {
                assertEquals(if (failures == 0) 1 else 2, attempts)
                check(file.delete())
            }
            assertEquals(failures == 2, keyExists)
            assertFalse(file.exists())
        }
    }

    @Test fun listsOnlyHostIdentitiesWithMatchingFileNames() {
        val hosts = listOf(HostIdentity.parse("https://a.example.test")!!,
            HostIdentity.parse("https://10.1.2.3", "ab".repeat(32))!!).sortedBy { it.origin }
        for (host in hosts.reversed()) folder.newFile("${CredentialCipher.id(host)}.json").writeText(
            JSONObject(mapOf("origin" to host.origin, "fingerprint" to host.fingerprint.orEmpty())).toString())
        folder.newFile("${"a".repeat(64)}.json").writeText("broken")
        folder.newFile("${"b".repeat(64)}.json").writeText("""{"origin":"https://other.example.test"}""")
        folder.newFile("arbitrary.json").writeText("""{"origin":"https://other.example.test"}""")
        assertEquals(hosts, storedHosts(folder.root) { JSONObject(it.readText()) })
    }
}
