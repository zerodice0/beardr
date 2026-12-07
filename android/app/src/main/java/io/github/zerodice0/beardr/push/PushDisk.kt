package io.github.zerodice0.beardr.push

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal class PushDisk(context: Context, changed: (PushBook) -> Unit) {
    private val file = AtomicFile(File(context.noBackupFilesDir, "push-v1.json"))
    val state = PushState(::read) { book -> write(book); changed(book) }

    private fun read(): PushBook {
        val envelope = try { JSONObject(file.readFully().decodeToString()) } catch (_: FileNotFoundException) { return PushBook() }
        return PushBookCodec.decode(open("state", envelope))
    }

    private fun write(book: PushBook) {
        val bytes = seal("state", PushBookCodec.encode(book)).toString().encodeToByteArray()
        val output = file.startWrite()
        try { output.write(bytes); file.finishWrite(output) }
        catch (error: Exception) { file.failWrite(output); throw error }
        check(file.readFully().contentEquals(bytes))
    }

    @Synchronized private fun key(create: Boolean): SecretKey {
        val alias = "beardr-push-v1"
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        check(create)
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
        }.generateKey()
    }

    fun seal(purpose: String, json: JSONObject): JSONObject = Cipher.getInstance("AES/GCM/NoPadding").run {
        init(Cipher.ENCRYPT_MODE, key(true))
        updateAAD("beardr:push-v1:$purpose".encodeToByteArray())
        val clear = json.toString().encodeToByteArray()
        try { JSONObject().put("iv", pushB64(iv)).put("data", pushB64(doFinal(clear))) } finally { clear.fill(0) }
    }

    fun open(purpose: String, json: JSONObject): JSONObject = Cipher.getInstance("AES/GCM/NoPadding").run {
        init(Cipher.DECRYPT_MODE, key(false), GCMParameterSpec(128, pushBytes(json.getString("iv"))))
        updateAAD("beardr:push-v1:$purpose".encodeToByteArray())
        val clear = doFinal(pushBytes(json.getString("data")))
        try { JSONObject(clear.decodeToString(throwOnInvalidSequence = true)) } finally { clear.fill(0) }
    }
}
