package dev.vrterm

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Connection screen: one profile, the phone's SSH key, Connect. */
class MainActivity : ComponentActivity() {
    private var message by mutableStateOf<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        NativeBridge.nativeInit()
        setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                Surface(modifier = Modifier.fillMaxSize()) {
                    ConnectionScreen()
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        // Cleared only when the dialog is dismissed: returning from the landscape
        // VrActivity may recreate this activity right after onResume.
        NativeBridge.pendingMessage?.let { message = it }
    }

    @Composable
    private fun ConnectionScreen() {
        val ctx = this
        val saved = remember { ProfileStore.load(ctx) }
        var name by remember { mutableStateOf(saved.name) }
        var host by remember { mutableStateOf(saved.host) }
        var port by remember { mutableStateOf(saved.port.toString()) }
        var user by remember { mutableStateOf(saved.user) }
        var cmd by remember { mutableStateOf(saved.startupCommand) }
        var osc52 by remember { mutableStateOf(saved.osc52) }
        var defaultVr by remember { mutableStateOf(VrSettings.defaultVr(ctx)) }
        var keyInfo by remember { mutableStateOf(KeyVault.publicInfo(ctx)) }
        var confirmClear by remember { mutableStateOf(false) }

        fun currentProfile(): Profile? {
            val p = port.trim().toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
            // Keep the hotkey-adjusted cell height.
            return ProfileStore.load(ctx).copy(
                name = name.trim(),
                host = host.trim(),
                port = p,
                user = user.trim(),
                startupCommand = cmd.trim(),
                osc52 = osc52,
            )
        }

        Column(
            modifier = Modifier
                .fillMaxSize()
                .safeDrawingPadding()
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("vrterm", style = MaterialTheme.typography.headlineMedium)
            Text("Connection", style = MaterialTheme.typography.titleMedium)
            OutlinedTextField(name, { name = it }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    host,
                    { host = it },
                    label = { Text("Host (IP or name.local)") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                    modifier = Modifier.weight(1f),
                )
                OutlinedTextField(
                    port,
                    { port = it.filter(Char::isDigit).take(5) },
                    label = { Text("Port") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.width(96.dp),
                )
            }
            OutlinedTextField(user, { user = it }, label = { Text("User") }, singleLine = true, modifier = Modifier.fillMaxWidth())
            OutlinedTextField(
                cmd,
                { cmd = it },
                label = { Text("Startup command (empty = login shell)") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Switch(osc52, { osc52 = it })
                Spacer(Modifier.width(8.dp))
                Text("Let the remote set the clipboard (OSC 52)")
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Switch(defaultVr, {
                    defaultVr = it
                    VrSettings.setDefaultVr(ctx, it)
                })
                Spacer(Modifier.width(8.dp))
                Text("Start in VR viewer mode (Ctrl+Alt+Shift+F switches)")
            }
            Button(
                enabled = keyInfo != null && host.isNotBlank() && user.isNotBlank(),
                onClick = {
                    val p = currentProfile()
                    if (p == null) {
                        Toast.makeText(ctx, "Invalid port", Toast.LENGTH_SHORT).show()
                    } else {
                        ProfileStore.save(ctx, p)
                        startActivity(Intent(ctx, VrActivity::class.java))
                    }
                },
                modifier = Modifier.fillMaxWidth(),
            ) { Text("Connect") }
            if (keyInfo == null) {
                Text("Generate an SSH key first.", style = MaterialTheme.typography.bodySmall)
            }
            OutlinedButton(
                onClick = {
                    startActivity(Intent(ctx, VrActivity::class.java).putExtra(VrActivity.EXTRA_CALIBRATE, true))
                },
                modifier = Modifier.fillMaxWidth(),
            ) { Text("Calibrate viewer") }

            HorizontalDivider(Modifier.padding(vertical = 8.dp))
            Text("This phone's SSH key", style = MaterialTheme.typography.titleMedium)
            val info = keyInfo
            if (info == null) {
                Button(onClick = {
                    val comment = "vrterm@" + Build.MODEL.lowercase().replace(Regex("[^a-z0-9._-]+"), "-")
                    keyInfo = KeyVault.generate(ctx, comment)
                    if (keyInfo == null) {
                        Toast.makeText(ctx, "Key generation failed (see logcat)", Toast.LENGTH_LONG).show()
                    }
                }) { Text("Generate key") }
            } else {
                Text("Fingerprint: ${info.fingerprint}", style = MaterialTheme.typography.bodySmall)
                Text(
                    "Add this line to ~/.ssh/authorized_keys on the host:",
                    style = MaterialTheme.typography.bodySmall,
                )
                SelectionContainer {
                    Text(info.authorizedKeysLine, fontFamily = FontFamily.Monospace, fontSize = 12.sp)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = {
                        val cm = ctx.getSystemService(ClipboardManager::class.java)
                        cm.setPrimaryClip(ClipData.newPlainText("ssh public key", info.authorizedKeysLine))
                    }) { Text("Copy public key") }
                    OutlinedButton(onClick = {
                        val send = Intent(Intent.ACTION_SEND).apply {
                            type = "text/plain"
                            putExtra(Intent.EXTRA_SUBJECT, "vrterm SSH public key")
                            putExtra(Intent.EXTRA_TEXT, info.authorizedKeysLine + "\n")
                        }
                        startActivity(Intent.createChooser(send, "Share public key"))
                    }) { Text("Share public key") }
                }
            }

            HorizontalDivider(Modifier.padding(vertical = 8.dp))
            TextButton(onClick = { confirmClear = true }) { Text("Forget all known host keys") }
            Spacer(Modifier.height(24.dp))
        }

        if (confirmClear) {
            AlertDialog(
                onDismissRequest = { confirmClear = false },
                title = { Text("Forget known host keys?") },
                text = { Text("The next connection to every host will ask you to confirm its key fingerprint again.") },
                confirmButton = {
                    TextButton(onClick = {
                        KnownHostsFile.clear(ctx)
                        confirmClear = false
                    }) { Text("Forget") }
                },
                dismissButton = { TextButton(onClick = { confirmClear = false }) { Text("Cancel") } },
            )
        }
        message?.let { m ->
            val dismiss = {
                message = null
                NativeBridge.pendingMessage = null
            }
            AlertDialog(
                onDismissRequest = dismiss,
                title = { Text("Connection closed") },
                text = { Text(m) },
                confirmButton = { TextButton(onClick = dismiss) { Text("OK") } },
            )
        }
    }
}
