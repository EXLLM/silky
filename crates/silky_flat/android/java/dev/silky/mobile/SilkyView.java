package dev.silky.mobile;

import android.content.Context;
import android.graphics.Insets;
import android.os.Build;
import android.util.Log;
import android.view.Display;
import android.view.DisplayCutout;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.WindowInsets;
import android.view.WindowInsetsAnimation;
import android.view.WindowInsetsController;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

import java.util.List;

/** The surface silky_flat renders into, and the source of its input events. */
final class SilkyView extends SurfaceView implements SurfaceHolder.Callback2 {
    private static final int TOUCH_START = 0;
    private static final int TOUCH_MOVE = 1;
    private static final int TOUCH_END = 2;
    private static final int TOUCH_CANCEL = 3;

    private static final int MOUSE_DOWN = 0;
    private static final int MOUSE_UP = 1;
    private static final int MOUSE_MOVE = 2;
    private static final int MOUSE_SCROLL = 3;
    private static final int MOUSE_EXIT = 4;

    private final SilkyActivity activity;
    private final InputMethodManager inputMethodManager;

    SilkyView(SilkyActivity activity) {
        super(activity);
        this.activity = activity;
        inputMethodManager = (InputMethodManager) activity.getSystemService(Context.INPUT_METHOD_SERVICE);
        getHolder().addCallback(this);
        setFocusable(true);
        setFocusableInTouchMode(true);

        setOnApplyWindowInsetsListener((view, insets) -> {
            dispatchInsets(insets);
            return WindowInsets.CONSUMED;
        });
        if (Build.VERSION.SDK_INT >= 30) {
            // Follow the keyboard frame by frame while it slides in and out.
            setWindowInsetsAnimationCallback(new WindowInsetsAnimation.Callback(
                    WindowInsetsAnimation.Callback.DISPATCH_MODE_STOP) {
                @Override
                public WindowInsets onProgress(WindowInsets insets, List<WindowInsetsAnimation> animations) {
                    dispatchInsets(insets);
                    return insets;
                }

                @Override
                public void onEnd(WindowInsetsAnimation animation) {
                    // A cancelled animation can leave its start frame as the last
                    // one sent: going to the background cancels the keyboard's hide
                    // right after a first onProgress at fraction 0. Nothing else
                    // sends the end state again, so do it here.
                    WindowInsets insets = getRootWindowInsets();
                    if (insets != null) {
                        dispatchInsets(insets);
                    }
                }
            });
        }
    }

