package dev.animus.android

import android.content.Context
import android.util.Log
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
        callback: StreamCallback,
    ): String

    @JvmStatic
    external fun nativeShutdown()

    suspend fun start(
        appContext: Context,
        keyPath: String,
        relayUrl: String = "",
    ): Result<String> =
        withContext(Dispatchers.IO) {
            runCatching {
                val raw = nativeStart(appContext.applicationContext, keyPath, relayUrl)
                Log.i("AnimusIroh", "start -> $raw")
                val resp = JSONObject(raw)
                if (!resp.optBoolean("ok", false)) {
                    error(resp.optString("error", "Failed to start Iroh node"))
                }
                resp.getJSONObject("data").getString("endpoint_id")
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
        onEvent: (JSONObject) -> Unit,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val raw = nativeChatStream(peerEndpointId, directAddr, characterId, content) { line ->
                runCatching { JSONObject(line) }.getOrNull()?.let(onEvent)
            }
            val resp = JSONObject(raw)
            if (!resp.optBoolean("ok", false)) {
                error(resp.optString("error", "Chat stream failed"))
            }
        }
    }
}
