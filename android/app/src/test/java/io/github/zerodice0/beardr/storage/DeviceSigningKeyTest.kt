package io.github.zerodice0.beardr.storage

import java.security.KeyPairGenerator
import java.security.ProviderException
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import org.junit.Assert.*
import org.junit.Test

class DeviceSigningKeyTest {
    @Test fun providerFailureFallsBackOnlyOnce() {
        val attempts = mutableListOf<Boolean>()
        generateWithStrongBoxFallback(true) { strong ->
            attempts.add(strong)
            if (strong) throw ProviderException()
        }
        assertEquals(listOf(true, false), attempts)
        assertThrows(ProviderException::class.java) { generateWithStrongBoxFallback(false) { throw ProviderException() } }
    }

    @Test fun signsP256WithVerifiableDerSignature() {
        val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
        val message = "fixture".encodeToByteArray()
        val der = signDeviceMessage(pair.private, message)
        val verifier = Signature.getInstance("SHA256withECDSA")
        verifier.initVerify(pair.public)
        verifier.update(message)
        assertTrue(verifier.verify(der))
        verifier.update("different".encodeToByteArray())
        assertFalse(verifier.verify(der))
    }
}
