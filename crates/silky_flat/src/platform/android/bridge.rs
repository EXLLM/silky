//! JNI 入口：JNI_OnLoad 时登记在 `dev.silky.mobile.SilkyNative` 上，Java 都在 UI 线程上调用它们

use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::OnceLock;

use crate::geometry::{Point, Size};
use crate::input::{KeyDown, Chord, Mods, RawInput};

use super::jni::{
    Env, JNI_VERSION_1_6, JNIEnv, JavaVM, jboolean, jclass, jfloat, jint, jintArray, jlong, jobject,
    jobjectArray, jstring, native,
};
use super::platform::{self, AndroidState, DeviceConfig, Lifecycle, NativeSurface, set_java, set_state, state};
use super::pane::WindowInner;
use super::{ime, input, java::JavaBridge, logger, ndk, picker};

static ENTRY: OnceLock<fn()> = OnceLock::new();

/// `JNI_OnLoad` 的实现，见 [`crate::android_main`]
pub fn on_load(vm: *mut JavaVM, entry: fn()) -> jint {
    super::jni::set_vm(vm);
    logger::init();
    ENTRY.set(entry).ok();

    let env = Env::current();
    let class = env.find_class(c"dev/silky/mobile/SilkyNative");
    env.register_natives(class, &natives());
    env.delete_local_ref(class);
    JNI_VERSION_1_6
}

fn natives() -> Vec<super::jni::JNINativeMethod> {
    macro_rules! n {
        ($name:literal, $sig:literal, $f:expr) => {
            native($name, $sig, $f as *mut c_void)
        };
    }
    vec![
        n!(c"onCreate", c"(Ldev/silky/mobile/SilkyActivity;FZFII)V", on_create),
        n!(c"onDestroy", c"()V", on_destroy),
        n!(c"onLifecycle", c"(I)V", on_lifecycle),
        n!(c"onWindowFocusChanged", c"(Z)V", on_window_focus_changed),
        n!(c"onConfigurationChanged", c"(FZFII)V", on_configuration_changed),
        n!(c"onLowMemory", c"()V", on_low_memory),
        n!(c"onTouchTuning", c"(FIIF)V", on_touch_tuning),
        n!(c"onSurfaceCreated", c"(Landroid/view/Surface;)V", on_surface_created),
        n!(c"onSurfaceChanged", c"(II)V", on_surface_changed),
        n!(c"onSurfaceRedrawNeeded", c"()V", on_surface_redraw_needed),
        n!(c"onSurfaceDestroyed", c"()V", on_surface_destroyed),
        n!(c"onFrame", c"(J)V", on_frame),
        n!(c"onInsets", c"(IIIIIIII)V", on_insets),
        n!(c"onTouch", c"(IIFFFJ)Z", on_touch),
        n!(c"onMouse", c"(IFFIIFF)Z", on_mouse),
        n!(c"onKey", c"(IIIII)Z", on_key),
        n!(c"onBackPressed", c"()Z", on_back_pressed),
        n!(c"imeCommitText", c"(Ljava/lang/String;I)V", ime_commit_text),
        n!(c"imeSetComposingText", c"(Ljava/lang/String;I)V", ime_set_composing_text),
        n!(c"imeSetComposingRegion", c"(II)V", ime_set_composing_region),
        n!(c"imeFinishComposingText", c"()V", ime_finish_composing_text),
        n!(c"imeDeleteSurroundingText", c"(II)V", ime_delete_surrounding_text),
        n!(c"imeSetSelection", c"(II)V", ime_set_selection),
        n!(c"imeBeginBatchEdit", c"()V", ime_begin_batch_edit),
        n!(c"imeEndBatchEdit", c"()V", ime_end_batch_edit),
        n!(c"imeGetState", c"()[I", ime_get_state),
        n!(c"imeStartSession", c"()[I", ime_start_session),
        n!(c"imeGetText", c"(II)Ljava/lang/String;", ime_get_text),
        n!(c"imePerformEditorAction", c"(I)V", ime_perform_editor_action),
        n!(c"imePerformContextMenuAction", c"(I)Z", ime_perform_context_menu_action),
        n!(c"onFilesPicked", c"(I[Ljava/lang/String;Ljava/lang/String;)V", on_files_picked),
        n!(c"onFileExported", c"(ILjava/lang/String;Ljava/lang/String;)V", on_file_exported),
        n!(c"onPageRendered", c"(ILjava/lang/String;Ljava/lang/String;)V", on_page_rendered),
    ]
}

