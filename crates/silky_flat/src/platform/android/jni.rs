//! A minimal, hand-written layer over the raw JNI function table.
//!
//! Strings cross the boundary as UTF-16 (`NewString` / `GetStringRegion`), not
//! through the "modified UTF-8" of `NewStringUTF`, which rejects ordinary UTF-8
//! for characters outside the BMP such as emoji.

use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

pub use jni_sys::*;

static VM: AtomicPtr<JavaVM> = AtomicPtr::new(ptr::null_mut());

pub(crate) fn set_vm(vm: *mut JavaVM) {
    VM.store(vm, Ordering::Release);
}

/// Detaches a thread that [`Env::current`] attached when the thread exits.
/// ART aborts the process when a thread exits while still attached, and native
/// threads can reach Java from anywhere: a value holding a Java reference may drop on any
/// thread, for instance.
struct DetachOnExit(*mut JavaVM);

impl Drop for DetachOnExit {
    fn drop(&mut self) {
        // SAFETY: the VM lives as long as the process, and this thread attached
        // itself in `Env::current`. Bionic runs thread-local destructors before
        // ART's own thread-exit check.
        unsafe { ((**self.0).DetachCurrentThread.unwrap())(self.0) };
    }
}

thread_local! {
    static DETACH_ON_EXIT: Cell<Option<DetachOnExit>> = const { Cell::new(None) };
}

macro_rules! jni {
    ($env:expr, $name:ident $(, $arg:expr)* $(,)?) => {{
        let env = $env.0;
        // SAFETY: `env` is the JNIEnv of the current thread and every function in the
        // JNI 1.6 table is present on Android.
        unsafe { ((**env).$name.expect(concat!("JNI function ", stringify!($name))))(env $(, $arg)*) }
    }};
}

/// The JNI environment of the current thread.
#[derive(Clone, Copy)]
pub(crate) struct Env(pub(crate) *mut JNIEnv);

impl Env {
    /// Returns the environment of the current thread, attaching it to the VM if
    /// it was created natively.
    pub(crate) fn current() -> Env {
        let vm = VM.load(Ordering::Acquire);
        assert!(!vm.is_null(), "JNI_OnLoad has not run");
        let mut env: *mut c_void = ptr::null_mut();
        // SAFETY: `vm` is the process's JavaVM, valid for the life of the process.
        let result = unsafe { ((**vm).GetEnv.unwrap())(vm, &mut env, JNI_VERSION_1_6) };
        match result {
            JNI_OK => {}
            JNI_EDETACHED => {
                // SAFETY: as above; attaching a native thread is always allowed.
                let result = unsafe {
                    ((**vm).AttachCurrentThread.unwrap())(vm, &mut env, ptr::null_mut())
                };
                assert_eq!(result, JNI_OK, "failed to attach thread to the JVM");
                // Fails only while the thread is already being torn down.
                DETACH_ON_EXIT.try_with(|slot| slot.set(Some(DetachOnExit(vm)))).ok();
            }
            error => panic!("JNI GetEnv failed with {error}"),
        }
        Env(env.cast())
    }

    /// # Safety
    /// `env` must be the JNIEnv passed to a native method on the current thread.
    pub(crate) unsafe fn from_raw(env: *mut JNIEnv) -> Env {
        Env(env)
    }

    /// Clears a pending Java exception, logging it. Returns whether one was pending.
    pub(crate) fn clear_exception(self) -> bool {
        if jni!(self, ExceptionCheck) == JNI_TRUE {
            jni!(self, ExceptionDescribe);
            jni!(self, ExceptionClear);
            true
        } else {
            false
        }
    }

    pub(crate) fn find_class(self, name: &CStr) -> jclass {
        let class = jni!(self, FindClass, name.as_ptr());
        if class.is_null() {
            self.clear_exception();
            panic!("Java class {name:?} not found");
        }
        class
    }

    pub(crate) fn get_object_class(self, object: jobject) -> jclass {
        jni!(self, GetObjectClass, object)
    }

    pub(crate) fn method_id(self, class: jclass, name: &CStr, signature: &CStr) -> jmethodID {
        let id = jni!(self, GetMethodID, class, name.as_ptr(), signature.as_ptr());
        if id.is_null() {
            self.clear_exception();
            panic!("Java method {name:?} {signature:?} not found");
        }
        id
    }

    pub(crate) fn register_natives(self, class: jclass, methods: &[JNINativeMethod]) {
        let result = jni!(self, RegisterNatives, class, methods.as_ptr(), methods.len() as jint);
        if result != JNI_OK {
            self.clear_exception();
            panic!("RegisterNatives failed");
        }
    }

    pub(crate) fn new_global_ref(self, object: jobject) -> jobject {
        jni!(self, NewGlobalRef, object)
    }

    pub(crate) fn delete_global_ref(self, object: jobject) {
        if !object.is_null() {
            jni!(self, DeleteGlobalRef, object);
        }
    }

    pub(crate) fn delete_local_ref(self, object: jobject) {
        if !object.is_null() {
            jni!(self, DeleteLocalRef, object);
        }
    }

