package io.github.zerodice0.beardr.storage

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.ProviderException
import java.security.Signature
import java.security.spec.ECGenParameterSpec

interface DeviceSigner {
    /** DER-encoded SubjectPublicKeyInfo; not a gateway wire format. */
    fun publicKey(): ByteArray
    /** Signs caller-defined bytes with SHA-256/ECDSA; gateway canonicalization is not defined here. */
    fun sign(message: ByteArray): ByteArray
}

class DeviceSigningKey : DeviceSigner {
    private val alias = "beardr-device-ec-v1"

    @Synchronized override fun publicKey(): ByteArray = entry().certificate.publicKey.encoded

    @Synchronized override fun sign(message: ByteArray): ByteArray = signDeviceMessage(entry().privateKey, message)

    private fun entry(): KeyStore.PrivateKeyEntry {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getEntry(alias, null) as? KeyStore.PrivateKeyEntry)?.let { return it }
        generateWithStrongBoxFallback(Build.VERSION.SDK_INT >= 28, ::generate)
        return store.getEntry(alias, null) as KeyStore.PrivateKeyEntry
    }

    private fun generate(strongBox: Boolean) {
        val spec = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            .setDigests(KeyProperties.DIGEST_SHA256)
        if (strongBox && Build.VERSION.SDK_INT >= 28) spec.setIsStrongBoxBacked(true)
        KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore").apply {
            initialize(spec.build())
            generateKeyPair()
        }
    }
}

internal fun generateWithStrongBoxFallback(strongBoxSupported: Boolean, generate: (Boolean) -> Unit) {
    if (strongBoxSupported) {
        try { generate(true); return } catch (_: ProviderException) { /* Retry without requiring StrongBox. */ }
    }
    generate(false)
}

internal fun signDeviceMessage(key: PrivateKey, message: ByteArray): ByteArray = Signature.getInstance("SHA256withECDSA").run {
    initSign(key)
    update(message)
    sign()
}
