package dev.silky.mobile;

import android.view.Surface;

/**
 * Entry points into the native silky_flat platform. Registered from JNI_OnLoad and
 * always called on the UI thread, which is silky_flat's main thread.
 *
 * Coordinates are in physical pixels relative to the view; text offsets are
 * UTF-16 code units.
 */
final class SilkyNative {
    private SilkyNative() {}

    static native void onCreate(SilkyActivity activity, float density, boolean dark, float refreshRate,
                                int screenWidth, int screenHeight);
    static native void onDestroy();
    /** 0 = started, 1 = resumed, 2 = paused, 3 = stopped. */
    static native void onLifecycle(int phase);
    static native void onWindowFocusChanged(boolean focused);
    static native void onConfigurationChanged(float density, boolean dark, float refreshRate,
                                              int screenWidth, int screenHeight);
    static native void onLowMemory();
    /** System touch thresholds (ViewConfiguration): distances in dp, times in milliseconds. */
    static native void onTouchTuning(float slop, int holdMs, int repeatMs, float repeatReach);

    static native void onSurfaceCreated(Surface surface);
    static native void onSurfaceChanged(int width, int height);
    static native void onSurfaceRedrawNeeded();
    static native void onSurfaceDestroyed();
    /** A Choreographer frame (see {@link SilkyActivity#requestFrame}); frameTimeNanos is its vsync time. */
    static native void onFrame(long frameTimeNanos);

    /** Safe-area insets (system bars and display cutout), then IME insets. */
    static native void onInsets(int safeLeft, int safeTop, int safeRight, int safeBottom,
                                int imeLeft, int imeTop, int imeRight, int imeBottom);

    /** action: 0 = start, 1 = move, 2 = end, 3 = cancel. */
    static native boolean onTouch(int action, int pointerId, float x, float y, float pressure, long eventTimeNanos);
    /** action: 0 = button down, 1 = button up, 2 = move, 3 = scroll, 4 = exit. */
    static native boolean onMouse(int action, float x, float y, int button, int metaState, float scrollX, float scrollY);
    /** action: KeyEvent.ACTION_DOWN or ACTION_UP. Returns whether silky_flat consumed the key. */
    static native boolean onKey(int action, int keyCode, int unicodeChar, int metaState, int repeatCount);
    /** Returns whether silky_flat consumed the back gesture. */
    static native boolean onBackPressed();

    static native void imeCommitText(String text, int newCursorPosition);
    static native void imeSetComposingText(String text, int newCursorPosition);
    static native void imeSetComposingRegion(int start, int end);
    static native void imeFinishComposingText();
    static native void imeDeleteSurroundingText(int beforeLength, int afterLength);
    static native void imeSetSelection(int start, int end);
    static native void imeBeginBatchEdit();
    static native void imeEndBatchEdit();
    /** {selectionStart, selectionEnd, composingStart, composingEnd, length}, or null without a text input. */
    static native int[] imeGetState();
    /**
     * Starts an input session: ends any composition left from the previous one
     * and returns the initial state, as {@link #imeGetState}.
     */
    static native int[] imeStartSession();
    static native String imeGetText(int start, int end);
    static native void imePerformEditorAction(int action);
    static native boolean imePerformContextMenuAction(int id);

    /** Result of {@link SilkyActivity#pickFiles}: copied paths, or null paths and a null error when cancelled. */
    static native void onFilesPicked(int requestId, String[] paths, String error);
    /** Result of {@link SilkyActivity#exportFile}: where the file is now, or null and an error. */
    static native void onFileExported(int requestId, String location, String error);
    /** Result of {@link SilkyActivity#renderPage}: the page's HTML as a JSON string literal, or null and an error. */
    static native void onPageRendered(int requestId, String html, String error);
}
