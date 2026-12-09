#!/usr/bin/env bash
# iOS 构建与打包脚本（需在 macOS 上运行，装有 Xcode 与 rustup 的 iOS target）。
# 不依赖 Xcode 工程：cargo 直接编出可执行文件，再手工组装 .app / .ipa 并签名。
#
# 用法：
#   scripts/ios.sh build [sim|device] [--release]   组装 target/ios-app/<sim|device>/SilkyChat.app
#   scripts/ios.sh ipa   [--release]                生成未签名或已签名的 target/ios-app/SilkyChat.ipa
#   scripts/ios.sh run   [--release]                在已启动（或自动启动）的模拟器上安装并运行
#   scripts/ios.sh install-device [--release]       通过 devicectl 装到已连接的真机
#
# 真机签名参数（环境变量可选）：
#   IOS_SIGN_IDENTITY       例如 "Apple Development: you@example.com (TEAMID)"
#   IOS_PROVISIONING_PROFILE 对应 dev.silky.chat 的 .mobileprovision 路径
# 模拟器默认使用 ad-hoc 签名，无需证书。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUNDLE_ID="dev.silky.chat"
BIN="silky-ai-chat"
APP_NAME="SilkyChat"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"

[[ "$(uname)" == "Darwin" ]] || {
    echo "错误：iOS 安装包链接和打包依赖 Apple 原生 SDK 与 codesign 工具，必须在搭载 Xcode 的 macOS 上执行构建。" >&2
    echo "提示：Linux 上已完成 Rust 代码针对 iOS 架构（aarch64-apple-ios）的类型验证。" >&2
    exit 1
}

cmd="${1:-build}"; shift || true
kind="device"
profile="release"

while [[ $# -gt 0 ]]; do
    case "$1" in
        sim|device) kind="$1" ;;
        --debug) profile="debug" ;;
        --release) profile="release" ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

if [[ "$kind" == "sim" ]]; then
    if [[ "$(uname -m)" == "arm64" ]]; then triple="aarch64-apple-ios-sim"; else triple="x86_64-apple-ios"; fi
else
    triple="aarch64-apple-ios"
fi

APP_DIR="$ROOT/target/ios-app/$kind"
APP="$APP_DIR/$APP_NAME.app"

build_app() {
    echo ">> 正在编译 aarch64 iOS 二进制..."
    local cargo_args=(-p silky-chat --bin "$BIN" --target "$triple")
    [[ "$profile" == "release" ]] && cargo_args+=(--release)
    cargo build "${cargo_args[@]}"

    rm -rf "$APP"
    mkdir -p "$APP"
    cp "$ROOT/target/$triple/$profile/$BIN" "$APP/$BIN"
    cp "$ROOT/mobile/ios/Info.plist" "$APP/Info.plist"
    plutil -lint "$APP/Info.plist" >/dev/null

    if [[ "$kind" == "sim" ]]; then
        echo ">> 正在进行 Ad-hoc 签名 (模拟器)..."
        codesign --force --sign - --timestamp=none "$APP"
    elif [[ -n "${IOS_SIGN_IDENTITY:-}" && -n "${IOS_PROVISIONING_PROFILE:-}" ]]; then
        echo ">> 正在进行真机签名..."
        cp "$IOS_PROVISIONING_PROFILE" "$APP/embedded.mobileprovision"
        local entitlements="$APP_DIR/entitlements.plist"
        security cms -D -i "$IOS_PROVISIONING_PROFILE" > "$APP_DIR/profile.plist"
        /usr/libexec/PlistBuddy -x -c 'Print :Entitlements' "$APP_DIR/profile.plist" > "$entitlements"
        codesign --force --sign "$IOS_SIGN_IDENTITY" --entitlements "$entitlements" --timestamp=none "$APP"
    else
        echo ">> 未配置 IOS_SIGN_IDENTITY，进行 Ad-hoc 签名（越狱设备 / 侧载工具适用）..."
        codesign --force --sign - --timestamp=none "$APP" || true
    fi
    echo ">> 成功生成 App: $APP"
}

build_ipa() {
    kind="device"
    build_app
    echo ">> 正在打包 .ipa 安装包..."
    local ipa_dir="$ROOT/target/ios-app/payload"
    local ipa_out="$ROOT/target/ios-app/$APP_NAME.ipa"
    rm -rf "$ipa_dir" "$ipa_out"
    mkdir -p "$ipa_dir/Payload"
    cp -r "$APP" "$ipa_dir/Payload/"
    (cd "$ipa_dir" && zip -qr "$ipa_out" Payload)
    rm -rf "$ipa_dir"
    echo ">> 成功生成 IPA 安装包: $ipa_out"
}

case "$cmd" in
    build)
        build_app
        ;;
    ipa)
        build_ipa
        ;;
    run)
        kind="sim"
        build_app
        if ! xcrun simctl list devices booted | grep -q Booted; then
            device="$(xcrun simctl list devices available | grep -m1 -E 'iPhone' | sed -E 's/.*\(([0-9A-F-]{36})\).*/\1/')"
            xcrun simctl boot "$device"
            open -a Simulator
        fi
        xcrun simctl install booted "$APP"
        exec xcrun simctl launch --console-pty --terminate-running-process booted "$BUNDLE_ID"
        ;;
    install-device)
        kind="device"
        build_app
        xcrun devicectl device install app --device "${IOS_DEVICE:-$(xcrun devicectl list devices | awk '/connected/ {print $3; exit}')}" "$APP"
        ;;
    *)
        echo "unknown command: $cmd" >&2
        exit 2
        ;;
esac
