package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.AppSignature
import io.github.zerodice0.beardr.connection.GatewayFailure
import java.io.IOException
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlin.random.Random
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

internal class RelayRegistration(val id: String, val send: String, val manage: String) {
    init { require(AppSignature.hex(id, 32) && AppSignature.hex(send, 64) && AppSignature.hex(manage, 64)) }
}

internal class PushRegistration(val relay: RelayRegistration, val keys: PushKeys, val tokenHash: String)
internal enum class PushBlock {
    RELAY_UNAVAILABLE, DEVICE_REVOKED, UNSUPPORTED;

    companion object {
        fun from(failure: GatewayFailure): PushBlock? = when (failure.code) {
            "push_relay_unavailable" -> RELAY_UNAVAILABLE
            "app_auth_unsupported", "push_unsupported" -> UNSUPPORTED
            "unauthenticated", "app_repair_required", "device_key_unavailable" -> DEVICE_REVOKED
            else -> null
        }
    }
}

internal data class PushSlot(
    val hostId: String,
    val epoch: String = UUID.randomUUID().toString(),
    val registration: PushRegistration? = null,
    val linked: Boolean = false,
    val retryAt: Long = 0,
    val limited: Boolean = false,
    val nonces: Map<String, Long> = emptyMap(),
    val block: PushBlock? = null,
    val failures: Int = 0,
    val checkedAt: Long? = null,
    val sendRetryAt: Long? = null,
    val postUncertain: Boolean = false,
    val changes: Map<String, Long> = emptyMap(),
) {
    fun jobDueAt() = retryAt.takeIf { block == null && (!linked || retryAt > 0) }
}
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
        // FCM may deliver a delayed start after the completion, even with distinct nonces.
        val recent = current.changes.filterValues { it / 1_000_000 >= now - 690 }
        val changes = message.changedUs?.let {
            if (it <= (recent[message.tag] ?: 0L)) return
            recent + (message.tag to it)
        } ?: recent
        save(book.copy(slots = book.slots + (localId to current.copy(
            nonces = nonces + (message.nonce to now + 600), changes = changes))))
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
internal class RelayPostUncertain(cause: IOException? = null) : IOException("Relay registration outcome unknown", cause)
internal class RelayRemoved : IOException()
internal class PushConflict : IOException()

internal interface PushRelay {
    suspend fun register(token: String): RelayRegistration
    suspend fun patch(manage: String, token: String)
    suspend fun delete(manage: String)
}

internal data class RemotePushStatus(val state: String, val retryAt: Long?, val liveUpdates: Boolean? = null)

internal interface PushGateway {
    suspend fun state(): RemotePushStatus
    val liveUpdates: Boolean
    suspend fun put(registration: PushRegistration, liveUpdates: Boolean? = null)
    suspend fun delete()
}

internal class PushLifecycle(
    private val state: PushState,
    private val relay: PushRelay,
    private val now: () -> Long,
    private val keys: () -> PushKeys = { PushKeys.generate() },
    private val jitter: (Long) -> Long = { Random.nextLong(it + 1) },
) {
    private val locks = ConcurrentHashMap<String, Mutex>()
    private val cleanupLock = Mutex()
    private fun lock(localId: String) = locks.computeIfAbsent(localId) { Mutex() }

    suspend fun <T> serialized(localId: String, operation: suspend () -> T): T = lock(localId).withLock { operation() }

    suspend fun sync(localId: String, hostId: String, gateway: PushGateway, recentCheckOk: Boolean = false,
        connected: Boolean = false, token: suspend () -> String) = serialized(localId) {
        val slot = state.snapshot().slots[localId] ?: return@serialized
        val started = now()
        if (slot.hostId != hostId || slot.block != null) return@serialized
        val retryAfterConnection = connected && !slot.limited && !slot.postUncertain
        if (slot.retryAt > started && !retryAfterConnection) return@serialized
        if (recentCheckOk && slot.linked && slot.retryAt == 0L &&
            slot.checkedAt?.let { started - it in 0 until 900 } == true) return@serialized
        val epoch = slot.epoch
        fun current() = state.snapshot().slots[localId]?.takeIf { it.epoch == epoch }
        fun update(action: (PushSlot) -> PushSlot) = state.update(localId, epoch, action = action)
        fun nextFailure(it: PushSlot): PushSlot {
            val failures = (it.failures + 1).coerceAtMost(7)
            val ceiling = (60L shl (failures - 1)).coerceAtMost(3600)
            return it.copy(retryAt = now() + ceiling / 2 + jitter(ceiling / 2), limited = false,
                failures = failures, postUncertain = false)
        }
        fun success(it: PushSlot, sendRetryAt: Long? = null) = it.copy(linked = true, retryAt = 0, limited = false,
            failures = 0, checkedAt = now(), sendRetryAt = sendRetryAt?.takeIf { retry -> retry > now() }, postUncertain = false)
        try {
            val remote = gateway.state()
            if (slot.linked && remote.state != "linked" &&
                !update { it.copy(registration = null, linked = false, nonces = emptyMap()) }) return@serialized
            if (current() == null) return@serialized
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
            // Older gateways reject unknown PUT fields. Negotiate only when GET advertised support.
            val liveUpdates = remote.liveUpdates?.let { gateway.liveUpdates }
            if (registration != null && current()?.linked == true) {
                if (remote.liveUpdates != liveUpdates) gateway.put(registration, liveUpdates)
                update { success(it, remote.retryAt) }
                return@serialized
            }
            if (registration == null) {
                val newKeys = keys()
                // Persist the hold before sending: a crash could lose the response to a committed POST.
                if (!update { it.copy(retryAt = now() + 86_400, limited = false, postUncertain = true) }) return@serialized
                registration = withContext(NonCancellable) {
                    // Durably keep either the link candidate or its cleanup token.
                    val newRelay = relay.register(fcmToken)
                    val created = PushRegistration(newRelay, newKeys, hash)
                    if (state.update(localId, epoch, newRelay.manage) {
                            it.copy(registration = created, retryAt = 0, postUncertain = false)
                        }) created else null
                } ?: return@serialized
            }
            if (current() == null) return@serialized
            gateway.put(registration, liveUpdates)
            update { success(it) }
        } catch (error: CancellationException) {
            throw error
        } catch (limit: RegistrationLimited) {
            update { it.copy(retryAt = now() + limit.seconds.coerceIn(1, 86_400), limited = true, postUncertain = false) }
        } catch (_: RelayPostUncertain) {
            // The Worker may have consumed a daily registration. Leave the persisted hold in place.
        } catch (_: PushConflict) {
            update { nextFailure(it.copy(registration = null, linked = false, nonces = emptyMap())) }
        } catch (error: IOException) {
            val block = (error as? GatewayFailure)?.let(PushBlock::from)
            if (block != null) update { it.copy(registration = null, linked = false, nonces = emptyMap(),
                retryAt = 0, limited = false, block = block, postUncertain = false) }
            else update(::nextFailure)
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
