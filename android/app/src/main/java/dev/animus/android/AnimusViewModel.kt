package dev.animus.android

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.io.File
import java.util.UUID

sealed interface ScreenRoute {
    data object CharacterList : ScreenRoute
    data class Chat(val characterId: String) : ScreenRoute
    data class CharacterSettings(val characterId: String) : ScreenRoute
}

data class AnimusUiState(
    val route: ScreenRoute = ScreenRoute.CharacterList,
    val localEndpointId: String = "",
    val irohReady: Boolean = false,
    val hosts: List<PairedHost> = emptyList(),
    val activeHostId: String? = null,
    val remoteDeviceId: String = "",
    val hostOnline: Boolean = false,
    val loading: Boolean = false,
    val characters: List<CharacterItem> = emptyList(),
    val messages: List<ChatMessage> = emptyList(),
    val isStreaming: Boolean = false,
    val memory: MemorySnapshot = MemorySnapshot(),
    val pendingRetry: Boolean = false,
    val statusBanner: String? = null,
    val errorBanner: String? = null,
    val showPairingSheet: Boolean = false,
    val showCreateCharDialog: Boolean = false,
) {
    val activeHost: PairedHost?
        get() = hosts.firstOrNull { it.endpointId == activeHostId } ?: hosts.firstOrNull()

    fun characterById(id: String): CharacterItem? =
        characters.firstOrNull { it.characterId == id }
}

class AnimusViewModel(application: Application) : AndroidViewModel(application) {
    private val prefs = NodePrefs(application)
    private val activeSends = mutableSetOf<Pair<String, String>>()
    private val legacyHosts = mutableSetOf<String>()
    private fun showing(host: PairedHost, id: String) =
        _ui.value.activeHost?.endpointId == host.endpointId && _ui.value.route == ScreenRoute.Chat(id)

    private val keyFile = File(application.filesDir, "device.key")

    private val _ui = MutableStateFlow(
        AnimusUiState(
            hosts = prefs.loadHosts(),
            activeHostId = prefs.loadActiveHostId(),
        )
    )
    val ui: StateFlow<AnimusUiState> = _ui.asStateFlow()

    init {
        for (id in prefs.pendingDestinations().keys) {
            if (!prefs.accepted(id)) ChatDeliveryWorker.schedule(application, id)
        }
        startEmbeddedNode()
    }

