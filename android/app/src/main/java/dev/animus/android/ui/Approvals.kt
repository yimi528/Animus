package dev.animus.android.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.VerifiedUser
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.animus.android.IrohBridge
import dev.animus.android.PairedHost
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject

@Composable
internal fun ApprovalButton(host: PairedHost) = key(host.endpointId) {
    var open by remember { mutableStateOf(false) }
    IconButton(onClick = { open = true }) {
        Icon(Icons.Default.VerifiedUser, contentDescription = "Approvals", tint = AnimusPalette.Accent)
    }
    if (open) ApprovalDialog(host) { open = false }
}

@Composable
private fun ApprovalDialog(host: PairedHost, dismiss: () -> Unit) {
    val scope = rememberCoroutineScope()
    var requests by remember { mutableStateOf(emptyList<JSONObject>()) }
    var error by remember { mutableStateOf("") }
    var pending by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    LaunchedEffect(host.endpointId, revision) {
        while (true) {
            val response = IrohBridge.clientCall(host.endpointId, "list_approvals", directAddr = host.directAddr)
            if (response.isFailure) {
                requests = emptyList()
                error = response.exceptionOrNull()?.message ?: "Approval permission required"
                break
            }
            val rows = response.getOrNull()?.optJSONArray("requests")
            requests = if (rows == null) emptyList() else List(rows.length()) { rows.getJSONObject(it) }
            delay(2500)
        }
    }
    fun decide(row: JSONObject, choice: String) {
        if (pending) return
        pending = true
        scope.launch {
            val payload = JSONObject().put("id", row.getString("id")).put("choice", choice)
            val result = IrohBridge.clientCall(host.endpointId, "decide_approval", payload, host.directAddr)
            error = result.exceptionOrNull()?.message.orEmpty()
            pending = false
            requests = emptyList()
            revision++
        }
    }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text("Approvals · " + host.label) },
        confirmButton = { TextButton(onClick = dismiss) { Text("Close") } },
        text = {
            LazyColumn(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (error.isNotEmpty()) item { Text(error, color = MaterialTheme.colorScheme.error) }
                if (requests.isEmpty() && error.isEmpty()) item { Text("No pending requests") }
                items(requests, key = { it.getString("id") }) { row ->
                    Column {
                        Text(row.optString("device") + " · " + row.optString("character") + " · " + row.optString("tool"))
                        if (!row.isNull("requester")) Text("From " + row.getString("requester"))
                        Text(row.getJSONObject("arguments").toString(2), style = MaterialTheme.typography.bodySmall)
                        Row {
                            TextButton(enabled = !pending, onClick = { decide(row, "deny") }) { Text("Deny") }
                            Button(enabled = !pending, onClick = { decide(row, "once") }) { Text("Allow once") }
                        }
                        HorizontalDivider()
                    }
                }
            }
        },
    )
}
