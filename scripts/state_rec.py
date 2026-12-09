#!/usr/bin/env python3
"""把 vn_cast 的形象切换时间表（record_form_switch_timeline 写的 sprites.csv）叠成视频。

用法：python3 scripts/state_rec.py <sprites.csv> <form 编号=立绘路径>... -o <out.mp4>
例：  python3 scripts/state_rec.py reports/form-switch/sprites.csv 10=fear.png 20=love.png -o reports/form-switch/form_switch.mp4

每一帧按 csv 里的位置、尺寸把对应的立绘画到 1280x720 的画布上（与应用里 Sprite 的几何一致：静止位置取整、位移按亚像素），
左上角标出时间与此刻的形象。需要 Pillow 与 ffmpeg。
"""

import argparse
import math
import csv
import subprocess
import sys
from collections import defaultdict

from PIL import Image, ImageDraw

W, H, FPS = 1280, 720, 60


def background():
    # 夜色渐变，让半透明的边缘看得清
    top, bottom = (22, 26, 48), (70, 58, 84)
    img = Image.new("RGB", (W, H))
    px = img.load()
    for y in range(H):
        k = y / (H - 1)
        c = tuple(round(a + (b - a) * k) for a, b in zip(top, bottom))
        for x in range(W):
            px[x, y] = c
    return img


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("csv")
    ap.add_argument("forms", nargs="+", help="形象编号=图片路径")
    ap.add_argument("-o", "--out", required=True)
    args = ap.parse_args()

    images, names = {}, {}
    for item in args.forms:
        key, path = item.split("=", 1)
        images[int(key)] = Image.open(path).convert("RGBA")
        names[int(key)] = path.rsplit("/", 1)[-1]

    rows = defaultdict(list)
    with open(args.csv, newline="") as f:
        for r in csv.DictReader(f):
            rows[int(r["frame"])].append(r)
    if not rows:
        sys.exit("csv 是空的")

    # 同一个形象的尺寸不变，缩放只做一次
    cache = {}

    def sprite_image(form, w, h, shade):
        k = (form, w, h, round(shade, 3))
        if k not in cache:
            im = images[form].resize((w, h), Image.LANCZOS)
            if shade < 1.0:
                r, g, b, a = im.split()
                rgb = Image.merge("RGB", (r, g, b)).point(lambda v: round(v * shade))
                im = Image.merge("RGBA", (*rgb.split(), a))
            cache[k] = im
        return cache[k]

    bg = background()
    proc = subprocess.Popen(
        ["ffmpeg", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W}x{H}", "-r", str(FPS), "-i", "-",
         "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", args.out],
        stdin=subprocess.PIPE,
    )
    for frame in sorted(rows):
        canvas = bg.convert("RGBA")
        label = ""
        for r in rows[frame]:
            form = int(r["form"])
            if form == 0:
                continue
            # 与 paint_cast 一样：静止位置取整，位移（dx、dy 列，旧 csv 没有）按亚像素加上
            x, y, w, h = round(float(r["x"])), round(float(r["y"])), round(float(r["w"])), round(float(r["h"]))
            x, y = x + float(r.get("dx") or 0), y + float(r.get("dy") or 0)
            alpha, shade = float(r.get("alpha", 1.0)), float(r["shade"])
            if alpha <= 0.003 or w <= 0 or h <= 0:
                continue
            layer = sprite_image(form, w, h, shade)
            # 旧的 csv 带 alpha 列：按它把整张图的不透明度再乘一次
            if alpha < 1.0:
                a = layer.getchannel("A").point(lambda v, k=alpha: round(v * k))
                layer = layer.copy()
                layer.putalpha(a)
            # 小数部分用双线性平移（按预乘 alpha 取样，边缘不发黑），整数部分直接贴
            ix, iy = math.floor(x), math.floor(y)
            fx, fy = x - ix, y - iy
            if fx > 1e-3 or fy > 1e-3:
                pm = layer.convert("RGBa")
                pm = pm.transform((w + 1, h + 1), Image.AFFINE, (1, 0, -fx, 0, 1, -fy), resample=Image.BILINEAR)
                layer = pm.convert("RGBA")
            canvas.alpha_composite(layer, (ix, iy))
            label = names[form]
        d = ImageDraw.Draw(canvas)
        t = float(rows[frame][0]["t"])
        d.text((16, 14), f"t = {t:5.2f} s   form: {label or '-'}", fill=(235, 235, 240))
        proc.stdin.write(canvas.convert("RGB").tobytes())
    proc.stdin.close()
    if proc.wait() != 0:
        sys.exit("ffmpeg 失败")
    print(args.out)


if __name__ == "__main__":
    main()
