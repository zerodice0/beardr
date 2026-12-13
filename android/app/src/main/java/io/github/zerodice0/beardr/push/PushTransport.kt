package io.github.zerodice0.beardr.push

import io.github.zerodice0.beardr.connection.Gateway
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject

internal class GatewayPushTransport(
    private val gateway: Gateway,
    override val liveUpdates: Boolean = supportsLiveUpdates(android.os.Build.VERSION.SDK_INT),
) : PushGateway {
    override suspend fun state() = checkNotNull(gateway.pushRegistration("GET"))
    override suspend fun put(registration: PushRegistration, liveUpdates: Boolean?) {
        gateway.pushRegistration("PUT", JSONObject().put("registration_id", registration.relay.id)
            .put("send_token", registration.relay.send).put("p256dh", pushB64(registration.keys.publicPoint))
            .put("auth", pushB64(registration.keys.auth)).put("live_updates", liveUpdates))
    }
    override suspend fun delete() { gateway.pushRegistration("DELETE") }
}

internal class HttpPushRelay(origin: HttpUrl, transport: OkHttpClient = OkHttpClient()) : PushRelay {
    init { require(origin.isHttps && origin.encodedPath == "/" && origin.query == null && origin.fragment == null &&
        origin.username.isEmpty() && origin.password.isEmpty()) }
    private class RegistrationAttempt {
        var mayHaveBeenSent = false
    }

    private val endpoint = checkNotNull(origin.resolve("/v1/registrations"))
    private val http = transport.newBuilder().followRedirects(false).followSslRedirects(false)
        .retryOnConnectionFailure(false).callTimeout(10, TimeUnit.SECONDS).addNetworkInterceptor { chain ->
            // Network interceptors run after DNS, connection and TLS succeed, before sending the request.
            chain.request().tag(RegistrationAttempt::class.java)?.mayHaveBeenSent = true
            // These requests must not be repeated by OkHttp after an ambiguous response.
            val result = chain.proceed(chain.request())
            if (result.code == 503 && result.header("Retry-After") == "0") result.newBuilder().removeHeader("Retry-After").build()
            else result
        }.build()

    override suspend fun register(token: String): RelayRegistration = withContext(Dispatchers.IO) {
        val attempt = RegistrationAttempt()
        val request = Request.Builder().url(endpoint).post(tokenBody(token)).tag(RegistrationAttempt::class.java, attempt).build()
        val result = try {
            http.newCall(request).execute().use { response ->
                Triple(response.code, response.header("Retry-After"), jsonBody(response))
            }
        } catch (error: IOException) {
            if (attempt.mayHaveBeenSent) throw RelayPostUncertain(error)
            throw error
        }
        val (code, retryAfter, json) = result
        val error = json?.opt("error") as? String
        when {
            code == 201 -> {
                if (json == null) throw RelayPostUncertain()
                try {
                    RelayRegistration(json.getString("registration_id"), json.getString("send_token"), json.getString("manage_token"))
                } catch (_: org.json.JSONException) {
                    throw RelayPostUncertain()
                } catch (_: IllegalArgumentException) {
                    throw RelayPostUncertain()
                }
            }
            code == 429 && error == "registration_limited" ->
                throw RegistrationLimited(retryAfter?.toLongOrNull()?.takeIf { it > 0 } ?: 86_400)
            code in 400..599 && !error.isNullOrBlank() -> throw IOException("Relay declined registration")
            else -> throw RelayPostUncertain()
        }
    }

    private fun tokenBody(token: String) =
        JSONObject().put("fcm_token", token).toString().toRequestBody("application/json".toMediaType())

    private fun jsonBody(response: okhttp3.Response): JSONObject? {
        val body = response.peekBody(4097).string().takeIf { it.length <= 4096 } ?: return null
        return try { JSONObject(body) } catch (_: org.json.JSONException) { null }
    }

    private suspend fun request(method: String, manage: String, token: String?) = withContext(Dispatchers.IO) {
        val request = Request.Builder().url(endpoint).method(method, token?.let(::tokenBody))
            .header("Authorization", "Bearer $manage").build()
        http.newCall(request).execute().use { response ->
            if (response.code == 204) return@withContext
            if (method == "PATCH" && response.code == 401 && jsonBody(response)?.opt("error") == "invalid_token" &&
                response.headers("WWW-Authenticate") == listOf("Bearer")) throw RelayRemoved()
            throw IOException("Relay request failed")
        }
    }
    override suspend fun patch(manage: String, token: String) { request("PATCH", manage, token) }
    override suspend fun delete(manage: String) { request("DELETE", manage, null) }
}
