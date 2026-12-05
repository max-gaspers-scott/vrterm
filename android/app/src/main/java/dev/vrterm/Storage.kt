package dev.vrterm

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The single connection profile (app-private SharedPreferences). */
data class Profile(
    val name: String = "laptop",
    val host: String = "",
    val port: Int = 22,
    val user: String = "",
    val startupCommand: String = DEFAULT_STARTUP_COMMAND,
    val osc52: Boolean = true,
    val cellHeight: Int = DEFAULT_CELL_HEIGHT,
) {
    companion object {
        const val DEFAULT_STARTUP_COMMAND = "tmux new -A -s main"
        const val DEFAULT_CELL_HEIGHT = 16
    }
}

object ProfileStore {
    private const val PREFS = "profile"

    fun load(ctx: Context): Profile {
        val p = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val d = Profile()
        return Profile(
            name = p.getString("name", d.name) ?: d.name,
            host = p.getString("host", d.host) ?: d.host,
            port = p.getInt("port", d.port),
            user = p.getString("user", d.user) ?: d.user,
            startupCommand = p.getString("startupCommand", d.startupCommand) ?: d.startupCommand,
            osc52 = p.getBoolean("osc52", d.osc52),
            cellHeight = p.getInt("cellHeight", d.cellHeight),
        )
    }

    fun save(ctx: Context, profile: Profile) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("name", profile.name)
            .putString("host", profile.host)
            .putInt("port", profile.port)
            .putString("user", profile.user)
            .putString("startupCommand", profile.startupCommand)
            .putBoolean("osc52", profile.osc52)
            .putInt("cellHeight", profile.cellHeight)
            .apply()
    }

    fun saveCellHeight(ctx: Context, height: Int) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putInt("cellHeight", height)
            .apply()
    }
}

/**
 * VR settings (separate SharedPreferences file "vr"): whether the terminal starts in VR
 * (viewer) mode, and the lens calibration as `key=value` text written by Rust.
 */
object VrSettings {
    private const val PREFS = "vr"

    fun defaultVr(ctx: Context): Boolean =
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean("defaultVr", true)

    fun setDefaultVr(ctx: Context, vr: Boolean) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean("defaultVr", vr).apply()
    }

    /** Saved lens configuration; "" = built-in defaults (generic headset preset). */
    fun lens(ctx: Context): String =
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("lens", "") ?: ""

    fun saveLens(ctx: Context, kv: String) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString("lens", kv).apply()
    }
}

/** Public half of the stored key, for display (no decryption needed). */
data class PublicKeyInfo(val authorizedKeysLine: String, val fingerprint: String)

/**
 * The SSH private key, stored in app-private files encrypted with an AES-256-GCM key
 * that lives in the Android Keystore (never leaves it). File layout: [ivLen][iv][ciphertext].
 */
object KeyVault {
    private const val KEYSTORE = "AndroidKeyStore"
    private const val ALIAS = "vrterm-ssh-key-wrap"
    private const val PRIVATE_FILE = "id_ed25519.enc"
    private const val PUBLIC_PREFS = "pubkey"

    private fun privateFile(ctx: Context) = AtomicFile(File(ctx.filesDir, PRIVATE_FILE))

    private fun wrappingKey(): SecretKey {
        val ks = KeyStore.getInstance(KEYSTORE).apply { load(null) }
        (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE)
        gen.init(
            KeyGenParameterSpec.Builder(
                ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return gen.generateKey()
    }

    fun hasKey(ctx: Context): Boolean = File(ctx.filesDir, PRIVATE_FILE).exists()

    /** Generates a new key (Rust), stores it encrypted and returns its public info. */
    fun generate(ctx: Context, comment: String): PublicKeyInfo? {
        val plain = NativeBridge.nativeGenerateKey(comment) ?: return null
        try {
            val info = parseInfo(NativeBridge.nativeKeyInfo(plain)) ?: return null
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, wrappingKey())
            val iv = cipher.iv
            val ct = cipher.doFinal(plain)
            val f = privateFile(ctx)
            val out = f.startWrite()
            try {
                out.write(iv.size)
                out.write(iv)
                out.write(ct)
                f.finishWrite(out)
            } catch (e: Exception) {
                f.failWrite(out)
                throw e
            }
            ctx.getSharedPreferences(PUBLIC_PREFS, Context.MODE_PRIVATE).edit()
                .putString("line", info.authorizedKeysLine)
                .putString("fingerprint", info.fingerprint)
                .apply()
            return info
        } finally {
            plain.fill(0)
        }
    }

    /** Decrypted OpenSSH private key bytes; the caller must wipe them after use. */
    fun loadPrivate(ctx: Context): ByteArray? {
        if (!hasKey(ctx)) return null
        val data = privateFile(ctx).readFully()
        val ivLen = data[0].toInt()
        val iv = data.copyOfRange(1, 1 + ivLen)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, wrappingKey(), GCMParameterSpec(128, iv))
        return cipher.doFinal(data, 1 + ivLen, data.size - 1 - ivLen)
    }

    fun publicInfo(ctx: Context): PublicKeyInfo? {
        if (!hasKey(ctx)) return null
        val p = ctx.getSharedPreferences(PUBLIC_PREFS, Context.MODE_PRIVATE)
        val line = p.getString("line", null)
        val fp = p.getString("fingerprint", null)
        if (line != null && fp != null) return PublicKeyInfo(line, fp)
        // Recompute (e.g. prefs cleared).
        val plain = loadPrivate(ctx) ?: return null
        try {
            return parseInfo(NativeBridge.nativeKeyInfo(plain))
        } finally {
            plain.fill(0)
        }
    }

    private fun parseInfo(s: String): PublicKeyInfo? {
        val parts = s.split('\n')
        if (parts.size != 2) return null
        return PublicKeyInfo(parts[0], parts[1])
    }
}

/** known_hosts file written by Rust (`host:port SHA256:...` lines). */
object KnownHostsFile {
    fun path(ctx: Context): String = File(ctx.filesDir, "known_hosts").path

    fun clear(ctx: Context): Boolean = File(path(ctx)).delete()
}
