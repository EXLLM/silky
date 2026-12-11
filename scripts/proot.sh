#!/usr/bin/env bash
# 编译本地 Agent 的 Linux 环境要用的 proot（termux 分支）与它的 loader，给 Android 打包用。
# Android 10 起应用不能执行自己下载、写进数据目录的程序，只有安装时从 APK 解压到 nativeLibraryDir 的
# lib*.so 能执行：proot 与 loader 就以 libproot.so、libproot-loader.so 的名字放进 APK，
# 用户下载的 Linux 系统里的程序都经它们运行（见 app/src/ai/linux.rs）。
#
#   scripts/proot.sh [--abi arm64|x86_64]   产物在 target/proot/<apk_abi>/，已经有了就不重编
#
# 源码固定版本、核对 sha256，下载到 target/proot-src/。talloc 不走 waf 配置：只编 talloc.c 一个文件，
# 配置写在下面的 config.h 里。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MIN_SDK=29
TALLOC_VERSION=2.5.0
TALLOC_SHA256=912afa237510ae542a7733998eb18a12bcda35ab6729c8e2ddb43e8d0ebab007
PROOT_COMMIT=c0b2d098469a64a88c0a7e240b1a1dc252988cdb
PROOT_SHA256=192da4ee65a8ee73768069ba232c706f97a2002864e6d29ea35024075529abfd

