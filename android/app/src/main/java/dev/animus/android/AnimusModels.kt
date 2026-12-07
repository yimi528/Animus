package dev.animus.android

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

data class PairedHost(
    val endpointId: String,
    val label: String,
    val directAddr: String = "",
    val relayUrl: String = "",
)

data class CharacterItem(
    val characterId: String,
    val displayName: String,
    val model: String,
    val baseInstructions: String,
    val soulPreview: String = "",
)

data class ChatMessage(
    val id: String,
    val role: String, // "user" | "assistant" | "trigger"
    val content: String,
    val reasoning: String = "",
    val occurredAt: Long = 0L,
    val isStreaming: Boolean = false,
)

data class MemoryLayerState(
    val content: String = "",
    val revision: Int = 0,
)

data class MemorySnapshot(
    val soul: MemoryLayerState = MemoryLayerState(),
    val userLongTerm: MemoryLayerState = MemoryLayerState(),
    val userRecent: MemoryLayerState = MemoryLayerState(),
)

data class PendingChat(val id: String, val text: String)
data class ChatDestination(val host: String, val character: String)

class NodePrefs(context: Context) {
    private val prefs = context.getSharedPreferences("animus_node_prefs", Context.MODE_PRIVATE)

    private fun pendingKey(host: String, character: String) = "pending_chat:" + JSONArray().put(host).put(character)

    fun pendingDestinations(): Map<String, ChatDestination> =
        prefs.all.entries.filter { it.key.startsWith("pending_chat:") }.associate {
            val message = JSONObject(it.value as String)
            message.getString("id") to ChatDestination(message.getString("host"), message.getString("character"))
        }

    fun pendingChat(host: String, character: String): PendingChat? {
        val raw = prefs.getString(pendingKey(host, character), null) ?: return null
        val json = JSONObject(raw)
        return PendingChat(json.getString("id"), json.getString("text"))
    }

    fun savePending(host: String, character: String, message: PendingChat): Boolean {
        val json = JSONObject().put("id", message.id).put("text", message.text)
            .put("host", host).put("character", character)
        return prefs.edit().putString(pendingKey(host, character), json.toString()).commit()
    }

    fun markAccepted(id: String) {
        prefs.edit().putBoolean("accepted:$id", true).apply()
    }

    fun accepted(id: String) = prefs.getBoolean("accepted:$id", false)

    fun clearPending(host: String, character: String, id: String) {
        if (pendingChat(host, character)?.id == id) {
            prefs.edit().remove(pendingKey(host, character)).remove("accepted:$id").commit()
        }
    }

    fun loadHosts(): List<PairedHost> {
        val raw = prefs.getString("hosts", "[]") ?: "[]"
        val arr = runCatching { JSONArray(raw) }.getOrElse { JSONArray() }
        val out = mutableListOf<PairedHost>()
        for (i in 0 until arr.length()) {
            val obj = arr.optJSONObject(i) ?: continue
            val ep = obj.optString("endpoint_id").trim()
            if (ep.isNotEmpty()) {
                out.add(
                    PairedHost(
                        endpointId = ep,
                        label = obj.optString("label").ifBlank { ep.take(10) },
                        directAddr = obj.optString("direct_addr", ""),
                        relayUrl = obj.optString("relay_url", ""),
                    )
                )
            }
        }
        return out
    }

    fun saveHosts(hosts: List<PairedHost>) {
        val arr = JSONArray()
        hosts.forEach { h ->
            arr.put(
                JSONObject()
                    .put("endpoint_id", h.endpointId)
                    .put("label", h.label)
                    .put("direct_addr", h.directAddr)
                    .put("relay_url", h.relayUrl)
            )
        }
        prefs.edit().putString("hosts", arr.toString()).apply()
    }

    fun loadActiveHostId(): String? = prefs.getString("active_host_id", null)

    fun saveActiveHostId(endpointId: String?) {
        prefs.edit().putString("active_host_id", endpointId).apply()
    }
}
