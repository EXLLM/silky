//! Android 入口：编译为 libsilky_chat.so，由 SilkyActivity 加载。

#![cfg(target_os = "android")]

silky_flat::android_main!(main);

fn main() {
    silky_flat::platform::android::run(silky_chat_app::launch);
}
