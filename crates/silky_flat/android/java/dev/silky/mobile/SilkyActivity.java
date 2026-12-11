package dev.silky.mobile;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.UiModeManager;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ContentResolver;
import android.content.ClipboardManager;
import android.content.ComponentCallbacks2;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.fonts.Font;
import android.graphics.Rect;
import android.hardware.display.DisplayManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.text.InputType;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.ActionMode;
import android.view.Choreographer;
import android.view.Display;
import android.view.Menu;
import android.view.MenuItem;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.Window;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
import android.webkit.MimeTypeMap;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;

/**
 * Hosts a silky_flat application. Everything here only adapts Android callbacks for
 * the native side; the application itself lives in Rust.
 *
 * The native library is named by the activity's {@code silky.lib_name}
 * meta-data in AndroidManifest.xml.
 */
public class SilkyActivity extends Activity {
    private static final String TAG = "silky";

    /**
     * The instance silky_flat renders into. The native side holds one window, so
     * callbacks from any other instance are stale: a replaced activity can be
     * stopped and destroyed after its successor was created, and passing that
     * on would tear down the successor's surface.
     */
    private static SilkyActivity current;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private SilkyView view;

    // Text input state, written by native code and read by SilkyView.
    boolean textInputActive;
    int inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
    int imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN | EditorInfo.IME_FLAG_NO_EXTRACT_UI
            | EditorInfo.IME_FLAG_NO_ENTER_ACTION;

    private int statusBarStyle;

    /**
     * Reports refresh rate changes (the system switching display modes) the
     * same way as a configuration change.
     */
    private final DisplayManager.DisplayListener displayListener = new DisplayManager.DisplayListener() {
        @Override
        public void onDisplayAdded(int displayId) {
        }

        @Override
        public void onDisplayRemoved(int displayId) {
        }

        @Override
        public void onDisplayChanged(int displayId) {
            Display display = currentDisplay();
            if (isCurrent() && display != null && display.getDisplayId() == displayId) {
                int[] screen = screenSize();
                SilkyNative.onConfigurationChanged(density(), isDark(getResources().getConfiguration()), refreshRate(),
                        screen[0], screen[1]);
            }
        }
    };

    private static final int PICK_FILES_REQUEST = 0x6770;
    private static final int PICK_FOLDER_REQUEST = 0x6771;
    private static final int NOTIFY_PERMISSION_REQUEST = 0x6772;
    private static final int STORAGE_PERMISSION_REQUEST = 0x6773;
    private static final int PICK_FOLDER_PATH_REQUEST = 0x6774;
    private static final String NOTIFY_CHANNEL = "silky";
    /** renderPage：加载完以后等脚本多久、最长等多久 */
    private static final long RENDER_SETTLE_MS = 2500;
    private static final long RENDER_TIMEOUT_MS = 30000;
    private static final String PREFS = "silky";
    private static final String PREF_NOTIFY_ASKED = "notify_asked";
    /** 每条通知一个编号：新的不顶掉还没看的旧的 */
    private static int notifyId;
    /** Bounds of a copied folder: picking a whole storage root must not fill the cache or never end. */
    private static final int PICK_MAX_DEPTH = 8;
    private static final int PICK_MAX_FILES = 8192;
    /** Largest document copied for a file pick; bigger ones fail instead of filling the cache. */
    private static final long PICK_MAX_BYTES = 512L << 20;
    /**
     * The native request waiting for the document picker, or -1. Static: the
     * result is delivered to whichever instance is current when the picker
     * returns, which may have replaced the one that opened it.
     */
    private static int pendingPick = -1;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        System.loadLibrary(nativeLibraryName());

