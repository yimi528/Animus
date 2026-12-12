package dev.animus.android.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import dev.animus.android.IrohBridge
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.util.UUID

private data class Invitation(val host: String, val token: String, val addresses: String)

private fun decodeInvitation(raw: String): Invitation {
    require(raw.length <= 3000)
    val value = JSONObject(raw)
    require(value.getInt("animus") == 1)
    val token = UUID.fromString(value.getString("token")).toString()
    val host = value.getString("endpoint_id")
    require(host.matches(Regex("[a-f0-9]{64}")))
    val addr = value.getJSONObject("endpoint_addr")
    require(addr.getString("id") == host)
    val endpoints = addr.getJSONArray("addrs")
    val addresses = buildList {
        for (i in 0 until endpoints.length()) {
            val endpoint = endpoints.optJSONObject(i) ?: continue
            if (endpoint.has("Ip")) add(endpoint.getString("Ip"))
            if (endpoint.has("Relay")) {
                val url = endpoint.getString("Relay")
                require(url.startsWith("https://"))
                add(url)
            }
        }
    }.joinToString(",")
    return Invitation(host, token, addresses)
}

@Composable
internal fun ScanInvitation(localId: String, connected: (String, String) -> Unit) {
    var invite by remember { mutableStateOf<Invitation?>(null) }
    var sending by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    val callback by rememberUpdatedState(connected)
    val scan = rememberLauncherForActivityResult(ScanContract()) { result ->
        val raw = result.contents ?: return@rememberLauncherForActivityResult
        runCatching { decodeInvitation(raw) }
            .onSuccess { invite = it; message = "" }
            .onFailure { message = "Invalid Animus pairing code" }
    }
    LaunchedEffect(invite, sending) {
        val code = invite ?: return@LaunchedEffect
        if (!sending) return@LaunchedEffect
        val result = IrohBridge.clientCall(code.host, "request_pairing",
            JSONObject().put("token", code.token), code.addresses)
        if (result.getOrNull()?.optBoolean("pending") != true) {
            sending = false
            message = result.exceptionOrNull()?.message ?: "Unable to pair"
            return@LaunchedEffect
        }
        message = "Confirm this phone on the desktop: " + localId.take(8) + "…" + localId.takeLast(8)
        val accepted = withTimeoutOrNull(120000) {
            while (true) {
                delay(2000)
                if (IrohBridge.clientCall(code.host, "get_node_info", directAddr = code.addresses).isSuccess) break
            }
            true
        }
        if (accepted == true) callback(code.host, code.addresses)
        else message = "Invitation expired. Scan a new code."
        sending = false
        invite = null
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        OutlinedButton(enabled = !sending && localId.isNotBlank(), onClick = {
            scan.launch(ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                .setPrompt("Scan the Animus desktop pairing code").setBeepEnabled(false))
        }, modifier = Modifier.fillMaxWidth()) { Text("Scan desktop QR code") }
        invite?.let { code ->
            Text(code.host, color = AnimusPalette.TextPrimary)
            if (!sending) Button(onClick = { sending = true }) { Text("Request pairing") }
        }
        if (message.isNotEmpty()) Text(message, color = AnimusPalette.TextSecondary)
    }
}
