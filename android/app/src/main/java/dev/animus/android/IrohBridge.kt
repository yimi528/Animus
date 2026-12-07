package dev.animus.android

import android.content.Context
import android.util.Log
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

fun interface StreamCallback {
    fun onEvent(eventJson: String)
}

object IrohBridge {
    init {
        System.loadLibrary("animus_iroh")
    }

    @JvmStatic
    private external fun nativeStart(
        appContext: Context,
        keyPath: String,
        relayUrl: String,
    ): String

    @JvmStatic
    private external fun nativeClientCall(
        peerEndpointId: String,
        directAddr: String,
        action: String,
        payloadJson: String,
    ): String

    @JvmStatic
    private external fun nativeChatStream(
        peerEndpointId: String,
        directAddr: String,
        characterId: String,
        content: String,
        requestId: String,
        callback: StreamCallback,
    ): String

    @JvmStatic
    private external fun nativeShutdown()

    private val lifecycle = Mutex()
    private var users = 0

    // A foreground chat and a scheduled retry may share the same native endpoint.
    suspend fun <T> withEndpoint(context: Context, keyPath: String, relayUrl: String, block: suspend (String) -> T): T {
        var acquired = false
        try {
            val id = withContext(Dispatchers.IO) {
                lifecycle.withLock {
                    val raw = nativeStart(context.applicationContext, keyPath, relayUrl)
                    Log.i("AnimusIroh", "start -> $raw")
                    val resp = JSONObject(raw)
                    check(resp.optBoolean("ok")) { resp.optString("error", "Failed to start Iroh node") }
                    val endpoint = resp.getJSONObject("data").getString("endpoint_id")
                    users++
                    acquired = true
                    endpoint
                }
            }
            return block(id)
        } finally {
            if (acquired) withContext(NonCancellable + Dispatchers.IO) {
                lifecycle.withLock {
                    if (--users == 0) nativeShutdown()
                }
            }
        }
    }

    suspend fun clientCall(
        peerEndpointId: String,
        action: String,
        payload: JSONObject = JSONObject(),
        directAddr: String = "",
    ): Result<JSONObject> = withContext(Dispatchers.IO) {
        runCatching {
            val raw = nativeClientCall(peerEndpointId, directAddr, action, payload.toString())
            Log.i("AnimusIroh", "call($action) -> ${raw.take(400)}")
            val resp = JSONObject(raw)
            if (!resp.optBoolean("ok", false)) {
                error(resp.optString("error", "P2P request failed"))
            }
            resp.optJSONObject("data") ?: JSONObject()
        }
    }

    suspend fun chatStream(
        peerEndpointId: String,
        characterId: String,
        content: String,
        directAddr: String = "",
        requestId: String = "",
        onEvent: (JSONObject) -> Unit,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val raw = nativeChatStream(peerEndpointId, directAddr, characterId, content, requestId) { line ->
                runCatching { JSONObject(line) }.getOrNull()?.let(onEvent)
            }
            val resp = JSONObject(raw)
            if (!resp.optBoolean("ok", false)) {
                error(resp.optString("error", "Chat stream failed"))
            }
        }
    }
}