fn pane() -> Option<Rc<WindowInner>> {
    state()?.pane()
}

/// The pane and the density its pointer coordinates are scaled by, from a
/// single state lookup: touch moves arrive at the digitizer's rate.
fn window_and_density() -> Option<(Rc<WindowInner>, f32)> {
    let state = state()?;
    Some((state.pane()?, state.device.get().density))
}

extern "system" fn on_create(
    env: *mut JNIEnv,
    _class: jclass,
    activity: jobject,
    density: jfloat,
    dark: jboolean,
    refresh_rate: jfloat,
    screen_width: jint,
    screen_height: jint,
) {
    // SAFETY: called by the JVM with this thread's env.
    let env = unsafe { Env::from_raw(env) };
    set_java(Some(JavaBridge::new(env, activity)));
    let device = DeviceConfig {
        density,
        dark: dark != 0,
        refresh_rate,
        screen_width,
        screen_height,
    };
    if !platform::night_forced() {
        crate::platform::report_system_dark(Some(device.dark));
    }

    // The process outlived a previous Activity: keep the running application
    // and let the new Activity's surface take over its pane.
    if let Some(state) = state() {
        state.configuration_changed(device);
        state.activity_recreated();
        return;
    }

    let locale = platform::java().map(|java| java.locale_tag()).unwrap_or_default();
    // Before the entry point, which may already load the application's files.
    if let Some(dir) = platform::java().and_then(|java| java.files_path()) {
        platform::set_files_dir(dir.into());
    }
    if let Some(dir) = platform::java().and_then(|java| java.native_lib_path()) {
        platform::set_native_lib_dir(dir.into());
    }
    platform::refresh_shared_storage();
    match AndroidState::new(device, &locale) {
        Ok(state) => set_state(state),
        Err(error) => {
            log::error!("界面平台启动失败：{error:#}");
            return;
        }
    }
    match ENTRY.get() {
        Some(entry) => entry(),
        None => log::error!("没有登记入口：用 crate::android_main!"),
    }
}

extern "system" fn on_destroy(_env: *mut JNIEnv, _class: jclass) {
    if let Some(state) = state() {
        state.surface_destroyed();
    }
    set_java(None);
}

extern "system" fn on_lifecycle(_env: *mut JNIEnv, _class: jclass, phase: jint) {
    let phase = match phase {
        0 => Lifecycle::Foreground,
        1 => Lifecycle::Active,
        2 => Lifecycle::Inactive,
        _ => Lifecycle::Fill,
    };
    if let Some(state) = state() {
        state.set_lifecycle(phase);
    }
}

extern "system" fn on_window_focus_changed(_env: *mut JNIEnv, _class: jclass, focused: jboolean) {
    if let Some(state) = state() {
        state.set_window_focused(focused != 0);
    }
}

extern "system" fn on_configuration_changed(
    _env: *mut JNIEnv,
    _class: jclass,
    density: jfloat,
    dark: jboolean,
    refresh_rate: jfloat,
    screen_width: jint,
    screen_height: jint,
) {
    if let Some(state) = state() {
        state.configuration_changed(DeviceConfig {
            density,
            dark: dark != 0,
            refresh_rate,
            screen_width,
            screen_height,
        });
    }
}

/// 系统的触屏门槛（ViewConfiguration）：距离已换成 dp，时间是毫秒
extern "system" fn on_touch_tuning(_env: *mut JNIEnv, _class: jclass, slop: jfloat, hold_ms: jint, repeat_ms: jint, repeat_reach: jfloat) {
    let ms = |v: jint| std::time::Duration::from_millis(v.max(0) as u64);
    crate::gestures::set_tuning(crate::gestures::TouchTuning { slop, hold: ms(hold_ms), repeat_gap: ms(repeat_ms), repeat_reach });
}

extern "system" fn on_low_memory(_env: *mut JNIEnv, _class: jclass) {
    if let Some(state) = state() {
        state.memory_warning();
    }
}

extern "system" fn on_surface_created(env: *mut JNIEnv, _class: jclass, surface: jobject) {
    let Some(state) = state() else { return };
    // SAFETY: `surface` is a live android.view.Surface passed by the JVM.
    let pane = unsafe { ndk::ANativeWindow_fromSurface(env, surface) };
    let Some(pane) = NonNull::new(pane) else {
        log::error!("ANativeWindow_fromSurface returned null");
        return;
    };
    // SAFETY: ANativeWindow_fromSurface acquired the reference we now own.
    state.surface_created(unsafe { NativeSurface::from_acquired(pane) });
}

