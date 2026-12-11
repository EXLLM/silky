//! Calls from Rust into the Java shell (`dev.silky.mobile.SilkyActivity`).
//!
//! Every method here is safe to call from inside a silky_flat update: the Java side
//! posts anything that could synchronously call back into native code (such as
//! `InputMethodManager.restartInput`, which re-creates the input connection)
//! to the UI thread's message queue instead of running it inline.

use super::jni::{Env, jbool_value, jfloat_value, jint_value, jmethodID, jobject, jobject_value};

pub(crate) struct JavaBridge {
    activity: jobject,
    show_soft_keyboard: jmethodID,
    show_text_menu: jmethodID,
    set_text_input_active: jmethodID,
    restore_text_input: jmethodID,
    set_input_config: jmethodID,
    restart_input: jmethodID,
    update_selection: jmethodID,
    get_clipboard_text: jmethodID,
    set_clipboard_text: jmethodID,
    open_url: jmethodID,
    quit: jmethodID,
    set_status_bar_style: jmethodID,
    set_night_mode: jmethodID,
    get_locale_tag: jmethodID,
    get_files_path: jmethodID,
    get_native_lib_path: jmethodID,
    rasterize_emoji: jmethodID,
    pick_files: jmethodID,
    pick_folder: jmethodID,
    pick_folder_path: jmethodID,
    get_shared_path: jmethodID,
    request_all_files_access: jmethodID,
    export_file: jmethodID,
    request_notification_permission: jmethodID,
    post_notification: jmethodID,
    set_keep_alive: jmethodID,
    render_page: jmethodID,
    request_frame: jmethodID,
    get_power_state: jmethodID,
}

impl JavaBridge {
    /// Takes a global reference to `activity`.
    pub(crate) fn new(env: Env, activity: jobject) -> Self {
        let class = env.get_object_class(activity);
        let m = |name: &std::ffi::CStr, signature: &std::ffi::CStr| env.method_id(class, name, signature);
        let bridge = Self {
            activity: env.new_global_ref(activity),
            show_soft_keyboard: m(c"showSoftKeyboard", c"()V"),
            show_text_menu: m(c"showTextMenu", c"(FFFFZ)V"),
            set_text_input_active: m(c"setTextInputActive", c"(Z)V"),
            restore_text_input: m(c"restoreTextInput", c"()V"),
            set_input_config: m(c"setInputConfig", c"(II)V"),
            restart_input: m(c"restartInput", c"()V"),
            update_selection: m(c"updateSelection", c"(IIII)V"),
            get_clipboard_text: m(c"getClipboardText", c"()Ljava/lang/String;"),
            set_clipboard_text: m(c"setClipboardText", c"(Ljava/lang/String;)V"),
            open_url: m(c"openUrl", c"(Ljava/lang/String;)V"),
            quit: m(c"quit", c"()V"),
            set_status_bar_style: m(c"setStatusBarStyle", c"(I)V"),
            set_night_mode: m(c"setNightMode", c"(I)V"),
            get_locale_tag: m(c"getLocaleTag", c"()Ljava/lang/String;"),
            get_files_path: m(c"getFilesPath", c"()Ljava/lang/String;"),
            get_native_lib_path: m(c"getNativeLibPath", c"()Ljava/lang/String;"),
            rasterize_emoji: m(c"rasterizeEmoji", c"(Ljava/lang/String;IF)[I"),
            pick_files: m(c"pickFiles", c"(I[Ljava/lang/String;Z)V"),
            pick_folder: m(c"pickFolder", c"(I)V"),
            pick_folder_path: m(c"pickFolderPath", c"(I)V"),
            get_shared_path: m(c"getSharedPath", c"()Ljava/lang/String;"),
            request_all_files_access: m(c"requestAllFilesAccess", c"()V"),
            export_file: m(c"exportFile", c"(ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"),
            request_notification_permission: m(c"requestNotificationPermission", c"()V"),
            post_notification: m(c"postNotification", c"(Ljava/lang/String;Ljava/lang/String;)V"),
            set_keep_alive: m(c"setKeepAlive", c"(ZLjava/lang/String;Ljava/lang/String;)V"),
            render_page: m(c"renderPage", c"(ILjava/lang/String;)V"),
            request_frame: m(c"requestFrame", c"()V"),
            get_power_state: m(c"getPowerState", c"()I"),
        };
        env.delete_local_ref(class);
        bridge
    }

    fn env() -> Env {
        Env::current()
    }