    /// Frees every local reference created until the returned guard drops.
    ///
    /// Native code entered from a Java native method has its local references
    /// freed on return, but callbacks entered from the looper or choreographer
    /// do not; without a frame, references created there would leak.
    pub(crate) fn local_frame(self, capacity: jint) -> LocalFrame {
        let pushed = jni!(self, PushLocalFrame, capacity) == JNI_OK;
        if !pushed {
            // Out of memory: references then live until the native method returns.
            self.clear_exception();
        }
        LocalFrame { env: self, pushed }
    }

    pub(crate) fn call_void(self, object: jobject, method: jmethodID, args: &[jvalue]) {
        jni!(self, CallVoidMethodA, object, method, args.as_ptr());
        self.clear_exception();
    }

    /// 抛了异常时为 0
    pub(crate) fn call_int(self, object: jobject, method: jmethodID, args: &[jvalue]) -> jint {
        let value = jni!(self, CallIntMethodA, object, method, args.as_ptr());
        if self.clear_exception() { 0 } else { value }
    }

    pub(crate) fn call_object(self, object: jobject, method: jmethodID, args: &[jvalue]) -> jobject {
        let value = jni!(self, CallObjectMethodA, object, method, args.as_ptr());
        if self.clear_exception() {
            ptr::null_mut()
        } else {
            value
        }
    }

    /// A new Java string, or null when the VM is out of memory. The exception
    /// is cleared then: most JNI functions must not run with one pending, and
    /// callers go on to make more calls.
    pub(crate) fn new_string(self, text: &str) -> jstring {
        let units: Vec<u16> = text.encode_utf16().collect();
        let string = jni!(self, NewString, units.as_ptr(), units.len() as jsize);
        if string.is_null() {
            self.clear_exception();
        }
        string
    }

    /// Reads a Java string, or `None` for a null reference.
    pub(crate) fn string_utf16(self, string: jstring) -> Option<Vec<u16>> {
        if string.is_null() {
            return None;
        }
        let len = jni!(self, GetStringLength, string);
        let mut units = vec![0u16; len.max(0) as usize];
        jni!(self, GetStringRegion, string, 0, len, units.as_mut_ptr());
        Some(units)
    }

    pub(crate) fn string(self, string: jstring) -> Option<String> {
        self.string_utf16(string)
            .map(|units| String::from_utf16_lossy(&units))
    }

    /// Reads a Java `int[]`, or `None` for a null reference.
    pub(crate) fn int_array(self, array: jintArray) -> Option<Vec<jint>> {
        if array.is_null() {
            return None;
        }
        let len = jni!(self, GetArrayLength, array);
        let mut values = vec![0; len.max(0) as usize];
        jni!(self, GetIntArrayRegion, array, 0, len, values.as_mut_ptr());
        Some(values)
    }

    /// A new Java `String[]`, or null when the VM is out of memory.
    pub(crate) fn new_string_array(self, items: &[&str]) -> jobjectArray {
        let class = self.find_class(c"java/lang/String");
        let array = jni!(self, NewObjectArray, items.len() as jsize, class, ptr::null_mut());
        if array.is_null() {
            self.clear_exception();
        } else {
            for (i, item) in items.iter().enumerate() {
                let s = self.new_string(item);
                jni!(self, SetObjectArrayElement, array, i as jsize, s);
                self.delete_local_ref(s);
            }
        }
        self.delete_local_ref(class);
        array
    }

    /// Reads a Java `String[]`, or `None` for a null reference. Null elements are skipped.
    pub(crate) fn string_array(self, array: jobjectArray) -> Option<Vec<String>> {
        if array.is_null() {
            return None;
        }
        let len = jni!(self, GetArrayLength, array);
        let mut out = Vec::with_capacity(len.max(0) as usize);
        for i in 0..len {
            let element = jni!(self, GetObjectArrayElement, array, i);
            if let Some(s) = self.string(element) {
                out.push(s);
            }
            self.delete_local_ref(element);
        }
        Some(out)
    }

    pub(crate) fn new_int_array(self, values: &[jint]) -> jintArray {
        let array = jni!(self, NewIntArray, values.len() as jsize);
        if !array.is_null() {
            jni!(self, SetIntArrayRegion, array, 0, values.len() as jsize, values.as_ptr());
        }
        array
    }
}

pub(crate) struct LocalFrame {
    env: Env,
    pushed: bool,
}

impl Drop for LocalFrame {
    fn drop(&mut self) {
        // Popping a frame that was never pushed would free the caller's
        // references instead, leaving it with dangling ones.
        if self.pushed {
            jni!(self.env, PopLocalFrame, ptr::null_mut());
        }
    }
}

pub(crate) fn jint_value(i: jint) -> jvalue {
    jvalue { i }
}

pub(crate) fn jfloat_value(f: jfloat) -> jvalue {
    jvalue { f }
}

pub(crate) fn jbool_value(z: bool) -> jvalue {
    jvalue { z: z as jboolean }
}

pub(crate) fn jobject_value(l: jobject) -> jvalue {
    jvalue { l }
}

/// Builds a `JNINativeMethod` table entry.
pub(crate) fn native(name: &'static CStr, signature: &'static CStr, f: *mut c_void) -> JNINativeMethod {
    JNINativeMethod {
        name: name.as_ptr().cast_mut(),
        signature: signature.as_ptr().cast_mut(),
        fnPtr: f,
    }
}
