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

internal class GatewayPushTransport(private val gateway: Gateway) : PushGateway {
    override suspend fun state() = checkNotNull(gateway.pushRegistration("GET"))
    override suspend fun put(registration: PushRegistration) {
        gateway.pushRegistration("PUT", JSONObject().put("registration_id", registration.relay.id)
            .put("send_token", registration.relay.send).put("p256dh", pushB64(registration.keys.publicPoint))
            .put("auth", pushB64(registration.keys.auth)))
    }
    override suspend fun delete() { gateway.pushRegistration("DELETE") }
}

internal class HttpPushRelay(origin: HttpUrl, transport: OkHttpClient = OkHttpClient()) : PushRelay {
    init { require(origin.isHttps && origin.encodedPath == "/" && origin.query == null && origin.fragment == null &&
        origin.username.isEmpty() && origin.password.isEmpty()) }
    private val endpoint = checkNotNull(origin.resolve("/v1/registrations"))
    private val http = transport.newBuilder().followRedirects(false).followSslRedirects(false)
        .retryOnConnectionFailure(false).callTimeout(10, TimeUnit.SECONDS).addNetworkInterceptor { chain ->
            // These requests must not be repeated by OkHttp after an ambiguous response.
            val result = chain.proceed(chain.request())
            if (result.code == 503 && result.header("Retry-After") == "0") result.newBuilder().removeHeader("Retry-After").build()
            else result
        }.build()

    private suspend fun request(method: String, manage: String?, token: String?): JSONObject? = withContext(Dispatchers.IO) {
        val body = token?.let { JSONObject().put("fcm_token", it).toString().toRequestBody("application/json".toMediaType()) }
        val req = Request.Builder().url(endpoint).method(method, body).apply { if (manage != null) header("Authorization", "Bearer $manage") }
        http.newCall(req.build()).execute().use { response ->
            if (method != "POST" && response.code == 204) return@withContext null
            val json = runCatching {
                JSONObject(response.peekBody(4097).string().takeIf { it.length <= 4096 } ?: "")
            }.getOrNull()
            val error = json?.opt("error") as? String
            if (method == "POST" && response.code == 201 && json != null) return@withContext json
            if (method == "POST" && response.code == 429 && error == "registration_limited") {
                throw RegistrationLimited(response.header("Retry-After")?.toLongOrNull()?.takeIf { it > 0 } ?: 86400)
            }
            if (method == "PATCH" && response.code == 401 && error == "invalid_token" &&
                response.headers("WWW-Authenticate") == listOf("Bearer")) throw RelayRemoved()
            throw IOException("Relay request failed")
        }
    }

    override suspend fun register(token: String): RelayRegistration {
        val json = request("POST", null, token) ?: throw IOException("Missing relay registration")
        return runCatching { RelayRegistration(json.getString("registration_id"), json.getString("send_token"), json.getString("manage_token")) }
            .getOrElse { throw IOException("Invalid relay registration") }
    }
    override suspend fun patch(manage: String, token: String) { request("PATCH", manage, token) }
    override suspend fun delete(manage: String) { request("DELETE", manage, null) }
}