    /// One `SilkyNative.onFrame` at the next vsync, from the Java Choreographer
    pub(crate) fn request_frame(&self) {
        Self::env().call_void(self.activity, self.request_frame, &[]);
    }

    pub(crate) fn show_soft_keyboard(&self) {
        Self::env().call_void(self.activity, self.show_soft_keyboard, &[]);
    }

    /// The floating cut / copy / paste toolbar over `area` (view pixels)
    pub(crate) fn show_text_menu(&self, area: [f32; 4], selection: bool) {
        let [l, t, r, b] = area;
        Self::env().call_void(
            self.activity,
            self.show_text_menu,
            &[jfloat_value(l), jfloat_value(t), jfloat_value(r), jfloat_value(b), jbool_value(selection)],
        );
    }

    pub(crate) fn set_text_input_active(&self, active: bool) {
        Self::env().call_void(self.activity, self.set_text_input_active, &[jbool_value(active)]);
    }

    /// Turns text input on without showing the keyboard, for an Activity that
    /// replaced one whose text input was active.
    pub(crate) fn restore_text_input(&self) {
        Self::env().call_void(self.activity, self.restore_text_input, &[]);
    }

    pub(crate) fn set_input_config(&self, input_type: i32, ime_options: i32) {
        Self::env().call_void(
            self.activity,
            self.set_input_config,
            &[jint_value(input_type), jint_value(ime_options)],
        );
    }

    pub(crate) fn restart_input(&self) {
        Self::env().call_void(self.activity, self.restart_input, &[]);
    }

    pub(crate) fn update_selection(&self, sel_start: i32, sel_end: i32, comp_start: i32, comp_end: i32) {
        Self::env().call_void(
            self.activity,
            self.update_selection,
            &[
                jint_value(sel_start),
                jint_value(sel_end),
                jint_value(comp_start),
                jint_value(comp_end),
            ],
        );
    }

    pub(crate) fn clipboard_text(&self) -> Option<String> {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let text = env.call_object(self.activity, self.get_clipboard_text, &[]);
        env.string(text)
    }

    pub(crate) fn set_clipboard_text(&self, text: &str) {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let text = env.new_string(text);
        env.call_void(self.activity, self.set_clipboard_text, &[jobject_value(text)]);
    }

    pub(crate) fn open_url(&self, url: &str) {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let url = env.new_string(url);
        env.call_void(self.activity, self.open_url, &[jobject_value(url)]);
    }

    pub(crate) fn request_notification_permission(&self) {
        Self::env().call_void(self.activity, self.request_notification_permission, &[]);
    }

    pub(crate) fn post_notification(&self, title: &str, body: &str) {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let (title, body) = (env.new_string(title), env.new_string(body));
        env.call_void(self.activity, self.post_notification, &[jobject_value(title), jobject_value(body)]);
    }

    /// Battery saver on (bit 0) and `PowerManager.getCurrentThermalStatus()` (bits 8..).
    pub(crate) fn power_state(&self) -> i32 {
        Self::env().call_int(self.activity, self.get_power_state, &[])
    }

    pub(crate) fn quit(&self) {
        Self::env().call_void(self.activity, self.quit, &[]);
    }

    /// 0 = follow the system, 1 = dark content, 2 = light content.
    pub(crate) fn set_status_bar_style(&self, style: i32) {
        Self::env().call_void(self.activity, self.set_status_bar_style, &[jint_value(style)]);
    }

    /// 0 = follow the system, 1 = light, 2 = dark.
    pub(crate) fn set_night_mode(&self, mode: i32) {
        Self::env().call_void(self.activity, self.set_night_mode, &[jint_value(mode)]);
    }

    /// BCP 47 tag of the user's primary locale, e.g. `zh-Hans-CN`.
    pub(crate) fn locale_tag(&self) -> String {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let tag = env.call_object(self.activity, self.get_locale_tag, &[]);
        env.string(tag).unwrap_or_default()
    }

    /// `Context.getFilesDir()`: the app's private storage, e.g.
    /// `/data/user/0/<package>/files`.
    pub(crate) fn files_path(&self) -> Option<String> {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let path = env.call_object(self.activity, self.get_files_path, &[]);
        env.string(path)
    }

    /// `ApplicationInfo.nativeLibraryDir`: the APK's extracted native libraries,
    /// the only files the app may execute.
    pub(crate) fn native_lib_path(&self) -> Option<String> {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let path = env.call_object(self.activity, self.get_native_lib_path, &[]);
        env.string(path)
    }

