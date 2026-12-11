# 云杉的枝条贴图，全部程序画（不需要下载任何东西）。用法: python3 -I branches.py <输出目录>
# branch.png / branch_n.png：活枝俯视（颜色 + 每簇针叶的朝向）；comb.png / comb_n.png：活枝侧看（挂在枝条下面的竖卡）；dead.png：树冠以下的半枯枝
import math
import random
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

out = sys.argv[1]

SS = 4


def stem(draw, pts, w0, w1, color):
    n = len(pts)
    for i in range(n - 1):
        t = i / (n - 1)
        w = w0 + (w1 - w0) * t
        draw.line([pts[i], pts[i + 1]], fill=color, width=max(1, int(w)))



def bleed(img):
    a = np.asarray(img.getchannel("A")).astype(np.float32) / 255.0
    c = np.asarray(img.convert("RGB")).astype(np.float32)
    acc = np.zeros_like(c)
    wsum = np.zeros_like(a)
    for r in (2, 6, 18, 48):
        k = Image.fromarray((a * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(r))
        ka = np.asarray(k).astype(np.float32) / 255.0
        kc = np.stack([np.asarray(Image.fromarray(np.clip(c[..., i] * a, 0, 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(r))).astype(np.float32) for i in range(3)], -1)
        fill = (wsum < 1e-3) & (ka > 1e-3)
        acc[fill] = kc[fill] / ka[fill][..., None]
        wsum[fill] = 1.0
    acc[wsum < 1e-3] = c[a > 0.5].mean(0)
    keep = a > 0.02
    acc[keep] = c[keep]
    out = Image.fromarray(np.clip(acc, 0, 255).astype(np.uint8))
    out.putalpha(img.getchannel("A"))
    return out


def finish(canvas, normals, W, H):
    """缩小、透明处填上附近的颜色。法线缩小时按 alpha 加权平均（不让透明处的默认值掺进来），透明处同样往外填"""
    img = canvas.resize((W // SS, H // SS), Image.LANCZOS)
    a = np.asarray(canvas.getchannel("A")).astype(np.float32) / 255.0
    n = np.asarray(normals.convert("RGB")).astype(np.float32) / 255.0 * 2.0 - 1.0
    k = SS
    h, w = H // k, W // k
    wa = a.reshape(h, k, w, k).sum((1, 3))
    nn = (n * a[..., None]).reshape(h, k, w, k, 3).sum((1, 3)) / np.maximum(wa, 1e-6)[..., None]
    nn /= np.maximum(np.linalg.norm(nn, axis=-1, keepdims=True), 1e-6)
    nimg = Image.fromarray(np.clip((nn * 0.5 + 0.5) * 255 + 0.5, 0, 255).astype(np.uint8))
    nimg.putalpha(img.getchannel("A"))
    return bleed(img), bleed(nimg)


class Shoots:
    """一根根小枝（二维折线 + 每点的“朝上”分量），最后统一按深度排好画针叶"""

    def __init__(self):
        self.needles = []  # (z, x0, y0, x1, y1, color, width)
        self.stems = []

    def shoot(self, pts, needle_len, density, dark, young_from, depth, up_bias=0.0, gap=0.0, facing=1.0):
        """沿一根小枝排针叶：每一点上绕枝条转一圈的几根针叶，与枝条成 50–75°、朝前斜。
        三维方向投影到图上：朝着看的人（z>0）或背着的针叶看上去短。z 是深度，用来先画后面的再画前面的，后面的暗一些。
        dark: 老叶的基本灰度；young_from: 从枝条的哪儿起是梢上新长的黄绿色；depth: 整根枝条的前后（树冠里头的暗）"""
        n = len(pts)
        total = sum(math.hypot(pts[i + 1][0] - pts[i][0], pts[i + 1][1] - pts[i][1]) for i in range(n - 1))
        walked = 0.0
        for i in range(n - 1):
            (ax, ay), (bx, by) = pts[i], pts[i + 1]
            seg = math.hypot(bx - ax, by - ay)
            if seg < 1e-3:
                continue
            tx, ty = (bx - ax) / seg, (by - ay) / seg
            # 枝条平面内的法线
            nx, ny = -ty, tx
            k = max(1, int(seg * density))
            for j in range(k):
                f = (j + random.random()) / k
                px, py = ax + (bx - ax) * f, ay + (by - ay) * f
                t = (walked + seg * f) / max(total, 1e-3)
                if gap > 0 and random.random() < gap:
                    continue
                young = t > young_from and random.random() < 0.75
                for _ in range(3):
                    phi = random.uniform(0, math.tau)
                    alpha = math.radians(random.uniform(48, 78))
                    # 三维：沿枝条 cos α，绕枝条 sin α（平面内 cos φ、朝外 sin φ）
                    d3 = (math.cos(alpha), math.sin(alpha) * math.cos(phi), math.sin(alpha) * math.sin(phi))
                    L = needle_len * random.uniform(0.75, 1.1) * (1.0 - 0.25 * t)
                    ex = px + (tx * d3[0] + nx * d3[1]) * L
                    ey = py + (ty * d3[0] + ny * d3[1]) * L
                    z = d3[2] + up_bias
                    # 明暗交给法线贴图（这一簇针叶绕小枝朝哪边）；颜色里只留树冠里头的暗、背面的针叶被前面挡掉一些天光
                    shade = (0.9 + 0.1 * z) * depth
                    if young:
                        c = (random.randint(84, 104), random.randint(104, 124), random.randint(58, 74))
                    else:
                        g = dark + random.randint(-8, 9)
                        c = (g - 6, g + 14, g - 8)
                    c = tuple(int(max(0, min(255, v * shade))) for v in c)
                    # 法线：这根针叶从小枝往外指的那个方向（垂直于小枝）。x 沿 u（朝右）、y 沿 v（朝下）、z 朝着看图的人：
                    # 平卡上 z 对着天（看得见的这一面是枝条的上面，见 forest_geo.wgsl 的 needle_normal）；facing 把 z 收小（竖卡两面都有人看）
                    nrm = (nx * math.cos(phi), ny * math.cos(phi), math.sin(phi) * facing)
                    self.needles.append((z + depth * 0.5, px, py, ex, ey, c, nrm))
            walked += seg

    def stem(self, pts, w0, w1, color):
        self.stems.append((pts, w0, w1, color))

    def draw(self, draw, width, ndraw):
        """颜色画进 draw，法线（0..255 编码）画进 ndraw，同样的先后：前面的盖住后面的"""
        for pts, w0, w1, color in self.stems:
            n = len(pts)
            for i in range(n - 1):
                t = i / max(n - 1, 1)
                w = max(1, int(w0 + (w1 - w0) * t))
                draw.line([pts[i], pts[i + 1]], fill=color + (255,), width=w)
                ndraw.line([pts[i], pts[i + 1]], fill=(128, 128, 0, 255), width=w)
        self.needles.sort(key=lambda r: r[0])
        for z, x0, y0, x1, y1, c, nrm in self.needles:
            draw.line([(x0, y0), (x1, y1)], fill=c + (255,), width=width)
            ndraw.line([(x0, y0), (x1, y1)], fill=tuple(int(round((v * 0.5 + 0.5) * 255)) for v in nrm) + (255,), width=width)


def curve(x, y, ang, length, bend, steps):
    """从 (x, y) 朝 ang（弧度，图像坐标）长 length 的弧，每步转 bend"""
    pts = [(x, y)]
    a = ang
    for _ in range(steps):
        x += math.cos(a) * length / steps
        y += math.sin(a) * length / steps
        a += bend
        pts.append((x, y))
    return pts


def spruce_branch(seed):
    """欧洲云杉的一根枝条，俯视：基部在左、梢在右、主轴在正中。主轴两侧交替长出侧枝，侧枝上再分出小枝，每一根都是一圈针叶包着的“瓶刷”
    （冷杉的针叶排成平平的两列，侧看、俯看都是一片片羽状的叶子；云杉的针叶绕着小枝长一圈，俯看是毛茸茸的一团团，轮廓毛糙）。
    针叶按三维的朝向投影下来：朝着看的人的短、朝上的亮、背面的先画、暗；梢上一截是新长的黄绿色，靠主轴的里头暗"""
    random.seed(seed)
    W, H = 1024 * SS, 512 * SS
    canvas = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    sh = Shoots()
    y0 = H * 0.5
    x0, x1 = W * 0.015, W * 0.975
    bend = lambda t: y0 + math.sin(t * 2.4 + seed) * H * 0.025
    axis = [(x0 + (x1 - x0) * t, bend(t)) for t in np.linspace(0, 1, 60)]
    nl = 8.5 * SS
    sh.stem(axis, 9 * SS, 2 * SS, (70, 56, 44))
    # 主轴自己的针叶：基部那一段（贴着树干、不见光）掉光了
    sh.shoot(axis[8:], nl * 1.1, 1.6 / SS, 46, 0.86, 0.85, gap=0.15)
    n = 44
    side = 1
    for i in range(n):
        t = 0.08 + 0.88 * i / n + random.uniform(-0.01, 0.01)
        side = -side if random.random() < 0.85 else side
        if random.random() < 0.12:
            continue
        x, y = x0 + (x1 - x0) * t, bend(t)
        # 侧枝：中段长、梢上短，每根差得多（轮廓参差）
        reach = (0.42 * math.sin(math.pi * min(t * 1.05, 1.0)) ** 0.55 + 0.05) * random.uniform(0.5, 1.15) * H
        reach = min(reach, 0.47 * H)
        ang = math.radians(side * -random.uniform(38, 62))
        pts = curve(x, y, ang, reach, side * math.radians(random.uniform(0.5, 2.5)), 12)
        sh.stem(pts, 3 * SS, 1 * SS, (78, 62, 48))
        depth = random.uniform(0.82, 1.0)
        sh.shoot(pts, nl, 1.6 / SS, random.randint(42, 54), random.uniform(0.7, 0.85), depth)
        # 侧枝上的小枝：交替朝两边，朝外撇
        m = int(reach / (H * 0.035))
        for k in range(m):
            f = 0.15 + 0.75 * (k + random.uniform(-0.2, 0.2)) / max(m, 1)
            j = min(int(f * (len(pts) - 1)), len(pts) - 2)
            px, py = pts[j]
            dx, dy = pts[j + 1][0] - px, pts[j + 1][1] - py
            base = math.atan2(dy, dx)
            s2 = 1 if k % 2 == 0 else -1
            L = reach * random.uniform(0.25, 0.45) * (1.0 - 0.5 * f)
            sub = curve(px, py, base + s2 * math.radians(random.uniform(35, 60)), L, 0.0, 5)
            sh.stem(sub, 1.5 * SS, 1 * SS, (80, 66, 52))
            sh.shoot(sub, nl * 0.9, 1.6 / SS, random.randint(42, 56), random.uniform(0.55, 0.75), depth * random.uniform(0.9, 1.05))
    # 梢上顺着主轴一簇
    tip = curve(x1 - H * 0.22, bend(0.97), random.uniform(-0.1, 0.1), H * 0.24, 0.0, 6)
    sh.shoot(tip, nl, 1.6 / SS, 52, 0.55, 1.0)
    normals = Image.new("RGBA", (W, H), (128, 128, 0, 0))
    sh.draw(draw, int(1.3 * SS), ImageDraw.Draw(normals))
    return finish(canvas, normals, W, H)


def spruce_comb(seed):
    """活枝侧看：主枝在正中（v = 0.5），上面一层朝前上方翘的小枝（枝条上面那一层针叶，侧看是毛糙的一道），下面垂着一簇簇小枝
    （欧洲云杉的“梳子”枝）。每根小枝都是一圈针叶的“瓶刷”，垂下来的再分出一两根，长短差得多：侧看是一团团毛茸茸的、下沿参差的一层，
    不是一排整齐的长流苏（那样从侧面看每根枝条是一片羽毛，树冠像一叠羽叶）。主枝本身藏在针叶里"""
    random.seed(seed)
    W, H = 512 * SS, 256 * SS
    canvas = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    sh = Shoots()
    y0 = H * 0.5
    x0, x1 = W * 0.015, W * 0.985
    axis_y = lambda t: y0 - H * 0.05 * t ** 3 + math.sin(t * 4.0 + seed) * H * 0.006
    axis = [(x0 + (x1 - x0) * t, axis_y(t)) for t in np.linspace(0, 1, 60)]
    nl = 4.5 * SS
    sh.stem(axis, 4.0 * SS, 1.2 * SS, (72, 60, 50))
    sh.shoot(axis[6:], nl * 1.1, 3.0 / SS, 46, 0.88, 0.9, gap=0.05, facing=0.4)
    # 上面一层：朝前上方翘的短小枝
    for i in range(30):
        t = random.uniform(0.12, 0.97)
        x, y = x0 + (x1 - x0) * t, axis_y(t)
        L = H * random.uniform(0.06, 0.16) * (1.0 - 0.35 * t)
        up = curve(x, y, -math.radians(random.uniform(20, 60)), L, -math.radians(random.uniform(0, 4)), 4)
        sh.shoot(up, nl * 0.95, 3.0 / SS, random.randint(44, 56), 0.6, random.uniform(0.9, 1.05), facing=0.4)
    n = 52
    for i in range(n):
        t = 0.05 + 0.92 * i / n + random.uniform(-0.01, 0.01)
        if random.random() < 0.15:
            continue
        x, y = x0 + (x1 - x0) * t, axis_y(t)
        env = math.sin(math.pi * min(t * 1.1, 1.0)) ** 0.6
        # 大多短，零星几根长的（下沿参差）
        length = (H * 0.46) * (0.15 + 0.6 * env) * random.uniform(0.3, 1.0) ** 1.6
        a0 = math.radians(random.uniform(15, 60))
        pts = [(x, y)]
        a = a0
        for k in range(8):
            a += (math.radians(random.uniform(78, 102)) - a) * 0.3
            x += math.cos(a) * length / 8
            y += math.sin(a) * length / 8
            pts.append((x, y))
        depth = random.uniform(0.8, 1.0)
        sh.stem(pts, 1.4 * SS, 0.7 * SS, (74, 62, 52))
        sh.shoot(pts, nl * random.uniform(0.85, 1.05), 3.0 / SS, random.randint(40, 54), random.uniform(0.62, 0.82), depth, facing=0.4)
        # 垂枝上分出的小枝，朝两边撇
        for _ in range(random.randint(1, 3)):
            j = random.randint(1, len(pts) - 2)
            px, py = pts[j]
            sub = curve(px, py, math.radians(90 + random.choice([-1, 1]) * random.uniform(35, 70)), max(length * random.uniform(0.25, 0.5), H * 0.03), 0.0, 4)
            sh.shoot(sub, nl * 0.85, 3.0 / SS, random.randint(42, 56), 0.5, depth * 0.95, facing=0.4)
    normals = Image.new("RGBA", (W, H), (128, 128, 0, 0))
    sh.draw(draw, int(1.0 * SS), ImageDraw.Draw(normals))
    return finish(canvas, normals, W, H)


def dead_branch(seed):
    """树冠以下那些半枯的枝条，侧看：主枝从左边的基部平伸出去、梢上微微翘起，底下垂着一串串细枝（云杉的“梳子”枝），
    细枝上稀稀拉拉留着几簇针叶。主枝在正中（v = 0.5），下垂的细枝在下半张：平着贴是一根带细枝的枝条，竖着挂（见 woods.rs 的 card 的 hang）
    是一道垂下来的细帘子（照片里右边树干上一根根往下弯的长枝和挂在上面的细枝织成的网）。先算出所有线段与针叶，再整体画"""
    random.seed(seed)
    W, H = 512 * 4, 256 * 4
    canvas = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    y0 = H * 0.5
    x0, x1 = W * 0.015, W * 0.985

    def axis_y(t):
        # 梢上微微翘起
        return y0 - H * 0.06 * t ** 3 + math.sin(t * 5.0 + seed) * H * 0.008

    def tufts(pts, n, size):
        """细枝上的几簇针叶：一簇是从一点往外放射的十来根短线"""
        for _ in range(n):
            px, py = pts[random.randint(len(pts) // 3, len(pts) - 1)]
            g = random.randint(34, 52)
            for _ in range(random.randint(8, 14)):
                a = random.uniform(0, math.tau)
                r = size * random.uniform(0.5, 1.0)
                draw.line([(px, py), (px + math.cos(a) * r, py + math.sin(a) * r)], fill=(g, g + 14, g - 6, 255), width=3)

    # 主枝
    axis = [(x0 + (x1 - x0) * t, axis_y(t)) for t in np.linspace(0, 1, 50)]
    stem(draw, axis, 24, 5, (84, 72, 62, 255))
    # 下垂的细枝：从主枝上隔一段垂下来，先往外斜、再往下垂，越往梢越密越短
    n = 34
    for i in range(n):
        t = 0.06 + 0.9 * i / n + random.uniform(-0.01, 0.01)
        if random.random() < 0.2:
            continue
        x, y = x0 + (x1 - x0) * t, axis_y(t)
        length = H * random.uniform(0.18, 0.46) * (1.0 - 0.45 * t)
        ang = random.uniform(-25, 10)  # 起始方向（度，0 为沿主枝往外，负的朝下）
        pts = [(x, y)]
        a = math.radians(ang)
        for k in range(10):
            # 越往下越竖
            a += (math.radians(-88) - a) * 0.28
            x += math.cos(a) * length / 10
            y -= math.sin(a) * length / 10
            pts.append((x, y))
        g = random.randint(70, 90)
        stem(draw, pts, 9, 3, (g + 8, g, g - 8, 255))
        if random.random() < 0.6:
            tufts(pts, random.randint(1, 3), H * 0.035)
    # 主枝上方几根朝外的短枝，梢上一簇针叶
    for i in range(10):
        t = random.uniform(0.15, 0.95)
        x, y = x0 + (x1 - x0) * t, axis_y(t)
        a = math.radians(random.uniform(20, 55))
        L = H * random.uniform(0.08, 0.2)
        pts = [(x, y), (x + math.cos(a) * L, y - math.sin(a) * L)]
        stem(draw, pts, 7, 3, (86, 76, 66, 255))
        tufts(pts, 1, H * 0.03)
    tufts(axis[-12:], 3, H * 0.04)
    img = canvas.resize((W // 4, H // 4), Image.LANCZOS)
    return bleed(img)


c, n = spruce_branch(3)
c.save(f"{out}/branch.png", optimize=True)
n.convert("RGB").save(f"{out}/branch_n.png", optimize=True)
dead_branch(5).save(f"{out}/dead.png", optimize=True)
c, n = spruce_comb(7)
c.save(f"{out}/comb.png", optimize=True)
n.convert("RGB").save(f"{out}/comb_n.png", optimize=True)
print("ok")
