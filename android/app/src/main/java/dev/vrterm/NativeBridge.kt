package dev.vrterm

import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * JNI surface of libvrterm.so (Rust crate `vrterm-android`).
 *
 * `native*` calls are cheap (Rust enqueues work for its render thread / SSH runtime),
 * except [nativeSurfaceDestroyed], which blocks until the surface is released.
 * The `@JvmStatic` non-external functions are callbacks invoked *from Rust* threads.
 */
object NativeBridge {
    private const val TAG = "vrterm"

    /** Seconds the host-key dialog waits for an answer before rejecting. */
    private const val HOST_KEY_TIMEOUT_S = 60L

    init {
        System.loadLibrary("vrterm")
    }

    /** Mouse event kinds for [nativeMouseEvent]. */
    const val MOUSE_CAPTURED = 0 // x/y are relative deltas
    const val MOUSE_GENERIC = 1 // x/y are absolute view coordinates

    private val mainHandler = Handler(Looper.getMainLooper())

    /** The running terminal activity (target of callbacks), or null. */
    @Volatile
    var activity: VrActivity? = null

    /** Message to show on the connection screen after the session ended (null = none). */
    @Volatile
    var pendingMessage: String? = null

    // ---------------------------------------------------------------- Kotlin -> Rust

    @JvmStatic external fun nativeInit()

    @JvmStatic external fun nativeSurfaceCreated(surface: android.view.Surface)

    @JvmStatic external fun nativeSurfaceChanged(surface: android.view.Surface, format: Int, width: Int, height: Int)

    @JvmStatic external fun nativeSurfaceDestroyed()

    @JvmStatic external fun nativeResume()

    @JvmStatic external fun nativePause()

    @JvmStatic external fun nativeSetDisplayRefreshRate(requestedHz: Float, currentHz: Float)

    @JvmStatic external fun nativeKeyEvent(
        action: Int,
        keyCode: Int,
        scanCode: Int,
        metaState: Int,
        unicodeChar: Int,
        repeatCount: Int,
    )

    @JvmStatic external fun nativeMouseEvent(
        kind: Int,
        action: Int,
        buttonState: Int,
        x: Float,
        y: Float,
        vscroll: Float,
        hscroll: Float,
    )

    /** New ed25519 key as unencrypted OpenSSH private-key bytes, or null on failure. */
    @JvmStatic external fun nativeGenerateKey(comment: String): ByteArray?

    /** "authorized_keys line\nSHA256 fingerprint" for a private key, or "" if invalid. */
    @JvmStatic external fun nativeKeyInfo(privateKey: ByteArray): String

    /** Starts the SSH session (asynchronously). Returns "" or an error message. */
    @JvmStatic external fun nativeConnect(
        host: String,
        port: Int,
        user: String,
        startupCommand: String,
        privateKey: ByteArray,
        knownHostsPath: String,
        osc52: Boolean,
        cellHeight: Int,
    ): String

    @JvmStatic external fun nativeDisconnect()

    @JvmStatic external fun nativePaste(text: String)

    /** Display pixel density (DisplayMetrics.xdpi / ydpi) for the lens model. */
    @JvmStatic external fun nativeSetDisplayInfo(xdpi: Float, ydpi: Float)

    /** Saved lens calibration (`key=value` lines, "" = defaults). */
    @JvmStatic external fun nativeSetLensConfig(kv: String)

    /** VR (lens composite) or flat. */
    @JvmStatic external fun nativeSetVrMode(vr: Boolean)

    /** Calibration screen without an SSH session (leaving it finishes the activity). */
    @JvmStatic external fun nativeStartCalibration()

    /** Stats mode (continuous rendering + GPU timing log), like hotkey G. */
    @JvmStatic external fun nativeSetStats(on: Boolean)

    // ---------------------------------------------------------------- Rust -> Kotlin

    /**
     * Trust-on-first-use prompt. Called on a Rust worker thread, which blocks until the
     * user answers (or [HOST_KEY_TIMEOUT_S] passes: reject).
     */
    @JvmStatic
    fun hostKeyPrompt(host: String, port: Int, algorithm: String, fingerprint: String): Boolean {
        val act = activity ?: return false
        val latch = CountDownLatch(1)
        val accepted = AtomicBoolean(false)
        var dialog: AlertDialog? = null
        mainHandler.post {
            if (act.isFinishing || act.isDestroyed) {
                latch.countDown()
                return@post
            }
            dialog = AlertDialog.Builder(act)
                .setTitle("Unknown host key")
                .setMessage(
                    "First connection to $host:$port.\n\n" +
                        "$algorithm key fingerprint:\n$fingerprint\n\n" +
                        "Compare it with the output of\n  ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub\n" +
                        "on the host. Trust this key?",
                )
                .setCancelable(false)
                .setPositiveButton("Accept") { _, _ ->
                    accepted.set(true)
                    latch.countDown()
                }
                .setNegativeButton("Reject") { _, _ -> latch.countDown() }
                .setOnDismissListener { latch.countDown() }
                .show()
        }
        val answered = latch.await(HOST_KEY_TIMEOUT_S, TimeUnit.SECONDS)
        if (!answered) {
            Log.w(TAG, "host key prompt timed out; rejecting")
            mainHandler.post { dialog?.dismiss() }
        }
        return answered && accepted.get()
    }

    /** OSC 52 from the remote: copy to the Android clipboard. */
    @JvmStatic
    fun setClipboard(text: String) {
        mainHandler.post {
            val ctx = activity ?: return@post
            val cm = ctx.getSystemService(ClipboardManager::class.java)
            cm.setPrimaryClip(ClipData.newPlainText("vrterm", text))
            Log.i(TAG, "OSC 52: copied ${text.length} chars to the clipboard")
        }
    }

    /** Hotkey Ctrl+Alt+Shift+V: read the clipboard and paste it into the terminal. */
    @JvmStatic
    fun requestPaste() {
        mainHandler.post {
            val ctx = activity ?: return@post
            val cm = ctx.getSystemService(ClipboardManager::class.java)
            val clip = cm.primaryClip
            val text = if (clip != null && clip.itemCount > 0) {
                clip.getItemAt(0).coerceToText(ctx)?.toString().orEmpty()
            } else {
                ""
            }
            if (text.isEmpty()) Log.i(TAG, "paste: clipboard empty or not readable")
            nativePaste(text)
        }
    }

    /** The session is over: leave the terminal, showing [message] if not empty. */
    @JvmStatic
    fun sessionEnded(message: String) {
        if (message.isNotEmpty()) pendingMessage = message
        mainHandler.post { activity?.finish() }
    }

    /** The lens calibration was saved (or the VR text size changed): persist it. */
    @JvmStatic
    fun lensConfigChanged(kv: String) {
        mainHandler.post {
            val ctx = activity ?: return@post
            VrSettings.saveLens(ctx, kv)
            Log.i(TAG, "lens config saved")
        }
    }

    /** The cell height was changed with the hotkeys: remember it. */
    @JvmStatic
    fun cellHeightChanged(height: Int) {
        mainHandler.post {
            val ctx = activity ?: return@post
            ProfileStore.saveCellHeight(ctx, height)
        }
    }
}
