# 林下植物的贴图 under.png（侧看，根在每格的下边正中，2×2 四格）：拿 Poly Haven（CC0）的真草丛、真蕨叶拼的。
# 用法: python3 -I plants.py <下载目录> <输出目录>
# 下载目录里要有（Poly Haven 模型的 1K 贴图，地址见 README.md）：
#   grass_medium_01_diff_1k.jpg、grass_medium_01_dry_diff_1k.jpg、grass_medium_01_alpha_1k.png、fern_02_diff_1k.jpg、fern_02_alpha_1k.png
# 四格：左上一丛绿草、右上一丛蕨（五片蕨叶从根上散开）、左下一丛枯黄的草、右下一丛半绿半黄的草。
# 草丛在原图里是扁的（宽是高的两倍多）：每格按草丛的宽高比横着压扁塞满，卡片按同样的宽高比放宽（woods.rs 里林下植物那段的 SIZE），不白白画一大片透明
import sys

import numpy as np
from PIL import Image, ImageFilter

src, out = sys.argv[1], sys.argv[2]
CELL = 512
# 每格四边留白（缩到小的 mipmap 时相邻两格不串色）
PAD = 8


def load(name):
    return Image.open(f"{src}/{name}")


def rgba(diff, alpha):
    a = np.asarray(load(alpha)).astype(np.float32)
    if a.ndim == 3:
        a = a[..., 0]
    a = a / a.max()
    c = np.asarray(load(diff).convert("RGB")).astype(np.float32)
    return np.concatenate([c, a[..., None] * 255.0], -1)


def main_piece(a):
    """alpha 里最大的那一块连着的（四邻接），加上整个落在它的外框里的小块（一丛草里没碰着别的叶子的几片）：
    框边上别的岛（旁边那丛的叶梢、单独的长叶片）去掉"""
    m = a > 0.25
    h, w = m.shape
    lab = np.zeros(m.shape, np.int32)
    boxes = [None]
    for y in range(h):
        for x in range(w):
            if not m[y, x] or lab[y, x]:
                continue
            n = len(boxes)
            stack = [(y, x)]
            lab[y, x] = n
            bx = [x, y, x, y, 0]
            while stack:
                cy, cx = stack.pop()
                bx[0], bx[1], bx[2], bx[3], bx[4] = min(bx[0], cx), min(bx[1], cy), max(bx[2], cx), max(bx[3], cy), bx[4] + 1
                for ny, nx in ((cy + 1, cx), (cy - 1, cx), (cy, cx + 1), (cy, cx - 1)):
                    if 0 <= ny < h and 0 <= nx < w and m[ny, nx] and not lab[ny, nx]:
                        lab[ny, nx] = n
                        stack.append((ny, nx))
            boxes.append(bx)
    big = max(range(1, len(boxes)), key=lambda k: boxes[k][4])
    x0, y0, x1, y1, _ = boxes[big]
    keep = np.zeros(len(boxes), bool)
    for k in range(1, len(boxes)):
        b = boxes[k]
        keep[k] = k == big or (b[0] >= x0 and b[2] <= x1 and b[1] >= y0 and b[3] <= y1)
    # 半透明的边（alpha 0..0.25）跟着旁边的块走：膨胀一圈
    kept = keep[lab]
    grown = np.asarray(Image.fromarray((kept * 255).astype(np.uint8)).filter(ImageFilter.MaxFilter(5))) > 0
    return grown, (x0, y0, x1, y1)


def tuft(img, box):
    """草丛：按框截下来、只留这一丛，按它自己的外框横着压扁塞满一格（根在下边正中）"""
    x0, y0, x1, y1 = box
    crop = img[y0:y1, x0:x1].copy()
    keep, (a0, b0, a1, b1) = main_piece(crop[..., 3] / 255.0)
    crop[..., 3] *= keep
    # 底下几根伸到根下面的细茎截掉（模型里埋在土里的那截）：按每一行有多少叶子，从下往上第一行够多的就是地面
    rows = (crop[..., 3] > 64).sum(1)
    b1 = min(b1, int(np.nonzero(rows > rows.max() * 0.2)[0].max()) + 3)
    crop = Image.fromarray(np.clip(crop[b0:b1 + 1, a0:a1 + 1], 0, 255).astype(np.uint8), "RGBA")
    return crop.resize((CELL - 2 * PAD, CELL - 2 * PAD), Image.LANCZOS)


