package io.github.zerodice0.beardr.storage

import android.content.ContextWrapper
import androidx.test.platform.app.InstrumentationRegistry
import io.github.zerodice0.beardr.connection.HostIdentity
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class IdentityStoreTest {
    @Test fun lanRecordMovesOnlyWithMatchingAddressPinAndCredential() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = File(app.cacheDir, "identity-test-${java.util.UUID.randomUUID()}").apply { mkdir() }
        val context = object : ContextWrapper(app) {
            override fun getNoBackupFilesDir() = directory
        }
        try {
            val store = IdentityStore(context)
            val host = HostIdentity.parse("https://192.168.1.2:8443", "ab".repeat(32))!!
            val next = host.lanAddress("https://192.168.1.2:9443/")!!
            val wrongPin = HostIdentity.parse(next.origin, "ac".repeat(32))!!
            val record = StoredCredential.App("01".repeat(16), "02".repeat(16), "03".repeat(32), "04".repeat(32))
            val different = StoredCredential.App(record.hostId, record.deviceId, record.keyId, "05".repeat(32))
            assertNull(store.load(host))
            store.save(host, record)
            assertEquals(record.token, (store.load(next) as StoredCredential.App).token)
            assertNull(store.load(wrongPin))
            assertThrows(IllegalStateException::class.java) { store.moveLanAddress(host, wrongPin, record) }
            assertThrows(IllegalStateException::class.java) { store.moveLanAddress(host, next, different) }
            assertEquals(listOf(host), store.hosts())
            store.moveLanAddress(host, next, record)
            assertEquals(listOf(next), IdentityStore(context).hosts())
            assertEquals(record.deviceId, (IdentityStore(context).load(next) as StoredCredential.App).deviceId)
            assertThrows(IllegalStateException::class.java) { store.moveLanAddress(host, next, record) }
        } finally {
            directory.deleteRecursively()
        }
    }
}