extern "system" fn on_surface_changed(_env: *mut JNIEnv, _class: jclass, width: jint, height: jint) {
    if let Some(state) = state() {
        state.surface_changed(Size {
            width: width.max(1),
            height: height.max(1),
        });
    }
}

extern "system" fn on_surface_redraw_needed(_env: *mut JNIEnv, _class: jclass) {
    // Android shows the surface once this returns, so draw now rather than at
    // the next vsync: rotation and first display then never flash stale content.
    if let Some(state) = state() {
        if let Some(pane) = state.pane() {
            pane.surface_resized();
        }
        state.run_frame();
    }
}

extern "system" fn on_frame(_env: *mut JNIEnv, _class: jclass, frame_time_nanos: jlong) {
    if let Some(state) = state() {
        state.vsync(frame_time_nanos);
    }
}

extern "system" fn on_surface_destroyed(_env: *mut JNIEnv, _class: jclass) {
    if let Some(state) = state() {
        state.surface_destroyed();
    }
}

#[allow(clippy::too_many_arguments)]
extern "system" fn on_insets(
    _env: *mut JNIEnv,
    _class: jclass,
    safe_left: jint,
    safe_top: jint,
    safe_right: jint,
    safe_bottom: jint,
    ime_left: jint,
    ime_top: jint,
    ime_right: jint,
    ime_bottom: jint,
) {
    if let Some(state) = state() {
        state.set_insets([
            safe_left, safe_top, safe_right, safe_bottom, ime_left, ime_top, ime_right, ime_bottom,
        ]);
    }
}

extern "system" fn on_touch(
    _env: *mut JNIEnv,
    _class: jclass,
    action: jint,
    pointer_id: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    event_time_nanos: jlong,
) -> jboolean {
    let Some((pane, density)) = window_and_density() else { return 0 };
    let position = input::logical_point(x, y, density);
    input::touch(&pane, action, pointer_id, position, pressure, input::event_instant(event_time_nanos)) as jboolean
}

#[allow(clippy::too_many_arguments)]
extern "system" fn on_mouse(
    _env: *mut JNIEnv,
    _class: jclass,
    action: jint,
    x: jfloat,
    y: jfloat,
    button: jint,
    meta_state: jint,
    scroll_x: jfloat,
    scroll_y: jfloat,
) -> jboolean {
    let Some((pane, density)) = window_and_density() else { return 0 };
    let position = input::logical_point(x, y, density);
    input::mouse(&pane, action, position, button, meta_state, Point::new(scroll_x, scroll_y)) as jboolean
}

extern "system" fn on_key(
    _env: *mut JNIEnv,
    _class: jclass,
    action: jint,
    key_code: jint,
    unicode_char: jint,
    meta_state: jint,
    _repeat_count: jint,
) -> jboolean {
    let Some(pane) = pane() else { return 0 };
    input::key(&pane, action, key_code, unicode_char, meta_state) as jboolean
}

/// Returns whether the application consumed the back gesture. If not, the
/// Activity moves itself to the background like a launcher root does.
extern "system" fn on_back_pressed(_env: *mut JNIEnv, _class: jclass) -> jboolean {
    let Some(pane) = pane() else { return 0 };
    if pane.back_pressed() {
        return 1;
    }
    // 返回键当作 Esc：关掉应用此刻开着的临时界面（抽屉、工具栏）
    let chord = Chord { mods: Mods::default(), key: "escape".into(), text: None };
    pane.dispatch(RawInput::KeyDown(KeyDown { chord })) as jboolean
}

fn java_string(env: *mut JNIEnv, string: jstring) -> String {
    // SAFETY: called by the JVM with this thread's env.
    unsafe { Env::from_raw(env) }.string(string).unwrap_or_default()
}

/// Logs an input method command. The text is whatever the user typed,
/// passwords included, and logcat ends up in bug reports, so it is only
/// logged at trace level; debug builds log its length.
fn log_ime_text(command: &str, text: &str, new_cursor_position: jint) {
    if log::log_enabled!(log::Level::Trace) {
        log::trace!("{command}({text:?}, {new_cursor_position})");
    } else {
        log::debug!("{command}(<{} chars>, {new_cursor_position})", text.chars().count());
    }
}

extern "system" fn ime_commit_text(env: *mut JNIEnv, _class: jclass, text: jstring, new_cursor_position: jint) {
    let text = java_string(env, text);
    if let Some(pane) = pane() {
        log_ime_text("commitText", &text, new_cursor_position);
        ime::commit_text(&pane, &text, new_cursor_position);
    }
}

