package dev.vrterm

import android.app.Activity
import android.hardware.display.DisplayManager
import android.os.Bundle
import android.os.PowerManager
import android.util.Log
import android.view.KeyEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher

/**
 * The terminal screen: VR (side-by-side lens view of a head-locked virtual monitor) or
 * flat; also hosts the viewer calibration screen. Landscape, immersive, keep-screen-on,
 * highest refresh rate. Owns the SurfaceView whose Surface is handed to Rust,
 * forwards all keyboard / mouse input to Rust, and starts the SSH session for the
 * saved profile. Leave with Ctrl+Alt+Shift+Q (Back is swallowed so a mouse
 * right-click can never close the terminal).
 */
class VrActivity : Activity(), SurfaceHolder.Callback {
    private lateinit var surfaceView: VrSurfaceView
    private var requestedRefreshRate = 0f

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            val d = display ?: return
            if (d.displayId == displayId) reportRefreshRate()
        }
    }

    private val swallowBack = OnBackInvokedCallback { Log.i(TAG, "back ignored (use Ctrl+Alt+Shift+Q)") }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        NativeBridge.nativeInit()
        NativeBridge.activity = this
        onBackInvokedDispatcher.registerOnBackInvokedCallback(
            OnBackInvokedDispatcher.PRIORITY_DEFAULT,
            swallowBack,
        )

        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        window.attributes = window.attributes.apply {
            layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
        }

        val pm = getSystemService(PowerManager::class.java)
        if (pm.isSustainedPerformanceModeSupported) {
            window.setSustainedPerformanceMode(true)
            Log.i(TAG, "sustained performance mode enabled")
        } else {
            Log.i(TAG, "sustained performance mode not supported")
        }

        selectHighestRefreshRate()

        surfaceView = VrSurfaceView(this)
        surfaceView.holder.addCallback(this)
        setContentView(surfaceView)
        hideSystemBars()

        getSystemService(DisplayManager::class.java).registerDisplayListener(displayListener, null)

        val dm = resources.displayMetrics
        NativeBridge.nativeSetDisplayInfo(dm.xdpi, dm.ydpi)
        NativeBridge.nativeSetLensConfig(VrSettings.lens(this))
        NativeBridge.nativeSetVrMode(intent.getBooleanExtra(EXTRA_VR, VrSettings.defaultVr(this)))
        if (intent.getBooleanExtra(EXTRA_STATS, false)) NativeBridge.nativeSetStats(true)
        if (intent.getBooleanExtra(EXTRA_CALIBRATE, false)) {
            Log.i(TAG, "calibration mode (no connection)")
            NativeBridge.nativeStartCalibration()
        } else {
            connect()
        }
    }

    /** Starts the SSH session for the saved profile (Rust connects in the background). */
    private fun connect() {
        val profile = ProfileStore.load(this)
        val key = try {
            KeyVault.loadPrivate(this)
        } catch (e: Exception) {
            Log.e(TAG, "decrypting the private key failed", e)
            null
        }
        if (key == null) {
            NativeBridge.sessionEnded("No usable SSH key. Generate one on the connection screen.")
            return
        }
        val error = try {
            NativeBridge.nativeConnect(
                profile.host,
                profile.port,
                profile.user,
                profile.startupCommand,
                key,
                KnownHostsFile.path(this),
                profile.osc52,
                profile.cellHeight,
            )
        } finally {
            key.fill(0)
        }
        if (error.isNotEmpty()) NativeBridge.sessionEnded(error)
    }

    override fun onDestroy() {
        getSystemService(DisplayManager::class.java).unregisterDisplayListener(displayListener)
        onBackInvokedDispatcher.unregisterOnBackInvokedCallback(swallowBack)
        if (NativeBridge.activity === this) NativeBridge.activity = null
        if (isFinishing) NativeBridge.nativeDisconnect()
        super.onDestroy()
    }

    /** Pick the display mode with the max refresh rate at the current resolution. */
    private fun selectHighestRefreshRate() {
        val d = display ?: return
        val current = d.mode
        val best = d.supportedModes
            .filter { it.physicalWidth == current.physicalWidth && it.physicalHeight == current.physicalHeight }
            .maxByOrNull { it.refreshRate } ?: current
        Log.i(
            TAG,
            "display modes: ${d.supportedModes.joinToString { "${it.modeId}:${it.physicalWidth}x${it.physicalHeight}@${it.refreshRate}" }}; " +
                "choosing ${best.modeId} @ ${best.refreshRate} Hz",
        )
        window.attributes = window.attributes.apply { preferredDisplayModeId = best.modeId }
        requestedRefreshRate = best.refreshRate
        reportRefreshRate()
    }

    private fun reportRefreshRate() {
        val current = display?.refreshRate ?: 0f
        NativeBridge.nativeSetDisplayRefreshRate(requestedRefreshRate, current)
    }

    private fun hideSystemBars() {
        window.insetsController?.let {
            it.hide(WindowInsets.Type.systemBars())
            it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) hideSystemBars()
    }

    override fun onResume() {
        super.onResume()
        NativeBridge.nativeResume()
    }

    override fun onPause() {
        NativeBridge.nativePause()
        super.onPause()
    }

    // --- SurfaceHolder.Callback ---

    override fun surfaceCreated(holder: SurfaceHolder) {
        applyFrameRate(holder.surface)
        NativeBridge.nativeSurfaceCreated(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        applyFrameRate(holder.surface)
        NativeBridge.nativeSurfaceChanged(holder.surface, format, width, height)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        NativeBridge.nativeSurfaceDestroyed()
    }

    private fun applyFrameRate(surface: Surface) {
        if (requestedRefreshRate <= 0f || !surface.isValid) return
        surface.setFrameRate(
            requestedRefreshRate,
            Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
            Surface.CHANGE_FRAME_RATE_ALWAYS,
        )
    }

    // --- Keyboard ---

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        when (event.keyCode) {
            KeyEvent.KEYCODE_VOLUME_UP,
            KeyEvent.KEYCODE_VOLUME_DOWN,
            KeyEvent.KEYCODE_VOLUME_MUTE,
            -> return super.dispatchKeyEvent(event)
        }
        val meta = event.metaState
        val unicode = event.getUnicodeChar(meta and MODIFIERS_STRIPPED_FOR_CHAR.inv())
        NativeBridge.nativeKeyEvent(
            event.action,
            event.keyCode,
            event.scanCode,
            meta,
            unicode,
            event.repeatCount,
        )
        return true
    }

    companion object {
        /** Boolean: open the viewer calibration screen instead of connecting. */
        const val EXTRA_CALIBRATE = "calibrate"

        /** Boolean (debug): start in stats mode (continuous rendering + GPU timing log). */
        const val EXTRA_STATS = "stats"

        /** Boolean: VR (true) or flat (false); default = the connection-screen setting. */
        const val EXTRA_VR = "vr"

        private const val TAG = "vrterm"
        private const val MODIFIERS_STRIPPED_FOR_CHAR =
            KeyEvent.META_CTRL_MASK or KeyEvent.META_ALT_MASK or KeyEvent.META_META_MASK
    }
}
