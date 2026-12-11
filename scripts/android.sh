#!/usr/bin/env bash
# 不依赖 Gradle 的 Android 构建脚本：cargo 交叉编译 .so，javac + d8 编译 Java 壳，
# aapt2 打包清单与资源，zipalign + apksigner 签名。
#
#   scripts/android.sh check   [--release] [--abi x86_64|arm64]   只做 cargo check
#   scripts/android.sh build   [--release] [--abi ...]            生成 APK
#   scripts/android.sh install [--release] [--abi ...]            生成并安装到已连接设备/模拟器
#   scripts/android.sh run     [--release] [--abi ...]            安装、启动并跟随 logcat
#   scripts/android.sh log                                        只看 logcat
#
# 环境变量：ANDROID_HOME（默认 ~/Android/Sdk）、ANDROID_NDK_HOME（默认取 $ANDROID_HOME/ndk 下最新版本）、
# CARGO（默认优先 ~/.cargo/bin/cargo，即 rustup 管理、装有 Android target 的工具链）。
# 签名默认用调试密钥；发布用自己的密钥时设置 ANDROID_KEYSTORE、ANDROID_KEYSTORE_PASS，
# 以及可选的 ANDROID_KEY_ALIAS、ANDROID_KEY_PASS。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="$ROOT/mobile/android"
JAVA_SRC="$ROOT/crates/silky_flat/android/java"
PACKAGE="dev.silky.chat"
ACTIVITY="dev.silky.mobile.SilkyActivity"
LIB_NAME="silky_chat"
MIN_SDK=29
TARGET_SDK=35

cmd="${1:-build}"
shift || true
profile="debug"
abi="x86_64"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --release) profile="release" ;;
        --abi) abi="$2"; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

case "$abi" in
    x86_64) triple="x86_64-linux-android"; apk_abi="x86_64" ;;
    arm64|aarch64|arm64-v8a) triple="aarch64-linux-android"; apk_abi="arm64-v8a" ;;
    *) echo "unsupported abi: $abi" >&2; exit 2 ;;
esac

ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    ANDROID_NDK_HOME="$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)"
fi
[[ -d "$ANDROID_NDK_HOME" ]] || { echo "NDK not found; set ANDROID_NDK_HOME" >&2; exit 1; }
BUILD_TOOLS="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)"
ANDROID_JAR="$ANDROID_HOME/platforms/android-$TARGET_SDK/android.jar"
[[ -f "$ANDROID_JAR" ]] || { echo "missing $ANDROID_JAR; run: sdkmanager 'platforms;android-$TARGET_SDK'" >&2; exit 1; }
ADB="$ANDROID_HOME/platform-tools/adb"

if [[ -z "${CARGO:-}" ]]; then
    if [[ -x "$HOME/.cargo/bin/cargo" ]]; then CARGO="$HOME/.cargo/bin/cargo"; else CARGO="cargo"; fi
fi

# NDK 工具链：cc crate 与 rustc 链接器都指向带 API 级别后缀的 clang
NDK_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
triple_env="${triple//-/_}"
TRIPLE_UPPER="$(echo "$triple_env" | tr '[:lower:]' '[:upper:]')"
export "CC_$triple_env=$NDK_BIN/$triple$MIN_SDK-clang"
export "CXX_$triple_env=$NDK_BIN/$triple$MIN_SDK-clang++"
export "AR_$triple_env=$NDK_BIN/llvm-ar"
export "CARGO_TARGET_${TRIPLE_UPPER}_LINKER=$NDK_BIN/$triple$MIN_SDK-clang"
# 16 KB 页对齐：Android 15 起 16K 页设备要求
export "CARGO_TARGET_${TRIPLE_UPPER}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"

cargo_args=(-p silky-ai-chat-android --target "$triple")
[[ "$profile" == "release" ]] && cargo_args+=(--release)

OUT="$ROOT/target/android-apk/$profile-$apk_abi"

