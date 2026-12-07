package io.github.zerodice0.beardr.storage

import io.github.zerodice0.beardr.connection.HostIdentity
import org.json.JSONObject
import org.junit.Assert.assertEquals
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
