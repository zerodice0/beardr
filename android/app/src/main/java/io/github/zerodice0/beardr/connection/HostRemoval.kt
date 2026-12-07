package io.github.zerodice0.beardr.connection

import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

internal enum class HostRemoval { REVOKED, UNCONFIRMED, LOCAL_FAILURE }

/** [revoke] must be cancellable; a lost response must not delay local deletion. */
internal suspend fun removeHostCredentials(
    revoke: suspend () -> Unit,
    remove: () -> Unit,
    timeoutMillis: Long = 3_000,
): HostRemoval {
    val localRemoved: Boolean
    val serverConfirmed = try {
        withTimeoutOrNull(timeoutMillis) { revoke(); true } ?: false
    } catch (failure: GatewayFailure) {
        // Local restore failures have no HTTP status. Do not mistake them for a server rejection.
        failure.httpStatus == 401 && failure.code == "unauthenticated"
    } catch (_: IOException) {
        false
    } finally {
        // The user confirmed deletion even if the activity is destroyed while the request is in flight.
        localRemoved = withContext(NonCancellable + Dispatchers.IO) { runCatching(remove).isSuccess }
    }
    return when {
        !localRemoved -> HostRemoval.LOCAL_FAILURE
        serverConfirmed -> HostRemoval.REVOKED
        else -> HostRemoval.UNCONFIRMED
    }
}