build_apk() {
    "$CARGO" build "${cargo_args[@]}"
    # 本地 Agent 的 Linux 环境要用的 proot 与 loader（见 scripts/proot.sh）
    bash "$ROOT/scripts/proot.sh" --abi "$abi"
    local so="$ROOT/target/$triple/$profile/lib$LIB_NAME.so"
    [[ -f "$so" ]] || { echo "missing $so" >&2; exit 1; }

    rm -rf "$OUT"
    mkdir -p "$OUT/classes" "$OUT/dex" "$OUT/stage/lib/$apk_abi"

    echo ">> javac"
    find "$JAVA_SRC" -name '*.java' > "$OUT/sources.txt"
    javac -encoding UTF-8 -source 8 -target 8 -Xlint:-options -bootclasspath "$ANDROID_JAR:$BUILD_TOOLS/core-lambda-stubs.jar" \
        -d "$OUT/classes" @"$OUT/sources.txt"

    echo ">> d8"
    find "$OUT/classes" -name '*.class' > "$OUT/classes.txt"
    "$BUILD_TOOLS/d8" --min-api "$MIN_SDK" --lib "$ANDROID_JAR" --output "$OUT/dex" \
        $([[ "$profile" == "release" ]] && echo --release || echo --debug) @"$OUT/classes.txt"

    echo ">> aapt2"
    "$BUILD_TOOLS/aapt2" compile --dir "$APP_DIR/res" -o "$OUT/res.zip"
    "$BUILD_TOOLS/aapt2" link -o "$OUT/unaligned.apk" -I "$ANDROID_JAR" \
        --manifest "$APP_DIR/AndroidManifest.xml" "$OUT/res.zip" \
        --min-sdk-version "$MIN_SDK" --target-sdk-version "$TARGET_SDK" \
        --version-code 10000 --version-name 1.0.0 --rename-manifest-package "$PACKAGE"

    cp "$OUT/dex/classes.dex" "$OUT/stage/classes.dex"
    cp "$so" "$OUT/stage/lib/$apk_abi/"
    cp "$ROOT/target/proot/$apk_abi/libproot.so" "$ROOT/target/proot/$apk_abi/libproot-loader.so" "$OUT/stage/lib/$apk_abi/"
    if [[ "$profile" == "release" ]]; then
        "$NDK_BIN/llvm-strip" --strip-debug "$OUT/stage/lib/$apk_abi/lib$LIB_NAME.so"
    fi
    # extractNativeLibs=true：安装时 .so 解压进 nativeLibraryDir（proot 要在那里才能执行），APK 里就压缩存放
    (cd "$OUT/stage" && zip -q "$OUT/unaligned.apk" classes.dex "lib/$apk_abi/"*.so)

    echo ">> zipalign + apksigner"
    "$BUILD_TOOLS/zipalign" -f -P 16 4 "$OUT/unaligned.apk" "$OUT/aligned.apk"
    local sign_args
    if [[ -n "${ANDROID_KEYSTORE:-}" ]]; then
        # 口令经环境变量交给 apksigner（env:），不出现在命令行与进程列表里
        : "${ANDROID_KEYSTORE_PASS:?set ANDROID_KEYSTORE_PASS for $ANDROID_KEYSTORE}"
        export ANDROID_KEYSTORE_PASS
        sign_args=(--ks "$ANDROID_KEYSTORE" --ks-pass env:ANDROID_KEYSTORE_PASS)
        [[ -n "${ANDROID_KEY_ALIAS:-}" ]] && sign_args+=(--ks-key-alias "$ANDROID_KEY_ALIAS")
        if [[ -n "${ANDROID_KEY_PASS:-}" ]]; then
            export ANDROID_KEY_PASS
            sign_args+=(--key-pass env:ANDROID_KEY_PASS)
        fi
    else
        local keystore="$HOME/.android/debug.keystore"
        if [[ ! -f "$keystore" ]]; then
            keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
                -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
                -dname "CN=Android Debug,O=Android,C=US" >/dev/null
        fi
        [[ "$profile" == "release" ]] && echo "warning: release APK signed with the debug key; set ANDROID_KEYSTORE to sign for distribution" >&2
        sign_args=(--ks "$keystore" --ks-pass pass:android --key-pass pass:android)
    fi
    "$BUILD_TOOLS/apksigner" sign "${sign_args[@]}" --out "$OUT/silky-chat.apk" "$OUT/aligned.apk"
    echo "APK: $OUT/silky-chat.apk"
}

case "$cmd" in
    check)
        "$CARGO" check "${cargo_args[@]}"
        ;;
    build)
        build_apk
        ;;
    install)
        build_apk
        "$ADB" install -r "$OUT/silky-chat.apk"
        ;;
    run)
        build_apk
        "$ADB" install -r "$OUT/silky-chat.apk"
        "$ADB" logcat -c
        "$ADB" shell am start -n "$PACKAGE/$ACTIVITY"
        exec "$ADB" logcat -v brief silky:V stdout:V AndroidRuntime:E DEBUG:V '*:S'
        ;;
    log)
        exec "$ADB" logcat -v brief silky:V stdout:V AndroidRuntime:E DEBUG:V '*:S'
        ;;
    *)
        echo "unknown command: $cmd" >&2
        exit 2
        ;;
esac
