package io.github.zerodice0.beardr.overview

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import io.github.zerodice0.beardr.connection.Pane
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal data class OverviewBook(val items: List<OverviewStored> = emptyList(), val events: List<WorkingHint> = emptyList())

internal class OverviewDisk(context: Context) {
    private val file = AtomicFile(File(context.noBackupFilesDir, "overview-v1.json"))
    private val alias = "beardr-overview-v1"
    private val base64 = Base64.getUrlEncoder().withoutPadding()
    private val decoder = Base64.getUrlDecoder()

    fun read(): OverviewBook = runCatching {
        decodeOverviewBook(open("state", file.readFully().decodeToString()))
    }.getOrElse { OverviewBook() }

    fun write(items: Collection<OverviewStored>, events: Collection<WorkingHint>) {
        if (items.isEmpty() && events.isEmpty()) { file.delete(); return }
        val bytes = seal("state", encodeOverviewBook(items, events)).encodeToByteArray()
        val output = file.startWrite()
        try { output.write(bytes); file.finishWrite(output) }
        catch (error: Exception) { file.failWrite(output); throw error }
        check(file.readFully().contentEquals(bytes))
    }

    fun discard() { file.delete() }

    fun sealList(): String = seal("list", JSONObject().put("list", true))
    fun opensList(raw: String): Boolean = open("list", raw).getBoolean("list")

    fun sealTarget(target: OverviewTarget): String = seal("row", encodeBinding(target.binding)
        .put("machine", target.machine).put("pane", target.pane).put("terminal", target.terminal))

    fun openTarget(raw: String): OverviewTarget = open("row", raw).let {
        OverviewTarget(decodeBinding(it), it.getString("machine"), it.getString("pane"), it.getString("terminal"))
    }

    @Synchronized private fun key(create: Boolean): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        check(create)
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
        }.generateKey()
    }

    private fun seal(purpose: String, json: JSONObject): String = Cipher.getInstance("AES/GCM/NoPadding").run {
        init(Cipher.ENCRYPT_MODE, key(true))
        updateAAD("beardr:overview-v1:$purpose".encodeToByteArray())
        val clear = json.toString().encodeToByteArray()
        try { base64.encodeToString(iv) + "." + base64.encodeToString(doFinal(clear)) } finally { clear.fill(0) }
    }

    private fun open(purpose: String, raw: String): JSONObject = Cipher.getInstance("AES/GCM/NoPadding").run {
        val iv = decoder.decode(raw.substringBefore('.'))
        require(iv.size == 12)
        init(Cipher.DECRYPT_MODE, key(false), GCMParameterSpec(128, iv))
        updateAAD("beardr:overview-v1:$purpose".encodeToByteArray())
        val clear = doFinal(decoder.decode(raw.substringAfter('.')))
        try { JSONObject(clear.decodeToString(throwOnInvalidSequence = true)) } finally { clear.fill(0) }
    }
}

internal fun encodeOverviewBook(items: Collection<OverviewStored>, events: Collection<WorkingHint>): JSONObject = JSONObject()
    .put("items", JSONArray(items.map(::encodeStored)))
    .put("events", JSONArray(events.map { event ->
        encodeBinding(event.binding).put("machine", event.machine).put("pane", event.pane)
            .put("observed", event.observedUs).put("received", event.receivedAtMs).put("working", event.working)
    }))

internal fun decodeOverviewBook(json: JSONObject): OverviewBook {
    val items = json.getJSONArray("items")
    val events = json.optJSONArray("events") ?: JSONArray()
    return OverviewBook(List(items.length()) { decodeStored(items.getJSONObject(it)) }, List(events.length()) {
        val item = events.getJSONObject(it)
        WorkingHint(decodeBinding(item), item.getString("machine"), item.getString("pane"), item.getLong("observed"),
            item.getLong("received"), item.getBoolean("working"))
    })
}

private fun encodeBinding(binding: OverviewBinding) = JSONObject().put("profile", binding.profile)
    .put("registration", binding.registration).put("gateway", binding.gatewayId)
private fun decodeBinding(json: JSONObject) = OverviewBinding(json.getString("profile"), json.getString("registration"),
    json.optString("gateway").ifEmpty { null })
private fun encodeStored(item: OverviewStored): JSONObject = encodeBinding(item.binding)
    .put("capable", item.capable).put("issue", item.issue?.name).apply {
        item.sample?.let { sample ->
            put("sample", JSONObject().put("checked", sample.checkedAtMs).put("observed", sample.observedUs)
                .put("until", sample.validUntilMs).put("remote", JSONObject(sample.remoteUs))
                .put("known", JSONArray(sample.knownMachines.toList())).put("retained", JSONObject(sample.retainedAtMs))
            .put("unknown", sample.unknownMachines).put("panes", JSONArray(sample.panes.map(::encodePane))))
        }
    }
private fun decodeStored(json: JSONObject): OverviewStored = OverviewStored(decodeBinding(json), json.getBoolean("capable"),
    json.optJSONObject("sample")?.let { sample ->
        val panes = sample.getJSONArray("panes")
        val remote = sample.getJSONObject("remote")
        val known = sample.optJSONArray("known")
        val knownMachines = if (known == null) remote.keys().asSequence().toSet() + "local"
            else (0 until known.length()).mapTo(mutableSetOf(), known::getString)
        OverviewSample(List(panes.length()) { decodePane(panes.getJSONObject(it)) }, sample.getInt("unknown"),
            sample.getLong("checked"), sample.optLong("observed").takeIf { it > 0 },
            remote.keys().asSequence().associateWith(remote::getLong), sample.getLong("until"), knownMachines, retainedAtMs = sample.optJSONObject("retained")?.let { retained ->
                retained.keys().asSequence().associateWith { retained.getLong(it) }
            }.orEmpty())
    }, json.optString("issue").takeIf { it.isNotEmpty() }?.let(OverviewIssue::valueOf))
private fun encodePane(pane: Pane) = JSONObject().put("host", pane.host).put("terminal", pane.terminal).put("id", pane.id)
    .put("label", pane.label).put("machine", pane.machine).put("workspace", pane.workspace).put("project", pane.project)
    .put("agent", pane.agent).put("status", pane.agentStatus).put("change", pane.stateChange)
private fun decodePane(json: JSONObject) = Pane(json.getString("host"), json.getString("terminal"), json.getString("label"),
    json.getString("id"), machine = json.getString("machine"), workspace = json.getString("workspace"),
    project = json.getString("project"), agent = json.getString("agent"), agentStatus = json.getString("status"),
    stateChange = json.getLong("change"))