abi="arm64"
while [[ $# -gt 0 ]]; do
    case "$1" in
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

OUT="$ROOT/target/proot/$apk_abi"
if [[ -f "$OUT/libproot.so" && -f "$OUT/libproot-loader.so" ]]; then
    exit 0
fi

ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    ANDROID_NDK_HOME="$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)"
fi
[[ -d "$ANDROID_NDK_HOME" ]] || { echo "NDK not found; set ANDROID_NDK_HOME" >&2; exit 1; }
BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
CC="$BIN/$triple$MIN_SDK-clang"

SRC="$ROOT/target/proot-src"
mkdir -p "$SRC"

fetch() {
    local url="$1" file="$2" sha="$3"
    if [[ ! -f "$SRC/$file" ]] || ! echo "$sha  $SRC/$file" | sha256sum -c --status; then
        echo ">> 下载 $url"
        curl -sSfL --max-time 300 -o "$SRC/$file.part" "$url"
        echo "$sha  $SRC/$file.part" | sha256sum -c --status || { echo "checksum mismatch: $file" >&2; rm -f "$SRC/$file.part"; exit 1; }
        mv "$SRC/$file.part" "$SRC/$file"
    fi
}
fetch "https://download.samba.org/pub/talloc/talloc-$TALLOC_VERSION.tar.gz" "talloc-$TALLOC_VERSION.tar.gz" "$TALLOC_SHA256"
fetch "https://codeload.github.com/termux/proot/tar.gz/$PROOT_COMMIT" "proot-$PROOT_COMMIT.tar.gz" "$PROOT_SHA256"

WORK="$SRC/build-$apk_abi"
rm -rf "$WORK"
mkdir -p "$WORK/proot"
tar xzf "$SRC/talloc-$TALLOC_VERSION.tar.gz" -C "$WORK"
tar xzf "$SRC/proot-$PROOT_COMMIT.tar.gz" -C "$WORK/proot" --strip-components=1

echo ">> talloc"
cat > "$WORK/config.h" <<'EOF'
/* 交叉编译 talloc 用的最小配置：Android bionic（API 29）上有的都标出来 */
#define HAVE_STDBOOL_H 1
#define HAVE_BOOL 1
#define HAVE_STDINT_H 1
#define HAVE_INTTYPES_H 1
#define HAVE_STRING_H 1
#define HAVE_STRINGS_H 1
#define HAVE_STDLIB_H 1
#define HAVE_UNISTD_H 1
#define HAVE_SYS_TYPES_H 1
#define HAVE_SYS_STAT_H 1
#define HAVE_FCNTL_H 1
#define HAVE_ERRNO_H 1
#define HAVE_LIMITS_H 1
#define HAVE_STDARG_H 1
#define HAVE_VA_COPY 1
#define HAVE_C99_VSNPRINTF 1
#define HAVE_SNPRINTF 1
#define HAVE_VSNPRINTF 1
#define HAVE_ASPRINTF 1
#define HAVE_VASPRINTF 1
#define HAVE_STRNLEN 1
#define HAVE_STRNDUP 1
#define HAVE_SETENV 1
#define HAVE_GETAUXVAL 1
#define HAVE_SYS_AUXV_H 1
#define HAVE_INTPTR_T 1
#define HAVE_UINTPTR_T 1
#define HAVE_PTRDIFF_T 1
#define HAVE_SIG_ATOMIC_T_TYPE 1
#define HAVE_VARIABLE_ATTRIBUTE_ALIGNED 1
#define HAVE___ATTRIBUTE__ 1
#define HAVE_CONSTRUCTOR_ATTRIBUTE 1
#define HAVE_DESTRUCTOR_ATTRIBUTE 1
#define HAVE_FUNCTION_ATTRIBUTE_FORMAT 1
#define HAVE_USLEEP 1
#define HAVE_MEMMOVE 1
#define HAVE_GETPEEREID 1
#define HAVE_SETPROCTITLE 1
#define HAVE_DLFCN_H 1
#define HAVE_DLOPEN 1
#define HAVE_DLSYM 1
#define HAVE_MEMSET_S 1
#define HAVE_MEMSET_EXPLICIT 1
#define TALLOC_BUILD_VERSION_MAJOR 2
#define TALLOC_BUILD_VERSION_MINOR 5
#define TALLOC_BUILD_VERSION_RELEASE 0
#include <dlfcn.h>
/* bionic 没有 memset_explicit：memset 加编译器屏障，不被优化掉 */
#include <string.h>
static inline void *memset_explicit(void *s, int c, size_t n) {
	memset(s, c, n);
	__asm__ __volatile__("" : : "r"(s) : "memory");
	return s;
}
EOF
T="$WORK/talloc-$TALLOC_VERSION"
"$CC" -O2 -fPIC -D_GNU_SOURCE -D__STDC_WANT_LIB_EXT1__=1 -DHAVE_CONFIG_H -I"$WORK" -I"$T" -I"$T/lib/replace" -c "$T/talloc.c" -o "$WORK/talloc.o"
"$BIN/llvm-ar" rcs "$WORK/libtalloc.a" "$WORK/talloc.o"
cp "$T/talloc.h" "$WORK/"

echo ">> proot"
# 这个文件用了 strcmp、memset 却没包含 string.h（新版 clang 把隐式声明当错误）
sed -i '0,/#include/s//#include <string.h>\n#include/' "$WORK/proot/src/extension/ashmem_memfd/ashmem_memfd.c"
# loader 不打包进 proot：运行时由 PROOT_LOADER 指到 nativeLibraryDir 里的 libproot-loader.so
make -C "$WORK/proot/src" -j"$(nproc)" \
    CC="$CC" LD="$CC" OBJCOPY="$BIN/llvm-objcopy" OBJDUMP="$BIN/llvm-objdump" STRIP="$BIN/llvm-strip" \
    CPPFLAGS="-D_FILE_OFFSET_BITS=64 -D_GNU_SOURCE -I. -I$WORK" \
    LDFLAGS="-L$WORK -ltalloc -Wl,-z,noexecstack -Wl,-z,max-page-size=16384" \
    PROOT_UNBUNDLE_LOADER=/silky/unset HAS_LOADER_32BIT= \
    proot

mkdir -p "$OUT"
"$BIN/llvm-strip" -o "$OUT/libproot.so" "$WORK/proot/src/proot"
"$BIN/llvm-strip" -o "$OUT/libproot-loader.so" "$WORK/proot/src/loader/loader"
ls -l "$OUT"