extern "system" fn ime_set_composing_text(env: *mut JNIEnv, _class: jclass, text: jstring, new_cursor_position: jint) {
    let text = java_string(env, text);
    if let Some(pane) = pane() {
        log_ime_text("setComposingText", &text, new_cursor_position);
        ime::set_composing_text(&pane, &text, new_cursor_position);
    }
}

extern "system" fn ime_set_composing_region(_env: *mut JNIEnv, _class: jclass, start: jint, end: jint) {
    if let Some(pane) = pane() {
        log::debug!("setComposingRegion({start}, {end})");
        ime::set_composing_region(&pane, start, end);
    }
}

extern "system" fn ime_finish_composing_text(_env: *mut JNIEnv, _class: jclass) {
    if let Some(pane) = pane() {
        log::debug!("finishComposingText()");
        ime::finish_composing_text(&pane);
    }
}

extern "system" fn ime_delete_surrounding_text(_env: *mut JNIEnv, _class: jclass, before: jint, after: jint) {
    if let Some(pane) = pane() {
        log::debug!("deleteSurroundingText({before}, {after})");
        ime::delete_surrounding_text(&pane, before, after);
    }
}

extern "system" fn ime_set_selection(_env: *mut JNIEnv, _class: jclass, start: jint, end: jint) {
    if let Some(pane) = pane() {
        log::debug!("setSelection({start}, {end})");
        ime::set_selection(&pane, start, end);
    }
}

extern "system" fn ime_begin_batch_edit(_env: *mut JNIEnv, _class: jclass) {
    if let Some(pane) = pane() {
        ime::begin_batch_edit(&pane);
    }
}

extern "system" fn ime_end_batch_edit(_env: *mut JNIEnv, _class: jclass) {
    if let Some(pane) = pane() {
        ime::end_batch_edit(&pane);
    }
}

extern "system" fn ime_get_state(env: *mut JNIEnv, _class: jclass) -> jintArray {
    let Some(state) = pane().and_then(|pane| ime::state(&pane)) else {
        return std::ptr::null_mut();
    };
    // SAFETY: called by the JVM with this thread's env.
    unsafe { Env::from_raw(env) }.new_int_array(&state)
}

extern "system" fn ime_start_session(env: *mut JNIEnv, _class: jclass) -> jintArray {
    let Some(state) = pane().and_then(|pane| ime::start_session(&pane)) else {
        return std::ptr::null_mut();
    };
    log::debug!("startSession({state:?})");
    // SAFETY: called by the JVM with this thread's env.
    unsafe { Env::from_raw(env) }.new_int_array(&state)
}

extern "system" fn ime_get_text(env: *mut JNIEnv, _class: jclass, start: jint, end: jint) -> jstring {
    let Some(text) = pane().and_then(|pane| ime::text(&pane, start, end)) else {
        return std::ptr::null_mut();
    };
    // SAFETY: called by the JVM with this thread's env.
    unsafe { Env::from_raw(env) }.new_string(&text)
}

extern "system" fn ime_perform_editor_action(_env: *mut JNIEnv, _class: jclass, action: jint) {
    if let Some(pane) = pane() {
        log::debug!("performEditorAction({action})");
        ime::perform_editor_action(&pane, action);
    }
}

extern "system" fn on_files_picked(env: *mut JNIEnv, _class: jclass, request_id: jint, paths: jobjectArray, error: jstring) {
    // SAFETY: called by the JVM with this thread's env.
    let env = unsafe { Env::from_raw(env) };
    let paths = env.string_array(paths);
    let error = env.string(error);
    picker::finish(request_id, paths, error);
}

extern "system" fn on_file_exported(env: *mut JNIEnv, _class: jclass, request_id: jint, location: jstring, error: jstring) {
    // SAFETY: called by the JVM with this thread's env.
    let env = unsafe { Env::from_raw(env) };
    picker::finish_export(request_id, env.string(location), env.string(error));
}

extern "system" fn on_page_rendered(env: *mut JNIEnv, _class: jclass, request_id: jint, html: jstring, error: jstring) {
    // SAFETY: called by the JVM with this thread's env.
    let env = unsafe { Env::from_raw(env) };
    super::render::finish(request_id, env.string(html), env.string(error));
}

extern "system" fn ime_perform_context_menu_action(_env: *mut JNIEnv, _class: jclass, id: jint) -> jboolean {
    pane().is_some_and(|pane| ime::perform_context_menu_action(&pane, id)) as jboolean
}
