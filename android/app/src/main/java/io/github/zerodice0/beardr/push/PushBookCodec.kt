package io.github.zerodice0.beardr.push

import org.json.JSONObject

internal object PushBookCodec {
    fun decode(json: JSONObject): PushBook {
        val slots = json.getJSONObject("slots")
        return PushBook(slots.keys().asSequence().associateWith { localId ->
            val slot = slots.getJSONObject(localId)
            val registration = slot.optJSONObject("registration")?.let {
                PushRegistration(RelayRegistration(it.getString("id"), it.getString("send"), it.getString("manage")),
                    PushKeys(pushBytes(it.getString("public")), pushBytes(it.getString("private")), pushBytes(it.getString("auth"))),
                    it.getString("tokenHash"))
            }
            PushSlot(slot.getString("hostId"), slot.getString("epoch"), registration, slot.getBoolean("linked"),
                slot.getLong("retryAt"), slot.getBoolean("limited"), slot.getJSONObject("nonces").longs(),
                PushBlock.entries.firstOrNull { it.name == slot.optString("block") },
                // A check made by an older app has not verified standard delivery yet.
                slot.optInt("failures").coerceIn(0, 7), slot.optLong("standardDeliveryCheckedAt").takeIf { slot.has("standardDeliveryCheckedAt") },
                slot.optLong("sendRetryAt").takeIf { slot.has("sendRetryAt") }, slot.optBoolean("postUncertain"),
                slot.optJSONObject("changes")?.longs().orEmpty())
        }, json.getJSONObject("cleanup").longs())
    }

    private fun JSONObject.longs() = keys().asSequence().associateWith(::getLong)

    fun encode(book: PushBook): JSONObject {
        val slots = JSONObject()
        for ((localId, slot) in book.slots) {
            val registration = slot.registration?.let {
                JSONObject().put("id", it.relay.id).put("send", it.relay.send).put("manage", it.relay.manage)
                    .put("public", pushB64(it.keys.publicPoint)).put("private", pushB64(it.keys.privateDer))
                    .put("auth", pushB64(it.keys.auth)).put("tokenHash", it.tokenHash)
            }
            slots.put(localId, JSONObject().put("hostId", slot.hostId).put("epoch", slot.epoch).put("registration", registration)
                .put("linked", slot.linked).put("retryAt", slot.retryAt).put("limited", slot.limited).put("nonces", JSONObject(slot.nonces))
                .put("block", slot.block?.name).put("failures", slot.failures).put("standardDeliveryCheckedAt", slot.checkedAt).put("sendRetryAt", slot.sendRetryAt).put("postUncertain", slot.postUncertain)
                .put("changes", JSONObject(slot.changes)))
        }
        return JSONObject().put("slots", slots).put("cleanup", JSONObject(book.cleanup))
    }
}
