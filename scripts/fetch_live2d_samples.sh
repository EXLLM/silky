#!/usr/bin/env bash
# 取 Live2D 官方样例模型 Mao，放进 assets/live2d/，给开发和测试用（程序里不带，用户自己取来在设置里导入）。
#
# 为什么只有它：Live2D 的拓展性应用许可（Expandable Application）批下来之前，本程序不让用户导入任意 Live2D 模型，
# 只认固定的人物（按 .moc3 的哈希）。Mao 是 Live2D 的原创样例角色，按 Free Material License 发布，
# 样例条款里对它没有单独的附加条件（Hiyori、Mark 等有，Natori 是合作角色、不能商用）。
# 条款：https://www.live2d.com/eula/live2d-free-material-license-agreement_jp.html
#       https://www.live2d.com/en/learn/sample/model-terms/
#
# 模型文件不放进公开的源码：Free Material License 不许把素材单独再分发，只能作为作品的一部分。
# 声音不取（条款不许分发声音数据），userdata3.json 用不到也不取。
# 版本固定在下面的提交；换版本要同时改 crates/silky_rig/src/allow.rs 里的哈希。
set -euo pipefail

REPO=https://github.com/Live2D/CubismWebSamples
COMMIT=b1de66b0b1f1cb881d95fb6158622aeb6a2827bd
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/assets/live2d"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

git -C "$TMP" init -q
git -C "$TMP" remote add origin "$REPO"
git -C "$TMP" sparse-checkout set --no-cone Samples/Resources/Mao
# 网络不稳时整个拉取会断：重试几次
for i in 1 2 3; do
    git -C "$TMP" fetch -q --depth 1 --filter=blob:none origin "$COMMIT" && break
    [ "$i" = 3 ] && { echo "取不到 $REPO@$COMMIT" >&2; exit 1; }
    sleep 3
done
git -C "$TMP" checkout -q FETCH_HEAD

for name in Mao; do
    src="$TMP/Samples/Resources/$name"
    rm -rf "$OUT/$name"
    mkdir -p "$OUT/$name"
    (cd "$src" && find . -type f ! -path './sounds/*' ! -name '*.userdata3.json' -print0 | while IFS= read -r -d '' f; do
        mkdir -p "$OUT/$name/$(dirname "$f")"
        cp "$f" "$OUT/$name/$f"
    done)
done

cat > "$OUT/README.md" <<'EOF'
# Live2D 官方样例模型（Mao）

由 scripts/fetch_live2d_samples.sh 从 Live2D/CubismWebSamples 取来，给开发和测试用。不要随源码或程序发布。

This content uses sample data owned and copyrighted by Live2D Inc. The sample data are utilized in accordance with
terms and conditions set by Live2D Inc. This content itself is created at the author's sole discretion.

- Free Material License: https://www.live2d.com/eula/live2d-free-material-license-agreement_jp.html
- Sample model terms: https://www.live2d.com/en/learn/sample/model-terms/
EOF

sha256sum "$OUT"/*/*.moc3
