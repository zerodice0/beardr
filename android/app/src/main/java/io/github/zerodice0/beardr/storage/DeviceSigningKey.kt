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
    fun delete() = Unit
}

internal class DeviceKeyAliasExists : IllegalStateException()

internal class DeviceSigningKey(hostId: String) : DeviceSigner {
    private val alias = "beardr-device-ec-v2-$hostId"

    init { require(hostId.matches(Regex("[a-f0-9]{32}"))) }

    private fun keyStore() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    @Synchronized override fun delete() { keyStore().deleteEntry(alias) }

    @Synchronized override fun publicKey(): ByteArray = entry().certificate.publicKey.encoded

    @Synchronized override fun sign(message: ByteArray): ByteArray = signDeviceMessage(entry().privateKey, message)

    private fun entry(): KeyStore.PrivateKeyEntry =
        checkNotNull(keyStore().getEntry(alias, null) as? KeyStore.PrivateKeyEntry)

    companion object {
        @Synchronized fun create(hostId: String): DeviceSigningKey {
            val key = DeviceSigningKey(hostId)
            if (key.keyStore().containsAlias(key.alias)) throw DeviceKeyAliasExists()
            try {
                generateWithStrongBoxFallback(Build.VERSION.SDK_INT >= 28, key::generate)
            } catch (error: Exception) {
                runCatching { key.delete() }
                throw error
            }
            return key
        }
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
