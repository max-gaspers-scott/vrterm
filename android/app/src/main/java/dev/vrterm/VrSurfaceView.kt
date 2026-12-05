package dev.vrterm

import android.annotation.SuppressLint
import android.content.Context
import android.util.Log
import android.view.InputDevice
import android.view.MotionEvent
import android.view.SurfaceView
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection

/**
 * Full-screen SurfaceView for the Vulkan swapchain. Holds pointer capture so a
 * Bluetooth mouse delivers raw relative motion (and right-click is not BACK).
 * Never acts as a text editor, so no soft keyboard can attach to it.
 */
class VrSurfaceView(context: Context) : SurfaceView(context) {
    init {
        isFocusable = true
        isFocusableInTouchMode = true
        defaultFocusHighlightEnabled = false
    }

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (hasWindowFocus) {
            requestFocus()
            requestPointerCapture()
        }
    }

    override fun onPointerCaptureChange(hasCapture: Boolean) {
        Log.i(TAG, "pointer capture: $hasCapture")
    }

    override fun onCapturedPointerEvent(event: MotionEvent): Boolean {
        // Relative deltas; a batched MOVE carries one delta per historical sample.
        var dx = event.x
        var dy = event.y
        for (i in 0 until event.historySize) {
            dx += event.getHistoricalX(i)
            dy += event.getHistoricalY(i)
        }
        forward(NativeBridge.MOUSE_CAPTURED, event, dx, dy)
        return true
    }

    /** Fallback when capture is not active: hover/scroll from a mouse. */
    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (event.isFromSource(InputDevice.SOURCE_CLASS_POINTER)) {
            forward(NativeBridge.MOUSE_GENERIC, event, event.x, event.y)
            return true
        }
        return super.onGenericMotionEvent(event)
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.isFromSource(InputDevice.SOURCE_MOUSE)) {
            // Uncaptured mouse clicks arrive as touch-like events.
            forward(NativeBridge.MOUSE_GENERIC, event, event.x, event.y)
        }
        // Any tap/click re-acquires capture (e.g. after the notification shade).
        if (event.actionMasked == MotionEvent.ACTION_UP && !hasPointerCapture()) {
            requestPointerCapture()
        }
        return true
    }

    private fun forward(kind: Int, event: MotionEvent, x: Float, y: Float) {
        NativeBridge.nativeMouseEvent(
            kind,
            event.actionMasked,
            event.buttonState,
            x,
            y,
            event.getAxisValue(MotionEvent.AXIS_VSCROLL),
            event.getAxisValue(MotionEvent.AXIS_HSCROLL),
        )
    }

    override fun onCheckIsTextEditor(): Boolean = false

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? = null

    companion object {
        private const val TAG = "vrterm"
    }
}