    private fun startEmbeddedNode() {
        val relay = _ui.value.activeHost?.relayUrl.orEmpty()
        val appCtx = getApplication<Application>().applicationContext
        viewModelScope.launch {
            try {
                IrohBridge.withEndpoint(appCtx, keyFile.absolutePath, relay) { epId ->
                    _ui.update { it.copy(localEndpointId = epId, irohReady = true) }
                    if (_ui.value.activeHost != null) refreshHostAndCharacters()
                    awaitCancellation()
                }
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (err: Exception) {
                _ui.update { it.copy(errorBanner = "Iroh start failed: ${err.message}") }
            }
        }
    }

    fun dismissError() = _ui.update { it.copy(errorBanner = null) }
    fun dismissStatus() = _ui.update { it.copy(statusBanner = null) }
    fun setPairingSheet(open: Boolean) = _ui.update { it.copy(showPairingSheet = open) }
    fun setCreateCharDialog(open: Boolean) = _ui.update { it.copy(showCreateCharDialog = open) }

    fun addOrSelectHost(
        label: String,
        rawEndpointId: String,
        directAddr: String = "",
        relayUrl: String = "",
    ) {
        val cleaned = rawEndpointId.trim()
        if (cleaned.isEmpty()) {
            _ui.update { it.copy(errorBanner = "Please enter the host node's Endpoint ID") }
            return
        }
        val effectiveLabel = label.trim().ifEmpty { cleaned.take(10) }
        val updated = _ui.value.hosts
            .filterNot { it.endpointId == cleaned } +
            PairedHost(cleaned, effectiveLabel, directAddr.trim(), relayUrl.trim())
        prefs.saveHosts(updated)
        prefs.saveActiveHostId(cleaned)
        _ui.update {
            it.copy(
                hosts = updated,
                activeHostId = cleaned,
                showPairingSheet = false,
                errorBanner = null,
            )
        }
        refreshHostAndCharacters()
    }

    fun selectHost(endpointId: String) {
        prefs.saveActiveHostId(endpointId)
        _ui.update {
            it.copy(
                activeHostId = endpointId,
                showPairingSheet = false,
                route = ScreenRoute.CharacterList,
                messages = emptyList(),
                errorBanner = null,
            )
        }
        refreshHostAndCharacters()
    }

    fun removeHost(endpointId: String) {
        val remaining = _ui.value.hosts.filterNot { it.endpointId == endpointId }
        val nextActive = if (_ui.value.activeHostId == endpointId) {
            remaining.firstOrNull()?.endpointId
        } else {
            _ui.value.activeHostId
        }
        prefs.saveHosts(remaining)
        prefs.saveActiveHostId(nextActive)
        _ui.update {
            it.copy(
                hosts = remaining,
                activeHostId = nextActive,
                hostOnline = false,
                characters = if (nextActive == null) emptyList() else it.characters,
            )
        }
        if (nextActive != null) {
            refreshHostAndCharacters()
        }
    }

    fun refreshHostAndCharacters() {
        val host = _ui.value.activeHost ?: return
        if (!_ui.value.irohReady) return
        viewModelScope.launch {
            _ui.update { it.copy(loading = true, errorBanner = null) }
            val infoRes = IrohBridge.clientCall(host.endpointId, "get_node_info", directAddr = host.directAddr)
            infoRes.onSuccess { info ->
                if (info.optBoolean("recoverable_chat")) legacyHosts.remove(host.endpointId)
                else legacyHosts.add(host.endpointId)
                _ui.update {
                    it.copy(
                        hostOnline = true,
                        remoteDeviceId = info.optString("device_id", host.label),
                    )
                }
            }.onFailure { err ->
                _ui.update {
                    it.copy(
                        hostOnline = false,
                        loading = false,
                        errorBanner = err.message,
                    )
                }
                return@launch
            }

            IrohBridge.clientCall(host.endpointId, "list_characters", directAddr = host.directAddr)
                .onSuccess { data ->
                    val arr = data.optJSONArray("characters")
                    val list = mutableListOf<CharacterItem>()
                    if (arr != null) {
                        for (i in 0 until arr.length()) {
                            val obj = arr.optJSONObject(i) ?: continue
                            list.add(
                                CharacterItem(
                                    characterId = obj.optString("character_id"),
                                    displayName = obj.optString("display_name"),
                                    model = obj.optString("model"),
                                    baseInstructions = obj.optString("base_instructions"),
                                    soulPreview = obj.optString("soul_preview", ""),
                                )
                            )
                        }
                    }
                    _ui.update { it.copy(characters = list, loading = false) }
                }
                .onFailure { err ->
                    _ui.update { it.copy(loading = false, errorBanner = err.message) }
                }
        }
    }

    fun openCharacter(characterId: String) {
        _ui.update {
            it.copy(
                route = ScreenRoute.Chat(characterId),
                pendingRetry = false,
                isStreaming = false,
                messages = emptyList(),
                errorBanner = null,
            )
        }
        resumeChat()
    }

    fun resumeChat() {
        val state = _ui.value
        val id = (state.route as? ScreenRoute.Chat)?.characterId ?: return
        val host = state.activeHost ?: return
        if ((host.endpointId to id) in activeSends) {
            _ui.update { it.copy(isStreaming = true) }
            return
        }
        val pending = prefs.pendingChat(host.endpointId, id)
        if (pending == null) {
            loadActiveStream(id)
        } else {
            deliver(host, id, pending, true)
        }
    }

    fun forgetPending() {
        val state = _ui.value
        val id = (state.route as? ScreenRoute.Chat)?.characterId ?: return
        val host = state.activeHost ?: return
        if ((host.endpointId to id) in activeSends) return
        prefs.pendingChat(host.endpointId, id)?.let { prefs.clearPending(host.endpointId, id, it.id) }
        _ui.update { it.copy(pendingRetry = false) }
        loadActiveStream(id)
    }

    fun openCharacterSettings(characterId: String) {
        _ui.update { it.copy(route = ScreenRoute.CharacterSettings(characterId), errorBanner = null) }
        loadMemory(characterId)
    }

    fun navigateBack() {
        _ui.update { state ->
            when (val r = state.route) {
                is ScreenRoute.CharacterSettings -> state.copy(route = ScreenRoute.Chat(r.characterId))
                is ScreenRoute.Chat -> state.copy(route = ScreenRoute.CharacterList, isStreaming = false)
                ScreenRoute.CharacterList -> state
            }
        }
    }

    fun loadActiveStream(characterId: String, experienceId: String? = null, recoveredId: String? = null) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            _ui.update { it.copy(loading = true) }
            IrohBridge.clientCall(
                host.endpointId,
                "get_active_stream",
                JSONObject().put("character_id", characterId).put("experience_id", experienceId),
                directAddr = host.directAddr,
            ).onSuccess { data ->
                val arr = data.optJSONArray("messages")
                val list = mutableListOf<ChatMessage>()
                if (arr != null) {
                    for (i in 0 until arr.length()) {
                        val obj = arr.optJSONObject(i) ?: continue
                        list.add(
                            ChatMessage(
                                id = obj.optString("id", UUID.randomUUID().toString()),
                                role = obj.optString("role", "assistant"),
                                content = obj.optString("content", ""),
                                reasoning = obj.optString("reasoning", ""),
                                occurredAt = obj.optLong("occurred_at", 0L),
                            )
                        )
                    }
                }
                if (recoveredId != null) prefs.clearPending(host.endpointId, characterId, recoveredId)
                if (showing(host, characterId) && (host.endpointId to characterId) !in activeSends)
                    _ui.update { it.copy(messages = list, loading = false, pendingRetry = false) }
            }.onFailure { err ->
                if (showing(host, characterId)) _ui.update { it.copy(loading = false, errorBanner = err.message, pendingRetry = recoveredId != null) }
            }
        }
    }

    fun sendMessage(characterId: String, rawText: String): Boolean {
        val text = rawText.trim()
        val host = _ui.value.activeHost ?: return false
        if (text.isEmpty() || (host.endpointId to characterId) in activeSends) return false
        if (prefs.pendingChat(host.endpointId, characterId) != null) {
            _ui.update { it.copy(pendingRetry = true) }
            return false
        }
        val pending = PendingChat(UUID.randomUUID().toString(), text)
        val durable = host.endpointId !in legacyHosts
        if (durable && !prefs.savePending(host.endpointId, characterId, pending)) {
            _ui.update { it.copy(errorBanner = "Could not save outgoing message") }
            return false
        }
        if (durable) ChatDeliveryWorker.schedule(getApplication(), pending.id)
        deliver(host, characterId, pending, durable)
        return true
    }

    private fun deliver(host: PairedHost, characterId: String, pending: PendingChat, durable: Boolean) {
        val scope = host.endpointId to characterId
        if (!activeSends.add(scope)) return
        val userMsgId = pending.id
        val text = pending.text
        val assistantMsgId = "reply-$userMsgId"
        val now = System.currentTimeMillis()
        _ui.update {
            it.copy(
                isStreaming = true,
                statusBanner = if (durable && !prefs.accepted(userMsgId)) "Saved on phone · sending to host" else null,
                errorBanner = null,
                pendingRetry = false,
                messages = it.messages.filterNot { m -> m.id == userMsgId || m.id == assistantMsgId } +
                    ChatMessage(id = userMsgId, role = "user", content = text, occurredAt = now) +
                    ChatMessage(
                        id = assistantMsgId,
                        role = "assistant",
                        content = "",
                        reasoning = "",
                        occurredAt = now,
                        isStreaming = true,
                    ),
            )
        }

        viewModelScope.launch {
            var completed = false
            var accepted = false
            var failed = false
            var replay: String? = null
            val result = IrohBridge.chatStream(host.endpointId, characterId, text,
                directAddr = host.directAddr, requestId = if (durable) pending.id else "") { ev ->
                when (ev.optString("type")) {
                    "input_already_recorded" -> replay = ev.getString("experience_id")
                    "turn_started" -> {
                        accepted = true
                        if (durable) prefs.markAccepted(pending.id)
                    }
                    "turn_completed" -> completed = true
                    "error" -> failed = true
                }
                if (!showing(host, characterId)) return@chatStream
                when (ev.optString("type")) {
                    "turn_started" -> _ui.update { it.copy(statusBanner = "Received by host") }
                    "delta" -> {
                        val field = ev.optString("field")
                        val delta = ev.optString("delta")
                        _ui.update { state ->
                            val updated = state.messages.map { msg ->
                                if (msg.id != assistantMsgId) {
                                    msg
                                } else if (field == "reasoning_summary") {
                                    msg.copy(reasoning = msg.reasoning + delta)
                                } else if (field == "message") {
                                    msg.copy(content = msg.content + delta)
                                } else {
                                    msg
                                }
                            }
                            state.copy(messages = updated)
                        }
                    }
                    "turn_completed" -> {
                        val finalMsg = ev.optString("final_message", "")
                        _ui.update { state ->
                            val updated = state.messages.map { msg ->
                                if (msg.id != assistantMsgId) {
                                    msg
                                } else {
                                    msg.copy(
                                        content = if (msg.content.isBlank()) finalMsg else msg.content,
                                        isStreaming = false,
                                    )
                                }
                            }
                            state.copy(messages = updated, isStreaming = false)
                        }
                    }
                    "error" -> {
                        val errMsg = ev.optString("message", "Stream error")
                        _ui.update { state ->
                            state.copy(
                                isStreaming = false,
                                errorBanner = errMsg,
                                messages = state.messages.map {
                                    if (it.id == assistantMsgId) it.copy(isStreaming = false) else it
                                },
                            )
                        }
                    }
                }
            }

            activeSends.remove(scope)
            if (durable && (completed || (accepted && failed))) {
                prefs.clearPending(host.endpointId, characterId, pending.id)
            }
            if (!showing(host, characterId)) return@launch
            val retry = durable && !completed && !(accepted && failed)
            _ui.update { state -> state.copy(
                isStreaming = false, pendingRetry = retry,
                errorBanner = result.exceptionOrNull()?.message ?: state.errorBanner,
                messages = state.messages.map {
                    if (it.id == assistantMsgId) it.copy(isStreaming = false) else it
                },
            ) }
            if (replay != null) {
                loadActiveStream(characterId, replay, pending.id)
            } else if (completed && _ui.value.messages.none { it.id == assistantMsgId }) {
                loadActiveStream(characterId)
            }
        }
    }

    fun loadMemory(characterId: String) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            IrohBridge.clientCall(
                host.endpointId,
                "get_memory",
                JSONObject().put("character_id", characterId),
                directAddr = host.directAddr,
            ).onSuccess { data ->
                fun parseLayer(key: String): MemoryLayerState {
                    val obj = data.optJSONObject(key) ?: return MemoryLayerState()
                    return MemoryLayerState(
                        content = obj.optString("content", ""),
                        revision = obj.optInt("revision", 0),
                    )
                }
                _ui.update {
                    it.copy(
                        memory = MemorySnapshot(
                            soul = parseLayer("soul"),
                            userLongTerm = parseLayer("user_long_term"),
                            userRecent = parseLayer("user_recent"),
                        )
                    )
                }
            }.onFailure { err ->
                _ui.update { it.copy(errorBanner = err.message) }
            }
        }
    }

    fun createCharacter(id: String, displayName: String, baseInstructions: String) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            IrohBridge.clientCall(
                host.endpointId,
                "create_character",
                JSONObject()
                    .put("character_id", id.trim())
                    .put("display_name", displayName.trim().ifEmpty { id.trim() })
                    .put("base_instructions", baseInstructions.trim().ifEmpty { "Be direct, logical, and concise." }),
                directAddr = host.directAddr,
            ).onSuccess {
                _ui.update { it.copy(showCreateCharDialog = false, statusBanner = "Character created") }
                refreshHostAndCharacters()
            }.onFailure { err ->
                _ui.update { it.copy(errorBanner = err.message) }
            }
        }
    }

    fun saveCharacterSettings(
        characterId: String,
        displayName: String,
        model: String,
        baseInstructions: String,
        soulContent: String?,
    ) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            _ui.update { it.copy(loading = true, errorBanner = null) }
            val patchRes = IrohBridge.clientCall(
                host.endpointId,
                "patch_character",
                JSONObject()
                    .put("character_id", characterId)
                    .put("display_name", displayName)
                    .put("model", model)
                    .put("base_instructions", baseInstructions),
                directAddr = host.directAddr,
            )
            if (patchRes.isFailure) {
                _ui.update { it.copy(loading = false, errorBanner = patchRes.exceptionOrNull()?.message) }
                return@launch
            }
            if (soulContent != null && soulContent != _ui.value.memory.soul.content) {
                val memRes = IrohBridge.clientCall(
                    host.endpointId,
                    "put_memory",
                    JSONObject()
                        .put("character_id", characterId)
                        .put("layer", "soul")
                        .put("content", soulContent),
                    directAddr = host.directAddr,
                )
                if (memRes.isFailure) {
                    _ui.update { it.copy(loading = false, errorBanner = memRes.exceptionOrNull()?.message) }
                    return@launch
                }
            }
            _ui.update { it.copy(loading = false, statusBanner = "Saved") }
            refreshHostAndCharacters()
            loadMemory(characterId)
        }
    }

    fun triggerCompact(characterId: String) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            _ui.update { it.copy(loading = true) }
            IrohBridge.clientCall(
                host.endpointId,
                "trigger_compact",
                JSONObject().put("character_id", characterId),
                directAddr = host.directAddr,
            ).onSuccess {
                _ui.update { it.copy(loading = false, statusBanner = "Compacted") }
            }.onFailure { err ->
                _ui.update { it.copy(loading = false, errorBanner = err.message) }
            }
        }
    }

    fun triggerDream(characterId: String) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            _ui.update { it.copy(loading = true) }
            IrohBridge.clientCall(
                host.endpointId,
                "trigger_dream",
                JSONObject().put("character_id", characterId),
                directAddr = host.directAddr,
            ).onSuccess {
                _ui.update { it.copy(loading = false, statusBanner = "Dreaming complete") }
                loadMemory(characterId)
            }.onFailure { err ->
                _ui.update { it.copy(loading = false, errorBanner = err.message) }
            }
        }
    }

    fun deleteCharacter(characterId: String) {
        val host = _ui.value.activeHost ?: return
        viewModelScope.launch {
            _ui.update { it.copy(loading = true) }
            IrohBridge.clientCall(
                host.endpointId,
                "delete_character",
                JSONObject().put("character_id", characterId),
                directAddr = host.directAddr,
            ).onSuccess {
                _ui.update {
                    it.copy(
                        loading = false,
                        route = ScreenRoute.CharacterList,
                        messages = emptyList(),
                        statusBanner = "Character removed",
                    )
                }
                refreshHostAndCharacters()
            }.onFailure { err ->
                _ui.update { it.copy(loading = false, errorBanner = err.message) }
            }
        }
    }

}
