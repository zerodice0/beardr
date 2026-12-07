package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.AppSignature
import java.io.IOException
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

internal class RelayRegistration(val id: String, val send: String, val manage: String) {
    init { require(AppSignature.hex(id, 32) && AppSignature.hex(send, 64) && AppSignature.hex(manage, 64)) }
}

internal class PushRegistration(val relay: RelayRegistration, val keys: PushKeys, val tokenHash: String)
internal data class PushSlot(
    val hostId: String,
    val epoch: String = UUID.randomUUID().toString(),
    val registration: PushRegistration? = null,
    val linked: Boolean = false,
    val retryAt: Long = 0,
    val limited: Boolean = false,
    val nonces: Map<String, Long> = emptyMap(),
)
internal data class PushBook(val slots: Map<String, PushSlot> = emptyMap(), val cleanup: Map<String, Long> = emptyMap())

internal class PushState(private val read: () -> PushBook, private val save: (PushBook) -> Unit) {
    @Synchronized fun snapshot() = read()

    @Synchronized fun change(action: (PushBook) -> PushBook) {
        val before = read()
        val after = action(before)
        if (before != after) save(after)
    }

    fun enable(localId: String, hostId: String) = change { book ->
        val old = book.slots[localId]
        if (old?.hostId == hostId) book else book.without(localId) { old }.let {
            it.copy(slots = it.slots + (localId to PushSlot(hostId)))
        }
    }

    fun disable(localId: String) = change { book -> book.without(localId) { book.slots[it] } }

    private fun PushBook.without(localId: String, readSlot: (String) -> PushSlot?): PushBook {
        val manage = readSlot(localId)?.registration?.relay?.manage
        return copy(slots = slots - localId, cleanup = if (manage == null) cleanup else cleanup + (manage to 0L))
    }

    fun update(localId: String, epoch: String, staleToken: String? = null, action: (PushSlot) -> PushSlot): Boolean {
        var updated = false
        change { book ->
            val old = book.slots[localId]
            if (old?.epoch == epoch) {
                updated = true
                val next = action(old)
                val manage = old.registration?.relay?.manage
                book.copy(slots = book.slots + (localId to next), cleanup =
                    if (manage != null && manage != next.registration?.relay?.manage) book.cleanup + (manage to 0L) else book.cleanup)
            } else if (staleToken == null) book else book.copy(cleanup = book.cleanup + (staleToken to 0L))
        }
        return updated
    }

    // The final epoch check, nonce commit and display share the lock with disable/removal.
    @Synchronized fun accept(localId: String, slot: PushSlot, message: PushMessage, now: Long, display: () -> Unit) {
        val book = read()
        val current = book.slots[localId] ?: return
        if (!current.linked || current.epoch != slot.epoch || current.registration?.relay?.id != slot.registration?.relay?.id) return
        val nonces = current.nonces.filterValues { it > now }
        if (message.nonce in nonces) return
        save(book.copy(slots = book.slots + (localId to current.copy(nonces = nonces + (message.nonce to now + 600)))))
        display()
    }
}

internal fun receivePush(state: PushState, id: String, ciphertext: String, now: Long, display: (String, PushSlot, PushMessage) -> Unit) {
    if (!AppSignature.hex(id, 32)) return
    val (localId, slot) = state.snapshot().slots.entries.singleOrNull { (_, slot) ->
        slot.linked && slot.registration?.relay?.id == id
    } ?: return
    val message = runCatching { PushMessage.parse(slot.registration!!.keys.decrypt(ciphertext), slot.hostId, now) }.getOrNull() ?: return
    state.accept(localId, slot, message, now) { display(localId, slot, message) }
}

internal class RegistrationLimited(val seconds: Long) : IOException()
internal class RelayRemoved : IOException()
internal class PushConflict : IOException()

internal interface PushRelay {
    suspend fun register(token: String): RelayRegistration
    suspend fun patch(manage: String, token: String)
    suspend fun delete(manage: String)
}

internal interface PushGateway {
    suspend fun state(): String
    suspend fun put(registration: PushRegistration)
    suspend fun delete()
}

internal class PushLifecycle(
    private val state: PushState,
    private val relay: PushRelay,
    private val now: () -> Long,
    private val keys: () -> PushKeys = { PushKeys.generate() },
) {
    private val locks = ConcurrentHashMap<String, Mutex>()
    private val cleanupLock = Mutex()
    private fun lock(localId: String) = locks.computeIfAbsent(localId) { Mutex() }

    suspend fun <T> serialized(localId: String, operation: suspend () -> T): T = lock(localId).withLock { operation() }

    suspend fun sync(localId: String, hostId: String, gateway: PushGateway, token: suspend () -> String) = serialized(localId) {
        val slot = state.snapshot().slots[localId] ?: return@serialized
        if (slot.hostId != hostId || slot.retryAt > now()) return@serialized
        val epoch = slot.epoch
        fun current() = state.snapshot().slots[localId]?.takeIf { it.epoch == epoch }
        fun update(action: (PushSlot) -> PushSlot) = state.update(localId, epoch, action = action)
        try {
            val fcmToken = token()
            val hash = pushB64(MessageDigest.getInstance("SHA-256").digest(fcmToken.encodeToByteArray()))
            var registration = current()?.registration
            if (registration != null && registration.tokenHash != hash) {
                try {
                    relay.patch(registration.relay.manage, fcmToken)
                    registration = PushRegistration(registration.relay, registration.keys, hash)
                    if (!update { it.copy(registration = registration) }) return@serialized
                } catch (_: RelayRemoved) {
                    if (!update { it.copy(registration = null, linked = false, nonces = emptyMap()) }) return@serialized
                    registration = null
                }
            }
            if (current() == null) return@serialized
            if (registration != null && slot.linked) {
                val remote = gateway.state()
                if (remote == "linked") {
                    update { it.copy(retryAt = 0, limited = false) }
                    return@serialized
                }
                // If the Gateway lost its link, the old relay capability may already be revoked.
                if (!update { it.copy(registration = null, linked = false, nonces = emptyMap()) }) return@serialized
                registration = null
            }
            if (registration == null) {
                val newKeys = keys()
                if (current() == null) return@serialized
                registration = withContext(NonCancellable) {
                    // Once the relay replies, durably keep either the link candidate or its cleanup token.
                    val newRelay = relay.register(fcmToken)
                    val created = PushRegistration(newRelay, newKeys, hash)
                    if (state.update(localId, epoch, newRelay.manage) { it.copy(registration = created) }) created else null
                } ?: return@serialized
            }
            if (current() == null) return@serialized
            gateway.put(registration)
            update { it.copy(linked = true, retryAt = 0, limited = false) }
        } catch (error: CancellationException) {
            throw error
        } catch (limit: RegistrationLimited) {
            update { it.copy(retryAt = now() + limit.seconds.coerceIn(1, 86400), limited = true) }
        } catch (_: PushConflict) {
            update { it.copy(registration = null, linked = false, nonces = emptyMap(), retryAt = now() + 60, limited = false) }
        } catch (_: IOException) {
            // A network/platform failure does not invalidate an existing registration.
            update { it.copy(retryAt = now() + 60, limited = false) }
        }
    }

    suspend fun cleanup() = cleanupLock.withLock {
        for ((manage, retryAt) in state.snapshot().cleanup) {
            if (retryAt > now()) continue
            val complete = try { relay.delete(manage); true } catch (_: IOException) { false }
            state.change { book -> book.copy(cleanup = if (complete) book.cleanup - manage else book.cleanup + (manage to now() + 900)) }
        }
    }
}
