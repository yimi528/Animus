package dev.animus.android

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

data class CachedStream(
    val messages: List<ChatMessage>,
    val hasMore: Boolean,
)

/**
 * Lightweight local JSON cache under `cacheDir/animus_cache/` so characters and
 * recent chat history render immediately on open while delta-syncing in the
 * background.
 */
class ChatCache(context: Context) {
    private val dir = File(context.cacheDir, "animus_cache").apply { mkdirs() }

    private fun safeKey(raw: String): String =
        raw.replace(Regex("[^a-zA-Z0-9._-]"), "_").take(80)

    fun loadCharacters(hostId: String): List<CharacterItem> {
        val file = File(dir, "chars_${safeKey(hostId)}.json")
        if (!file.isFile) return emptyList()
        return try {
            val arr = JSONArray(file.readText())
            buildList {
                for (i in 0 until arr.length()) {
                    val obj = arr.optJSONObject(i) ?: continue
                    val id = obj.optString("character_id", "")
                    if (id.isNotBlank()) {
                        add(
                            CharacterItem(
                                characterId = id,
                                displayName = obj.optString("display_name", id),
                                model = obj.optString("model", ""),
                                soulPreview = obj.optString("soul_preview", ""),
                                baseInstructions = obj.optString("base_instructions", ""),
                            )
                        )
                    }
                }
            }
        } catch (_: Throwable) {
            emptyList()
        }
    }

    fun saveCharacters(hostId: String, items: List<CharacterItem>) {
        val file = File(dir, "chars_${safeKey(hostId)}.json")
        val arr = JSONArray()
        for (item in items) {
            arr.put(
                JSONObject()
                    .put("character_id", item.characterId)
                    .put("display_name", item.displayName)
                    .put("model", item.model)
                    .put("soul_preview", item.soulPreview)
                    .put("base_instructions", item.baseInstructions)
            )
        }
        runCatching { file.writeText(arr.toString()) }
    }

    fun loadStream(hostId: String, characterId: String): CachedStream? {
        val file = File(dir, "stream_${safeKey(hostId)}_${safeKey(characterId)}.json")
        if (!file.isFile) return null
        return try {
            val root = JSONObject(file.readText())
            val hasMore = root.optBoolean("has_more", false)
            val arr = root.optJSONArray("messages") ?: return null
            val list = buildList {
                for (i in 0 until arr.length()) {
                    val obj = arr.optJSONObject(i) ?: continue
                    add(
                        ChatMessage(
                            id = obj.optString("id", ""),
                            role = obj.optString("role", "assistant"),
                            content = obj.optString("content", ""),
                            reasoning = obj.optString("reasoning", ""),
                            occurredAt = obj.optLong("occurred_at", 0L),
                        )
                    )
                }
            }.filter { it.id.isNotBlank() }
            CachedStream(messages = list, hasMore = hasMore)
        } catch (_: Throwable) {
            null
        }
    }

    fun saveStream(hostId: String, characterId: String, messages: List<ChatMessage>, hasMore: Boolean) {
        val file = File(dir, "stream_${safeKey(hostId)}_${safeKey(characterId)}.json")
        val persisted = messages
            .filter { !it.isStreaming && !it.id.startsWith("local-") && !it.id.startsWith("reply-") }
            .takeLast(200)
        val arr = JSONArray()
        for (msg in persisted) {
            arr.put(
                JSONObject()
                    .put("id", msg.id)
                    .put("role", msg.role)
                    .put("content", msg.content)
                    .put("reasoning", msg.reasoning)
                    .put("occurred_at", msg.occurredAt)
            )
        }
        val root = JSONObject()
            .put("has_more", hasMore || messages.size > persisted.size)
            .put("messages", arr)
        runCatching { file.writeText(root.toString()) }
    }

    fun clearStream(hostId: String, characterId: String) {
        val file = File(dir, "stream_${safeKey(hostId)}_${safeKey(characterId)}.json")
        runCatching { file.delete() }
    }
}