        Window window = getWindow();
        // Draw edge to edge; system bars, cutouts and the keyboard are reported
        // to silky_flat as insets instead of shrinking the window.
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
        } else {
            window.getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        }
        window.setStatusBarColor(Color.TRANSPARENT);
        window.setNavigationBarColor(Color.TRANSPARENT);
        window.setNavigationBarContrastEnforced(false);
        window.setStatusBarContrastEnforced(false);
        WindowManager.LayoutParams attributes = window.getAttributes();
        attributes.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= 30
                ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        window.setAttributes(attributes);
        // Unlike STATE_HIDDEN, STATE_UNCHANGED lets the system bring the keyboard
        // back when the user returns to a text input it was open for, and it
        // doesn't pop up a keyboard the user had dismissed.
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                | WindowManager.LayoutParams.SOFT_INPUT_STATE_UNCHANGED);

        current = this;
        view = new SilkyView(this);
        setContentView(view);
        view.requestFocus();

        int[] screen = screenSize();
        SilkyNative.onCreate(this, density(), isDark(getResources().getConfiguration()), refreshRate(),
                screen[0], screen[1]);
        sendTouchTuning();
        applyStatusBarStyle();
        // Android 13+ with android:enableOnBackInvokedCallback (and every app
        // targeting 36+) no longer gets onBackPressed or KEYCODE_BACK.
        if (Build.VERSION.SDK_INT >= 33) {
            OnBackInvokedCallback callback = this::handleBack;
            backCallback = callback;
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
        }
        DisplayManager displays = (DisplayManager) getSystemService(Context.DISPLAY_SERVICE);
        if (displays != null) {
            displays.registerDisplayListener(displayListener, handler);
        }
    }

    boolean isCurrent() {
        return current == this;
    }

    private String nativeLibraryName() {
        try {
            ActivityInfo info = getPackageManager().getActivityInfo(getComponentName(), PackageManager.GET_META_DATA);
            if (info.metaData != null) {
                String name = info.metaData.getString("silky.lib_name");
                if (name != null) {
                    return name;
                }
            }
        } catch (PackageManager.NameNotFoundException ignored) {
        }
        return "main";
    }

    private float density() {
        return getResources().getDisplayMetrics().density;
    }

    private static boolean isDark(Configuration configuration) {
        return (configuration.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
    }

    @SuppressWarnings("deprecation")
    private Display currentDisplay() {
        return Build.VERSION.SDK_INT >= 30 ? getDisplay() : getWindowManager().getDefaultDisplay();
    }

    private float refreshRate() {
        Display display = currentDisplay();
        return display != null ? display.getRefreshRate() : 60f;
    }

    private int[] screenSize() {
        if (Build.VERSION.SDK_INT >= 30) {
            Rect bounds = getWindowManager().getMaximumWindowMetrics().getBounds();
            return new int[] {bounds.width(), bounds.height()};
        }
        DisplayMetrics metrics = new DisplayMetrics();
        getWindowManager().getDefaultDisplay().getRealMetrics(metrics);
        return new int[] {metrics.widthPixels, metrics.heightPixels};
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (isCurrent()) {
            SilkyNative.onLifecycle(0);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (isCurrent()) {
            SilkyNative.onLifecycle(1);
        }
    }

    @Override
    protected void onPause() {
        if (isCurrent()) {
            SilkyNative.onLifecycle(2);
        }
        super.onPause();
    }

    @Override
    protected void onStop() {
        if (isCurrent()) {
            SilkyNative.onLifecycle(3);
        }
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback((OnBackInvokedCallback) backCallback);
        }
        DisplayManager displays = (DisplayManager) getSystemService(Context.DISPLAY_SERVICE);
        if (displays != null) {
            displays.unregisterDisplayListener(displayListener);
        }
        if (isCurrent()) {
            SilkyNative.onDestroy();
            current = null;
        }
        super.onDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (isCurrent()) {
            SilkyNative.onWindowFocusChanged(hasFocus);
        }
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        if (!isCurrent()) {
            return;
        }
        int[] screen = screenSize();
        SilkyNative.onConfigurationChanged(density(), isDark(configuration), refreshRate(), screen[0], screen[1]);
        sendTouchTuning();
        applyStatusBarStyle();
    }

    /** The user's touch thresholds (slop, long press, double tap), scaled for this display. */
    private void sendTouchTuning() {
        ViewConfiguration vc = ViewConfiguration.get(this);
        float d = density();
        SilkyNative.onTouchTuning(vc.getScaledTouchSlop() / d, ViewConfiguration.getLongPressTimeout(),
                ViewConfiguration.getDoubleTapTimeout(), vc.getScaledDoubleTapSlop() / d);
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        // UI_HIDDEN arrives every time the user leaves the app; it is not memory
        // pressure, and the lifecycle already reports it.
        if (isCurrent() && level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW
                && level != ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) {
            SilkyNative.onLowMemory();
        }
    }

    @Override
    public void onLowMemory() {
        super.onLowMemory();
        if (isCurrent()) {
            SilkyNative.onLowMemory();
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        handleBack();
    }

    /** Typed as Object so classes load on API levels without OnBackInvokedCallback. */
    private Object backCallback;

    private void handleBack() {
        if (!isCurrent() || !SilkyNative.onBackPressed()) {
            // Like a launcher's root activity: keep the app alive in the background.
            moveTaskToBack(true);
        }
    }

    // ---- Called from native code. Anything that may call back into native
    // code synchronously is posted, so it never runs inside a silky_flat update. ----

    /**
     * Frames come from this thread's Choreographer, not the NDK's: its frame
     * callbacks run after the touch events batched for the same vsync, so every
     * frame draws the finger's latest position. The NDK choreographer is a
     * separate vsync receiver whose callback lands before or after the input
     * batch at random, and dragged content steps zero, then two samples.
     * Static, so a callback posted by a replaced Activity still reaches native code.
     */
    private static final Choreographer.FrameCallback FRAME = SilkyNative::onFrame;

    void requestFrame() {
        Choreographer.getInstance().postFrameCallback(FRAME);
    }

    void showSoftKeyboard() {
        handler.post(() -> view.showKeyboard());
    }

    /** The floating cut / copy / paste toolbar over a text input, or null. */
    private ActionMode textMenu;

    /**
     * Long press on the focused text input: the system's floating text toolbar
     * over the given rectangle (view pixels). Items go back through the same
     * path as the input method's context menu actions.
     */
    void showTextMenu(float left, float top, float right, float bottom, boolean selection) {
        handler.post(() -> {
            closeTextMenu();
            Rect area = new Rect((int) left, (int) top, (int) Math.ceil(right), (int) Math.ceil(bottom));
            textMenu = view.startActionMode(new ActionMode.Callback2() {
                @Override
                public boolean onCreateActionMode(ActionMode mode, Menu menu) {
                    if (selection) {
                        menu.add(Menu.NONE, android.R.id.cut, 0, android.R.string.cut);
                        menu.add(Menu.NONE, android.R.id.copy, 1, android.R.string.copy);
                    }
                    ClipboardManager clipboard = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
                    if (clipboard != null && clipboard.hasPrimaryClip()) {
                        menu.add(Menu.NONE, android.R.id.paste, 2, android.R.string.paste);
                    }
                    menu.add(Menu.NONE, android.R.id.selectAll, 3, android.R.string.selectAll);
                    return true;
                }

                @Override
                public boolean onPrepareActionMode(ActionMode mode, Menu menu) {
                    return false;
                }

                @Override
                public boolean onActionItemClicked(ActionMode mode, MenuItem item) {
                    int id = item.getItemId();
                    mode.finish();
                    if (isCurrent()) {
                        SilkyNative.imePerformContextMenuAction(id);
                    }
                    return true;
                }

                @Override
                public void onDestroyActionMode(ActionMode mode) {
                    if (textMenu == mode) {
                        textMenu = null;
                    }
                }

                @Override
                public void onGetContentRect(ActionMode mode, View v, Rect outRect) {
                    outRect.set(area);
                }
            }, ActionMode.TYPE_FLOATING);
        });
    }

    /** Called on the UI thread: a new touch or the input going away dismisses the toolbar. */
    void closeTextMenu() {
        if (textMenu != null) {
            ActionMode menu = textMenu;
            textMenu = null;
            menu.finish();
        }
    }

    void hideSoftKeyboard() {
        handler.post(() -> view.hideKeyboard());
    }

    void setTextInputActive(boolean active) {
        handler.post(() -> {
            if (textInputActive == active) {
                return;
            }
            textInputActive = active;
            if (!active) {
                closeTextMenu();
            }
            view.restartInput();
            if (active) {
                view.showKeyboard();
            } else {
                view.hideKeyboard();
            }
        });
    }

    /**
     * Text input was active for the activity this one replaced. Unlike
     * setTextInputActive, this leaves the keyboard as the system restored it.
     */
    void restoreTextInput() {
        handler.post(() -> {
            if (!textInputActive) {
                textInputActive = true;
                view.restartInput();
            }
        });
    }

    void setInputConfig(int inputType, int imeOptions) {
        handler.post(() -> {
            if (this.inputType == inputType && this.imeOptions == imeOptions) {
                return;
            }
            this.inputType = inputType;
            this.imeOptions = imeOptions;
            if (textInputActive) {
                view.restartInput();
            }
        });
    }

    void restartInput() {
        handler.post(() -> view.restartInput());
    }

    void updateSelection(int selStart, int selEnd, int compStart, int compEnd) {
        view.updateSelection(selStart, selEnd, compStart, compEnd);
    }

    String getClipboardText() {
        ClipboardManager clipboard = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        ClipData clip = clipboard != null ? clipboard.getPrimaryClip() : null;
        if (clip == null || clip.getItemCount() == 0) {
            return null;
        }
        CharSequence text = clip.getItemAt(0).coerceToText(this);
        return text != null ? text.toString() : null;
    }

    void setClipboardText(String text) {
        ClipboardManager clipboard = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        if (clipboard != null) {
            clipboard.setPrimaryClip(ClipData.newPlainText("text", text));
        }
    }

    void openUrl(String url) {
        handler.post(() -> {
            Uri uri = Uri.parse(url);
            String scheme = uri.getScheme();
            if (!isOpenableScheme(scheme)) {
                Log.w(TAG, "refusing to open a URL with scheme " + scheme);
                return;
            }
            // Treat the URL like a link in a browser, as it may come from
            // untrusted content: only activities that declare themselves safe
            // for that (CATEGORY_BROWSABLE) may handle it.
            Intent intent = new Intent(Intent.ACTION_VIEW, uri);
            intent.addCategory(Intent.CATEGORY_BROWSABLE);
            try {
                startActivity(intent);
            } catch (Exception e) {
                // The URL itself may carry tokens; keep it out of the log. So
                // does the exception: ActivityNotFoundException quotes the
                // intent, data included for most schemes.
                Log.w(TAG, "cannot open a " + scheme + " URL: " + e.getClass().getSimpleName());
            }
        });
    }

    /** Local files, content providers and inline scripts are never opened from a URL. */
    private static boolean isOpenableScheme(String scheme) {
        if (scheme == null) {
            return false;
        }
        switch (scheme.toLowerCase(Locale.ROOT)) {
            case "file":
            case "content":
            case "javascript":
            case "data":
                return false;
            default:
                return true;
        }
    }

    void moveToBack() {
        handler.post(() -> moveTaskToBack(true));
    }

    void quit() {
        handler.post(() -> {
            finishAndRemoveTask();
            System.exit(0);
        });
    }

    /**
     * 通知权限：Android 13 起要用户同意，弹框只能在前台弹，所以由用户的操作（打开通知开关、发消息）触发。
     * 只问一次，记在偏好里；拒绝了的用户可以去系统设置里打开
     */
    void requestNotificationPermission() {
        if (Build.VERSION.SDK_INT < 33) {
            return;
        }
        handler.post(() -> {
            if (!isCurrent() || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) {
                return;
            }
            SharedPreferences prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
            if (prefs.getBoolean(PREF_NOTIFY_ASKED, false)) {
                return;
            }
            prefs.edit().putBoolean(PREF_NOTIFY_ASKED, true).apply();
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, NOTIFY_PERMISSION_REQUEST);
        });
    }

    /** 一条系统通知，点按回到应用。没有权限（或用户关了这个应用的通知）时什么都不发 */
    void postNotification(String title, String body) {
        handler.post(() -> {
            NotificationManager manager = getSystemService(NotificationManager.class);
            if (manager == null || !manager.areNotificationsEnabled()) {
                return;
            }
            if (manager.getNotificationChannel(NOTIFY_CHANNEL) == null) {
                // 渠道名显示在系统的通知设置里：用应用名
                CharSequence name = getApplicationInfo().loadLabel(getPackageManager());
                manager.createNotificationChannel(new NotificationChannel(NOTIFY_CHANNEL, name, NotificationManager.IMPORTANCE_DEFAULT));
            }
            // singleTask：点按把已有的任务带回前台，不另起一个
            Intent open = new Intent(this, getClass()).setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            PendingIntent tap = PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            // 状态栏只画图标的形状：应用提供单色的 ic_notification 就用它（壳不认识应用的 R 类，按名字找），否则退回启动图标
            int icon = getResources().getIdentifier("ic_notification", "drawable", getPackageName());
            Notification notification = new Notification.Builder(this, NOTIFY_CHANNEL)
                    .setSmallIcon(icon != 0 ? icon : getApplicationInfo().icon)
                    .setContentTitle(title)
                    .setContentText(body)
                    .setStyle(new Notification.BigTextStyle().bigText(body))
                    .setContentIntent(tap)
                    .setAutoCancel(true)
                    .build();
            try {
                manager.notify(++notifyId, notification);
            } catch (RuntimeException e) {
                Log.w(TAG, "cannot post a notification: " + e.getClass().getSimpleName());
            }
        });
    }

    /**
     * 开着前台服务（SilkyService）时应用切到后台也不会被系统杀掉：长任务开始时打开、全部结束时关掉。
     * title、text 是常驻通知上的字。Android 12 起应用在后台时启动前台服务会被拒绝，这时就不保活
     */
    void setKeepAlive(boolean on, String title, String text) {
        Context app = getApplicationContext();
        Intent intent = new Intent(app, SilkyService.class);
        try {
            if (on) {
                intent.putExtra(SilkyService.EXTRA_TITLE, title).putExtra(SilkyService.EXTRA_TEXT, text);
                app.startForegroundService(intent);
            } else {
                app.stopService(intent);
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot switch the foreground service: " + e.getClass().getSimpleName());
        }
    }

    /**
     * 在一个不显示的 WebView 里打开网页、跑一会儿脚本，交出那时的整个 HTML（本地 Agent 读靠脚本才出内容的网页）。
     * 结果经 SilkyNative.onPageRendered 交回：html 是 evaluateJavascript 给的 JSON 字符串。页面加载完再等 RENDER_SETTLE_MS
     * 让脚本把内容填上；RENDER_TIMEOUT_MS 还没加载完的，有多少交多少
     */
    void renderPage(int requestId, String url) {
        handler.post(() -> {
            final WebView view = new WebView(this);
            final boolean[] done = {false};
            WebSettings settings = view.getSettings();
            settings.setJavaScriptEnabled(true);
            settings.setDomStorageEnabled(true);
            // 图片不加载：只要文字
            settings.setBlockNetworkImage(true);
            // 不挂在界面上也要有个尺寸：按窗口大小的页面才会把内容排出来
            view.layout(0, 0, Math.max(getWindow().getDecorView().getWidth(), 360), Math.max(getWindow().getDecorView().getHeight(), 640));
            Runnable grab = () -> {
                if (done[0]) {
                    return;
                }
                view.evaluateJavascript("document.documentElement.outerHTML", html -> {
                    if (done[0]) {
                        return;
                    }
                    done[0] = true;
                    SilkyNative.onPageRendered(requestId, html, null);
                    view.destroy();
                });
            };
            view.setWebViewClient(new WebViewClient() {
                @Override
                public void onPageFinished(WebView v, String loaded) {
                    handler.removeCallbacks(grab);
                    handler.postDelayed(grab, RENDER_SETTLE_MS);
                }

                @Override
                public void onReceivedError(WebView v, WebResourceRequest request, WebResourceError error) {
                    if (!request.isForMainFrame() || done[0]) {
                        return;
                    }
                    done[0] = true;
                    handler.removeCallbacks(grab);
                    SilkyNative.onPageRendered(requestId, null, String.valueOf(error.getDescription()));
                    view.destroy();
                }
            });
            handler.postDelayed(grab, RENDER_TIMEOUT_MS);
            view.loadUrl(url);
        });
    }

    /** 0 = follow the system, 1 = dark content, 2 = light content. */
    void setStatusBarStyle(int style) {
        handler.post(() -> {
            statusBarStyle = style;
            applyStatusBarStyle();
        });
    }

    /** 0 = follow the system, 1 = light, 2 = dark. Android 12 起才能按应用设；系统记着它，下次启动的底色也对 */
    void setNightMode(int mode) {
        if (Build.VERSION.SDK_INT < 31) {
            return;
        }
        handler.post(() -> {
            UiModeManager manager = getSystemService(UiModeManager.class);
            if (manager != null) {
                manager.setApplicationNightMode(mode == 2 ? UiModeManager.MODE_NIGHT_YES
                        : mode == 1 ? UiModeManager.MODE_NIGHT_NO : UiModeManager.MODE_NIGHT_AUTO);
            }
            // 换回跟随系统而外观没变（定的深色、系统也是深色）时不会有配置变化，Rust 那边还拿着定下时的值：
            // 这里再报一次眼下的配置。外观变了的话随后的 onConfigurationChanged 会再报一次对的
            if (mode == 0) {
                handler.post(() -> {
                    if (isCurrent()) {
                        int[] screen = screenSize();
                        SilkyNative.onConfigurationChanged(density(), isDark(getResources().getConfiguration()),
                                refreshRate(), screen[0], screen[1]);
                    }
                });
            }
        });
    }

    @SuppressWarnings("deprecation")
    private void applyStatusBarStyle() {
        boolean darkContent = statusBarStyle == 1
                || (statusBarStyle == 0 && !isDark(getResources().getConfiguration()));
        Window window = getWindow();
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController controller = window.getInsetsController();
            if (controller != null) {
                int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                controller.setSystemBarsAppearance(darkContent ? mask : 0, mask);
            }
        } else {
            View decor = window.getDecorView();
            int flags = decor.getSystemUiVisibility();
            int light = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            decor.setSystemUiVisibility(darkContent ? flags | light : flags & ~light);
        }
    }

    void setKeepScreenOn(boolean on) {
        handler.post(() -> {
            if (on) {
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            } else {
                getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            }
        });
    }

    String getLocaleTag() {
        return getResources().getConfiguration().getLocales().get(0).toLanguageTag();
    }

    /**
     * Where the installer extracted the APK's native libraries: the only place
     * this app may execute files from (API 29+), so bundled helper programs
     * ship as {@code lib*.so} and run from here.
     */
    String getNativeLibPath() {
        return getApplicationInfo().nativeLibraryDir;
    }

    /** The app's private storage directory; app processes have no writable home directory. */
    String getFilesPath() {
        File dir = getFilesDir();
        return dir != null ? dir.getAbsolutePath() : null;
    }

    /**
     * The root of shared storage ({@code /storage/emulated/0}) when the app may
     * use it through plain paths: "All files access" from API 30 on, the storage
     * permission (with legacy storage) on API 29. Null otherwise.
     */
    String getSharedPath() {
        boolean granted = Build.VERSION.SDK_INT >= 30
                ? Environment.isExternalStorageManager()
                : checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
        File root = Environment.getExternalStorageDirectory();
        return granted && root != null ? root.getAbsolutePath() : null;
    }

    /**
     * Asks for "All files access": the system settings page for this app from
     * API 30 on (the overall list where a vendor build lacks the per-app page),
     * the storage permission dialog on API 29. Native code reads the outcome
     * again through {@link #getSharedPath} when the activity resumes.
     */
    void requestAllFilesAccess() {
        handler.post(() -> {
            if (!isCurrent()) {
                return;
            }
            if (Build.VERSION.SDK_INT < 30) {
                requestPermissions(new String[] {Manifest.permission.READ_EXTERNAL_STORAGE, Manifest.permission.WRITE_EXTERNAL_STORAGE}, STORAGE_PERMISSION_REQUEST);
                return;
            }
            try {
                startActivity(new Intent(android.provider.Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:" + getPackageName())));
            } catch (ActivityNotFoundException e) {
                try {
                    startActivity(new Intent(android.provider.Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                } catch (ActivityNotFoundException ignored) {
                    // No settings page for it on this build: nothing to open.
                }
            }
        });
    }

    /**
     * Opens the folder picker and reports the folder's real path instead of a
     * copy, for callers that hold "All files access". Only folders of the
     * device's own storage have one; others (cloud providers, Downloads
     * shortcuts) report an error.
     */
    void pickFolderPath(int requestId) {
        handler.post(() -> {
            if (pendingPick != -1) {
                SilkyNative.onFilesPicked(pendingPick, null, null);
                pendingPick = -1;
            }
            try {
                startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), PICK_FOLDER_PATH_REQUEST);
                pendingPick = requestId;
            } catch (ActivityNotFoundException e) {
                SilkyNative.onFilesPicked(requestId, null, "no app on this device can pick folders");
            }
        });
    }

    /**
     * The path of a folder picked from ExternalStorageProvider: its tree
     * document id is {@code <volume>:<relative path>}, where the volume is
     * {@code primary} for internal shared storage or a card's UUID. Null for
     * other providers.
     */
    private static String treePath(Uri tree) {
        if (!"com.android.externalstorage.documents".equals(tree.getAuthority())) {
            return null;
        }
        String id = DocumentsContract.getTreeDocumentId(tree);
        int colon = id.indexOf(':');
        if (colon < 0) {
            return null;
        }
        String volume = id.substring(0, colon);
        String rel = id.substring(colon + 1);
        String root = "primary".equalsIgnoreCase(volume) ? Environment.getExternalStorageDirectory().getAbsolutePath() : "/storage/" + volume;
        return rel.isEmpty() ? root : root + "/" + rel;
    }

    /**
     * Opens the system document picker. The chosen documents are copied into
     * the cache directory, as content URIs are not paths native code can open,
     * and reported through {@link SilkyNative#onFilesPicked}: paths, or null
     * paths and a null error when the user cancelled.
     */
    void pickFiles(int requestId, String[] mimeTypes, boolean multiple) {
        handler.post(() -> {
            if (pendingPick != -1) {
                // Only one picker can be open; the older request counts as cancelled.
                SilkyNative.onFilesPicked(pendingPick, null, null);
                pendingPick = -1;
            }
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            if (mimeTypes != null && mimeTypes.length == 1) {
                intent.setType(mimeTypes[0]);
            } else {
                intent.setType("*/*");
                if (mimeTypes != null && mimeTypes.length > 1) {
                    intent.putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes);
                }
            }
            intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple);
            try {
                startActivityForResult(intent, PICK_FILES_REQUEST);
                pendingPick = requestId;
            } catch (ActivityNotFoundException e) {
                // Some stripped-down systems have no documents UI; GET_CONTENT
                // reaches gallery and file manager apps instead.
                intent.setAction(Intent.ACTION_GET_CONTENT);
                try {
                    startActivityForResult(intent, PICK_FILES_REQUEST);
                    pendingPick = requestId;
                } catch (ActivityNotFoundException e2) {
                    SilkyNative.onFilesPicked(requestId, null, "no app on this device can pick files");
                }
            }
        });
    }

    /** Same contract as {@link #pickFiles}: one path, a copy of the folder. */
    void pickFolder(int requestId) {
        handler.post(() -> {
            if (pendingPick != -1) {
                SilkyNative.onFilesPicked(pendingPick, null, null);
                pendingPick = -1;
            }
            try {
                startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), PICK_FOLDER_REQUEST);
                pendingPick = requestId;
            } catch (ActivityNotFoundException e) {
                SilkyNative.onFilesPicked(requestId, null, "no app on this device can pick folders");
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if ((requestCode != PICK_FILES_REQUEST && requestCode != PICK_FOLDER_REQUEST && requestCode != PICK_FOLDER_PATH_REQUEST) || pendingPick == -1) {
            return;
        }
        int requestId = pendingPick;
        pendingPick = -1;
        if (requestCode == PICK_FOLDER_PATH_REQUEST) {
            Uri tree = resultCode == RESULT_OK && data != null ? data.getData() : null;
            if (tree == null) {
                SilkyNative.onFilesPicked(requestId, null, null);
                return;
            }
            String path = treePath(tree);
            if (path == null) {
                SilkyNative.onFilesPicked(requestId, null, "pick a folder on this device's storage");
            } else {
                SilkyNative.onFilesPicked(requestId, new String[] {path}, null);
            }
            return;
        }
        if (requestCode == PICK_FOLDER_REQUEST) {
            Uri tree = resultCode == RESULT_OK && data != null ? data.getData() : null;
            if (tree == null) {
                SilkyNative.onFilesPicked(requestId, null, null);
                return;
            }
            copyOffThread(requestId, () -> copyPickedFolder(getContentResolver(), tree, new File(getCacheDir(), "picked")));
            return;
        }
        List<Uri> uris = new ArrayList<>();
        if (resultCode == RESULT_OK && data != null) {
            ClipData clip = data.getClipData();
            if (clip != null) {
                for (int i = 0; i < clip.getItemCount(); i++) {
                    Uri uri = clip.getItemAt(i).getUri();
                    if (uri != null) {
                        uris.add(uri);
                    }
                }
            } else if (data.getData() != null) {
                uris.add(data.getData());
            }
        }
        if (uris.isEmpty()) {
            SilkyNative.onFilesPicked(requestId, null, null);
            return;
        }
        ContentResolver resolver = getContentResolver();
        File dir = new File(getCacheDir(), "picked");
        copyOffThread(requestId, () -> copyPicked(resolver, uris, dir));
    }

    /**
     * Copies a file the app wrote into its private storage to the public
     * Downloads collection, under {@code Download/<subdir>}, where file manager
     * apps and other apps can see it. Needs no permission from API 29 on.
     * Reports the location shown to the user (e.g. {@code Download/Silky/a.rs};
     * MediaStore renames instead of overwriting) through
     * {@link SilkyNative#onFileExported}, or a null location and an error.
     */
    void exportFile(int requestId, String path, String name, String subdir) {
        ContentResolver resolver = getContentResolver();
        new Thread(() -> {
            String location = null;
            String error = null;
            Uri uri = null;
            try {
                String ext = MimeTypeMap.getFileExtensionFromUrl(Uri.encode(name));
                String mime = ext != null ? MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext.toLowerCase(Locale.ROOT)) : null;
                ContentValues values = new ContentValues();
                values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
                // Unknown types as octet-stream: a text/plain guess would make MediaStore append ".txt" to "main.rs".
                values.put(MediaStore.MediaColumns.MIME_TYPE, mime != null ? mime : "application/octet-stream");
                values.put(MediaStore.MediaColumns.RELATIVE_PATH, "Download/" + subdir);
                values.put(MediaStore.MediaColumns.IS_PENDING, 1);
                uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
                if (uri == null) {
                    throw new IOException("MediaStore refused the file");
                }
                try (InputStream in = new FileInputStream(path); OutputStream out = resolver.openOutputStream(uri)) {
                    if (out == null) {
                        throw new IOException("cannot open the download for writing");
                    }
                    byte[] buffer = new byte[64 * 1024];
                    int n;
                    while ((n = in.read(buffer)) > 0) {
                        out.write(buffer, 0, n);
                    }
                }
                ContentValues done = new ContentValues();
                done.put(MediaStore.MediaColumns.IS_PENDING, 0);
                resolver.update(uri, done, null, null);
                String shown = name;
                try (Cursor c = resolver.query(uri, new String[] {MediaStore.MediaColumns.DISPLAY_NAME}, null, null, null)) {
                    if (c != null && c.moveToFirst() && c.getString(0) != null) {
                        shown = c.getString(0);
                    }
                }
                location = "Download/" + subdir + "/" + shown;
            } catch (IOException | RuntimeException e) {
                error = e.getMessage() != null ? e.getMessage() : e.getClass().getSimpleName();
                if (uri != null) {
                    try {
                        resolver.delete(uri, null, null);
                    } catch (RuntimeException ignored) {
                        // Leave the pending entry; MediaStore drops stale pending items itself.
                    }
                }
            }
            String result = location;
            String failure = error;
            handler.post(() -> SilkyNative.onFileExported(requestId, result, failure));
        }, "silky-export-file").start();
    }

    private interface PickCopy {
        String[] run() throws IOException;
    }

    /** Reading a document can block on a cloud provider: copy off the UI thread. */
    private void copyOffThread(int requestId, PickCopy copy) {
        new Thread(() -> {
            String[] paths = null;
            String error = null;
            try {
                paths = copy.run();
            } catch (IOException | RuntimeException e) {
                error = e.getMessage() != null ? e.getMessage() : e.getClass().getSimpleName();
            }
            String[] result = paths;
            String failure = error;
            handler.post(() -> SilkyNative.onFilesPicked(requestId, result, failure));
        }, "silky-pick-files").start();
    }

    /** Replaces the previous pick's copies with copies of {@code uris}. */
    private static String[] copyPicked(ContentResolver resolver, List<Uri> uris, File dir) throws IOException {
        clearPicked(dir);
        String[] paths = new String[uris.size()];
        for (int i = 0; i < uris.size(); i++) {
            Uri uri = uris.get(i);
            // A directory per document: the copy keeps its name, a model's files find each other by name.
            File sub = new File(dir, Integer.toString(i));
            if (!sub.mkdirs()) {
                throw new IOException("cannot create " + sub);
            }
            File out = new File(sub, safeName(displayName(resolver, uri)));
            copyDocument(resolver, uri, out, new long[1]);
            paths[i] = out.getAbsolutePath();
        }
        return paths;
    }

    /** Replaces the previous pick's copies with a copy of the folder {@code tree}. */
    private static String[] copyPickedFolder(ContentResolver resolver, Uri tree, File dir) throws IOException {
        clearPicked(dir);
        File out = new File(dir, "folder");
        if (!out.mkdirs()) {
            throw new IOException("cannot create " + out);
        }
        copyChildren(resolver, tree, DocumentsContract.getTreeDocumentId(tree), out, 0, new long[2]);
        return new String[] {out.getAbsolutePath()};
    }

    /** {@code used} holds the bytes and the files copied so far. */
    private static void copyChildren(ContentResolver resolver, Uri tree, String parent, File out, int depth, long[] used) throws IOException {
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parent);
        String[] columns = {DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE};
        try (Cursor cursor = resolver.query(children, columns, null, null, null)) {
            while (cursor != null && cursor.moveToNext()) {
                String id = cursor.getString(0);
                String name = cursor.getString(1);
                // Names stay exact: a model refers to its files by them. Anything that could leave the folder is skipped.
                if (id == null || name == null || name.isEmpty() || name.contains("/") || name.equals(".") || name.equals("..")) {
                    continue;
                }
                File target = new File(out, name);
                if (DocumentsContract.Document.MIME_TYPE_DIR.equals(cursor.getString(2))) {
                    if (depth < PICK_MAX_DEPTH && target.mkdir()) {
                        copyChildren(resolver, tree, id, target, depth + 1, used);
                    }
                } else {
                    if (++used[1] > PICK_MAX_FILES) {
                        throw new IOException("the folder has more than " + PICK_MAX_FILES + " files");
                    }
                    copyDocument(resolver, DocumentsContract.buildDocumentUriUsingTree(tree, id), target, used);
                }
            }
        }
    }

    /** Copies one document; {@code used[0]} counts bytes towards the limit of the whole pick. */
    private static void copyDocument(ContentResolver resolver, Uri uri, File out, long[] used) throws IOException {
        try (InputStream in = resolver.openInputStream(uri); OutputStream os = new FileOutputStream(out)) {
            if (in == null) {
                throw new IOException("the document cannot be opened");
            }
            byte[] buffer = new byte[64 * 1024];
            int n;
            while ((n = in.read(buffer)) > 0) {
                used[0] += n;
                if (used[0] > PICK_MAX_BYTES) {
                    throw new IOException("the document is larger than " + (PICK_MAX_BYTES >> 20) + " MB");
                }
                os.write(buffer, 0, n);
            }
        } catch (IOException | RuntimeException e) {
            out.delete();
            throw e;
        }
    }

    private static void clearPicked(File dir) throws IOException {
        deleteTree(dir);
        if (!dir.mkdirs()) {
            throw new IOException("cannot create " + dir);
        }
    }

    private static void deleteTree(File f) {
        File[] children = f.listFiles();
        if (children != null) {
            for (File c : children) {
                deleteTree(c);
            }
        }
        f.delete();
    }

    private static String displayName(ContentResolver resolver, Uri uri) {
        try (Cursor cursor = resolver.query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst() && !cursor.isNull(0)) {
                return cursor.getString(0);
            }
        } catch (RuntimeException ignored) {
        }
        String last = uri.getLastPathSegment();
        return last != null ? last : "document";
    }

    /** A file name that stays inside the cache directory: no separators, no leading dots, bounded length. */
    private static String safeName(String name) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < name.length() && out.length() < 96; i++) {
            char c = name.charAt(i);
            boolean ok = Character.isLetterOrDigit(c) || c == '.' || c == '-' || c == '_';
            out.append(ok && !(c == '.' && out.length() == 0) ? c : '_');
        }
        return out.length() > 0 ? out.toString() : "document";
    }

    int getThermalStatus() {
        PowerManager power = (PowerManager) getSystemService(Context.POWER_SERVICE);
        return power != null ? power.getCurrentThermalStatus() : 0;
    }

    /** Battery saver in bit 0, the thermal status from bit 8 (see power_saving on the Rust side). */
    int getPowerState() {
        PowerManager power = (PowerManager) getSystemService(Context.POWER_SERVICE);
        if (power == null) return 0;
        return (power.isPowerSaveMode() ? 1 : 0) | (power.getCurrentThermalStatus() << 8);
    }

    /**
     * Color fonts already parsed, by file path. Several COLRv1 fonts can take
     * turns (emoji and flags); rebuilding one per glyph parses megabytes.
     */
    private final HashMap<String, Font> emojiFonts = new HashMap<>();

    /**
     * Rasterizes one glyph of a color emoji font with the platform's renderer.
     * Android 13+ ships Noto Color Emoji as a COLRv1 vector font, which swash
     * (behind cosmic-text) cannot paint; Skia can. Returns
     * {left, top, width, height, pixels...}: the bounds relative to the glyph's
     * baseline origin in pixels, followed by non-premultiplied ARGB pixels row by
     * row. Null when the platform is too old or the glyph cannot be drawn.
     */
    int[] rasterizeEmoji(String fontPath, int glyphId, float sizePx) {
        if (Build.VERSION.SDK_INT < 31) {
            return null;
        }
        try {
            Font emojiFont = emojiFonts.get(fontPath);
            if (emojiFont == null) {
                emojiFont = new Font.Builder(new File(fontPath)).build();
                emojiFonts.put(fontPath, emojiFont);
            }
            Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            paint.setTextSize(sizePx);
            RectF box = new RectF();
            emojiFont.getGlyphBounds(glyphId, paint, box);
            int left = (int) Math.floor(box.left);
            int top = (int) Math.floor(box.top);
            int width = (int) Math.ceil(box.right) - left;
            int height = (int) Math.ceil(box.bottom) - top;
            if (width <= 0 || height <= 0) {
                return new int[] {0, 0, 0, 0};
            }
            Bitmap bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
            new Canvas(bitmap).drawGlyphs(
                    new int[] {glyphId}, 0, new float[] {-left, -top}, 0, 1, emojiFont, paint);
            int[] out = new int[4 + width * height];
            out[0] = left;
            out[1] = top;
            out[2] = width;
            out[3] = height;
            bitmap.getPixels(out, 4, width, 0, 0, width, height);
            bitmap.recycle();
            return out;
        } catch (Exception e) {
            Log.w("silky", "rasterizeEmoji failed", e);
            return null;
        }
    }
}