    /// Rasterizes a color emoji glyph with Android's renderer: see
    /// `SilkyActivity.rasterizeEmoji`. Returns the glyph's bounds relative to its
    /// baseline origin (device pixels) and its non-premultiplied ARGB pixels.
    pub(crate) fn rasterize_emoji(&self, font_path: &str, glyph_id: u32, size_px: f32) -> Option<(i32, i32, i32, i32, Vec<i32>)> {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let path = env.new_string(font_path);
        let array = env.call_object(
            self.activity,
            self.rasterize_emoji,
            &[jobject_value(path), jint_value(glyph_id as i32), jfloat_value(size_px)],
        );
        let mut values = env.int_array(array)?;
        if values.len() < 4 {
            return None;
        }
        let pixels = values.split_off(4);
        let (w, h) = (values[2], values[3]);
        (pixels.len() == (w.max(0) as usize) * (h.max(0) as usize)).then_some((values[0], values[1], w, h, pixels))
    }

    /// Opens the system document picker (`ACTION_OPEN_DOCUMENT`). The result
    /// arrives later through `SilkyNative.onFilesPicked` with the same `request_id`.
    pub(crate) fn pick_files(&self, request_id: i32, mime_types: &[&str], multiple: bool) {
        let env = Self::env();
        let _frame = env.local_frame(4 + mime_types.len() as i32);
        let types = env.new_string_array(mime_types);
        env.call_void(
            self.activity,
            self.pick_files,
            &[jint_value(request_id), jobject_value(types), jbool_value(multiple)],
        );
    }

    /// Opens the system folder picker (`ACTION_OPEN_DOCUMENT_TREE`). The result
    /// arrives the same way as [`Self::pick_files`]: one path, the folder's copy.
    pub(crate) fn pick_folder(&self, request_id: i32) {
        Self::env().call_void(self.activity, self.pick_folder, &[jint_value(request_id)]);
    }

    /// Opens the folder picker for the folder's real path, not a copy: see
    /// `SilkyActivity.pickFolderPath`. The result arrives like [`Self::pick_files`].
    pub(crate) fn pick_folder_path(&self, request_id: i32) {
        Self::env().call_void(self.activity, self.pick_folder_path, &[jint_value(request_id)]);
    }

    /// The root of shared storage (`/storage/emulated/0`) when the app holds
    /// "All files access" (the storage permission on API 29), else `None`.
    pub(crate) fn shared_path(&self) -> Option<String> {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let path = env.call_object(self.activity, self.get_shared_path, &[]);
        env.string(path)
    }

    /// Opens the system page where the user grants "All files access".
    pub(crate) fn request_all_files_access(&self) {
        Self::env().call_void(self.activity, self.request_all_files_access, &[]);
    }

    /// Starts (or stops) the foreground service that keeps the process alive in the
    /// background while long work runs: see `SilkyActivity.setKeepAlive`.
    pub(crate) fn set_keep_alive(&self, on: bool, title: &str, text: &str) {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let (title, text) = (env.new_string(title), env.new_string(text));
        env.call_void(self.activity, self.set_keep_alive, &[jbool_value(on), jobject_value(title), jobject_value(text)]);
    }

    /// Loads `url` in an offscreen WebView and runs its scripts; the HTML arrives
    /// through `SilkyNative.onPageRendered`.
    pub(crate) fn render_page(&self, request_id: i32, url: &str) {
        let env = Self::env();
        let _frame = env.local_frame(4);
        let url = env.new_string(url);
        env.call_void(self.activity, self.render_page, &[jint_value(request_id), jobject_value(url)]);
    }

    /// Copies `path` into the public Downloads collection as `Download/<subdir>/<name>`
    /// (off the UI thread). The result arrives through `SilkyNative.onFileExported`.
    pub(crate) fn export_file(&self, request_id: i32, path: &str, name: &str, subdir: &str) {
        let env = Self::env();
        let _frame = env.local_frame(8);
        let (path, name, subdir) = (env.new_string(path), env.new_string(name), env.new_string(subdir));
        env.call_void(
            self.activity,
            self.export_file,
            &[jint_value(request_id), jobject_value(path), jobject_value(name), jobject_value(subdir)],
        );
    }
}

impl Drop for JavaBridge {
    fn drop(&mut self) {
        Env::current().delete_global_ref(self.activity);
    }
}