    @SuppressWarnings("deprecation")
    private void dispatchInsets(WindowInsets insets) {
        if (!activity.isCurrent()) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 30) {
            Insets safe = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            Insets ime = insets.getInsets(WindowInsets.Type.ime());
            SilkyNative.onInsets(safe.left, safe.top, safe.right, safe.bottom,
                    ime.left, ime.top, ime.right, ime.bottom);
            return;
        }
        // API 29 reports the keyboard only as part of the system window insets.
        int left = insets.getStableInsetLeft();
        int top = insets.getStableInsetTop();
        int right = insets.getStableInsetRight();
        int bottom = insets.getStableInsetBottom();
        DisplayCutout cutout = insets.getDisplayCutout();
        if (cutout != null) {
            left = Math.max(left, cutout.getSafeInsetLeft());
            top = Math.max(top, cutout.getSafeInsetTop());
            right = Math.max(right, cutout.getSafeInsetRight());
            bottom = Math.max(bottom, cutout.getSafeInsetBottom());
        }
        int imeBottom = Math.max(0, insets.getSystemWindowInsetBottom() - insets.getStableInsetBottom());
        SilkyNative.onInsets(left, top, right, bottom, 0, 0, 0, imeBottom > 0 ? insets.getSystemWindowInsetBottom() : 0);
    }

    // ---- Surface ----

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        if (activity.isCurrent()) {
            SilkyNative.onSurfaceCreated(holder.getSurface());
            voteFrameRate(holder.getSurface());
        }
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (activity.isCurrent()) {
            SilkyNative.onSurfaceChanged(width, height);
            voteFrameRate(holder.getSurface());
        }
    }

    /**
     * Asks for the display's highest refresh rate at the current resolution
     * while this surface is updating. Without a vote many 90/120 Hz phones keep
     * an app drawing into a SurfaceView at 60 Hz. The system only counts the
     * vote while frames are coming, and only switches when it is seamless.
     */
    private void voteFrameRate(Surface surface) {
        if (Build.VERSION.SDK_INT < 30 || surface == null || !surface.isValid()) {
            return;
        }
        Display display = getDisplay();
        if (display == null) {
            return;
        }
        Display.Mode current = display.getMode();
        float max = current.getRefreshRate();
        for (Display.Mode mode : display.getSupportedModes()) {
            if (mode.getPhysicalWidth() == current.getPhysicalWidth()
                    && mode.getPhysicalHeight() == current.getPhysicalHeight()) {
                max = Math.max(max, mode.getRefreshRate());
            }
        }
        try {
            if (Build.VERSION.SDK_INT >= 31) {
                surface.setFrameRate(max, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT,
                        Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS);
            } else {
                surface.setFrameRate(max, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
            }
        } catch (RuntimeException e) {
            Log.w("silky", "setFrameRate failed", e);
        }
    }

    @Override
    public void surfaceRedrawNeeded(SurfaceHolder holder) {
        if (activity.isCurrent()) {
            SilkyNative.onSurfaceRedrawNeeded();
        }
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        // A stale instance's surface is not the one native code renders into.
        if (activity.isCurrent()) {
            SilkyNative.onSurfaceDestroyed();
        }
    }

    // ---- Touch and mouse ----

    /**
     * Android 14 reports touch times in nanoseconds; before that only whole
     * milliseconds. At 240 Hz touch sampling samples are ~4 ms apart, so the
     * millisecond rounding alone swings fling velocity by up to a quarter.
     */
    private static long eventTimeNanos(MotionEvent event) {
        return Build.VERSION.SDK_INT >= 34 ? event.getEventTimeNanos() : event.getEventTime() * 1_000_000L;
    }

    private static long historicalTimeNanos(MotionEvent event, int h) {
        return Build.VERSION.SDK_INT >= 34 ? event.getHistoricalEventTimeNanos(h)
                : event.getHistoricalEventTime(h) * 1_000_000L;
    }

    private static void touch(int action, MotionEvent event, int index) {
        SilkyNative.onTouch(action, event.getPointerId(index), event.getX(index), event.getY(index),
                event.getPressure(index), eventTimeNanos(event));
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        if (event.isFromSource(InputDevice.SOURCE_MOUSE)) {
            return onMouseEvent(event);
        }
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                activity.closeTextMenu();
                touch(TOUCH_START, event, event.getActionIndex());
                return true;
            case MotionEvent.ACTION_POINTER_DOWN:
                touch(TOUCH_START, event, event.getActionIndex());
                return true;
            case MotionEvent.ACTION_MOVE: {
                int pointers = event.getPointerCount();
                // Batched samples since the last frame keep fling velocity accurate.
                for (int h = 0; h < event.getHistorySize(); h++) {
                    for (int p = 0; p < pointers; p++) {
                        SilkyNative.onTouch(TOUCH_MOVE, event.getPointerId(p), event.getHistoricalX(p, h),
                                event.getHistoricalY(p, h), event.getHistoricalPressure(p, h),
                                historicalTimeNanos(event, h));
                    }
                }
                for (int p = 0; p < pointers; p++) {
                    touch(TOUCH_MOVE, event, p);
                }
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                touch(TOUCH_END, event, event.getActionIndex());
                return true;
            case MotionEvent.ACTION_CANCEL:
                for (int p = 0; p < event.getPointerCount(); p++) {
                    touch(TOUCH_CANCEL, event, p);
                }
                return true;
            default:
                return false;
        }
    }

    @Override
    public boolean onGenericMotionEvent(MotionEvent event) {
        if (event.isFromSource(InputDevice.SOURCE_CLASS_POINTER) && onMouseEvent(event)) {
            return true;
        }
        return super.onGenericMotionEvent(event);
    }

    private boolean onMouseEvent(MotionEvent event) {
        float x = event.getX();
        float y = event.getY();
        int meta = event.getMetaState();
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_BUTTON_PRESS:
                return SilkyNative.onMouse(MOUSE_DOWN, x, y, event.getActionButton(), meta, 0, 0);
            case MotionEvent.ACTION_BUTTON_RELEASE:
                return SilkyNative.onMouse(MOUSE_UP, x, y, event.getActionButton(), meta, 0, 0);
            case MotionEvent.ACTION_MOVE:
            case MotionEvent.ACTION_HOVER_MOVE:
            case MotionEvent.ACTION_HOVER_ENTER:
                return SilkyNative.onMouse(MOUSE_MOVE, x, y, event.getButtonState(), meta, 0, 0);
            case MotionEvent.ACTION_HOVER_EXIT:
                return SilkyNative.onMouse(MOUSE_EXIT, x, y, 0, meta, 0, 0);
            case MotionEvent.ACTION_SCROLL:
                return SilkyNative.onMouse(MOUSE_SCROLL, x, y, 0, meta,
                        event.getAxisValue(MotionEvent.AXIS_HSCROLL), event.getAxisValue(MotionEvent.AXIS_VSCROLL));
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_UP:
                // Reported through ACTION_BUTTON_PRESS / ACTION_BUTTON_RELEASE.
                return true;
            default:
                return false;
        }
    }

    // ---- Keys ----

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int keyCode = event.getKeyCode();
        int action = event.getAction();
        if (keyCode == KeyEvent.KEYCODE_BACK || action == KeyEvent.ACTION_MULTIPLE) {
            return super.dispatchKeyEvent(event);
        }
        int meta = event.getMetaState();
        int unicode = event.getUnicodeChar(meta & ~(KeyEvent.META_CTRL_MASK | KeyEvent.META_ALT_MASK
                | KeyEvent.META_META_MASK));
        if (SilkyNative.onKey(action, keyCode, unicode, meta, event.getRepeatCount())) {
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    // ---- Input method ----

    @Override
    public boolean onCheckIsTextEditor() {
        return activity.textInputActive;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        if (!activity.textInputActive) {
            return null;
        }
        info.inputType = activity.inputType;
        info.imeOptions = activity.imeOptions;
        // A new session starts without a composition. One can be left over
        // when the previous session closed while the text input was unfocused,
        // out of closeConnection's reach.
        int[] state = SilkyNative.imeStartSession();
        if (state != null) {
            info.initialSelStart = state[0];
            info.initialSelEnd = state[1];
        }
        return new SilkyInputConnection(this);
    }

    void restartInput() {
        inputMethodManager.restartInput(this);
    }

    void updateSelection(int selStart, int selEnd, int compStart, int compEnd) {
        inputMethodManager.updateSelection(this, selStart, selEnd, compStart, compEnd);
    }

    void showKeyboard() {
        if (!hasFocus()) {
            requestFocus();
        }
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController controller = getWindowInsetsController();
            if (controller != null) {
                controller.show(WindowInsets.Type.ime());
                return;
            }
        }
        inputMethodManager.showSoftInput(this, 0);
    }

    void hideKeyboard() {
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController controller = getWindowInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.ime());
                return;
            }
        }
        inputMethodManager.hideSoftInputFromWindow(getWindowToken(), 0);
    }
}