def fern_clump(img, boxes):
    """一丛蕨：几片叶子从根上往外散开、往两边倒（叶柄在下）"""
    big = Image.new("RGBA", (CELL * 2, CELL * 2), (0, 0, 0, 0))
    root = (CELL, CELL * 2 - 8)
    for (x0, y0, x1, y1), ang, k in boxes:
        frond = Image.fromarray(np.clip(img[y0:y1, x0:x1], 0, 255).astype(np.uint8), "RGBA")
        h = int(CELL * 1.7 * k)
        w = max(1, int(frond.width * h / frond.height))
        frond = frond.resize((w, h), Image.LANCZOS)
        # 绕叶柄（下边正中）转：先贴到一张以叶柄为中心的方图上再转
        pad = Image.new("RGBA", (h * 2, h * 2), (0, 0, 0, 0))
        pad.paste(frond, (h - w // 2, 0))
        pad = pad.rotate(ang, resample=Image.BICUBIC)
        big.alpha_composite(pad, (root[0] - h, root[1] - h))
    return big.resize((CELL - 2 * PAD, CELL - 2 * PAD), Image.LANCZOS)


grass = rgba("grass_medium_01_diff_1k.jpg", "grass_medium_01_alpha_1k.png")
dry = rgba("grass_medium_01_dry_diff_1k.jpg", "grass_medium_01_alpha_1k.png")
fern = rgba("fern_02_diff_1k.jpg", "fern_02_alpha_1k.png")
# 原图里五丛草：这里用最大那丛（宽 1.8 倍高）和右下那丛（宽 1.4 倍高，叶子长、往外披）；
# 框避开了旁边单独的叶片（右边那块方的是叶鞘的展开）
BIG = (205, 760, 508, 928)
TALL = (612, 878, 812, 1024)
cells = [
    tuft(grass, BIG),
    fern_clump(fern, [((91, 114, 239, 970), 52, 0.9), ((731, 112, 856, 916), -48, 0.86), ((321, 25, 465, 781), 20, 0.82), ((520, 28, 673, 511), -18, 0.62), ((525, 523, 643, 987), 4, 0.55)]),
    tuft(dry, BIG),
    # 左边枯、右边绿，中间几十个像素里渐变（一丛草里黄叶、绿叶夹着长）
    tuft(dry + (grass - dry) * np.clip((np.arange(1024, dtype=np.float32)[None, :, None] - 680.0) / 64.0, 0.0, 1.0), TALL),
]
canvas = Image.new("RGBA", (CELL * 2, CELL * 2), (0, 0, 0, 0))
for k, c in enumerate(cells):
    canvas.paste(c, ((k % 2) * CELL + PAD, (k // 2) * CELL + PAD))

# 透明处填上附近的颜色（mipmap、双线性取到边上时不发黑）
a = np.asarray(canvas.getchannel("A")).astype(np.float32) / 255.0
c = np.asarray(canvas.convert("RGB")).astype(np.float32)
acc = c.copy()
filled = a > 0.02
for r in (2, 6, 18):
    ka = np.asarray(Image.fromarray((a * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(r))).astype(np.float32) / 255.0
    kc = np.stack([np.asarray(Image.fromarray(np.clip(c[..., i] * a, 0, 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(r))).astype(np.float32) for i in range(3)], -1)
    fill = (~filled) & (ka > 1e-3)
    acc[fill] = kc[fill] / ka[fill][..., None]
    filled |= fill
acc[~filled] = c[a > 0.5].mean(0)
res = Image.fromarray(np.clip(acc, 0, 255).astype(np.uint8))
res.putalpha(canvas.getchannel("A"))
res.save(f"{out}/under.png", optimize=True)
