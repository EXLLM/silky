//! net.rs 的测试。

use super::*;

fn rng(seed: u64) -> impl FnMut() -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    }
}

fn rand(n: usize, seed: u64) -> Vec<f32> {
    let mut r = rng(seed);
    (0..n).map(|_| r()).collect()
}

/// 没有能跑计算着色器的显卡时跳过
fn gpu() -> Option<Gpu> {
    match Gpu::new(1 << 20) {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("跳过：{e}");
            None
        }
    }
}

/// 把几个张量（名字、形状、内容，按原来的排布）放进权重缓冲，按 Net::new 的排法
fn weights(gpu: &Gpu, list: &[(&str, Vec<usize>, Vec<f32>)]) -> (wgpu::Buffer, Weights) {
    let mut index = HashMap::new();
    let mut data = Vec::new();
    for (name, shape, v) in list {
        let off = data.len() as u32;
        let mut packed = vec![0.0; v.len()];
        pack(shape, bytemuck::cast_slice(v), &mut packed);
        data.extend(packed);
        data.resize(data.len().div_ceil(ALIGN as usize) * ALIGN as usize, 0.0);
        index.insert((*name).to_owned(), (off, shape.clone()));
    }
    let buf = gpu.weights(data.len() as u64, |view| view.slice(..data.len() * 4).copy_from_slice(bytemuck::cast_slice(&data)));
    (buf, Weights { index, pos: Vec::new(), out_bias: 0.0 })
}

fn close(got: &[f32], want: &[f32], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}：个数");
    let worst = got.iter().zip(want).map(|(a, b)| (a - b).abs() / (1.0 + b.abs())).fold(0.0, f32::max);
    assert!(worst < 2e-5, "{what}：最大相对误差 {worst}");
}

fn gelu(x: f32) -> f32 {
    // 精确的 erf（f64 的级数），与着色器里的近似比
    let erf = |x: f64| {
        let (mut sum, mut term, mut n) = (x, x, 0.0);
        while term.abs() > 1e-17 {
            n += 1.0;
            term *= -x * x / n;
            sum += term / (2.0 * n + 1.0);
        }
        sum * 2.0 / std::f64::consts::PI.sqrt()
    };
    (0.5 * f64::from(x) * (1.0 + erf(f64::from(x) / 2f64.sqrt()))) as f32
}

/// HWC 的卷积（权重 OIHW，原来的排布）
#[allow(clippy::too_many_arguments)]
fn conv_ref(x: &[f32], (h, w, c): (usize, usize, usize), wt: &[f32], bias: Option<&[f32]>, (o, k): (usize, usize), stride: usize, pad: usize, relu_in: bool) -> (Vec<f32>, usize, usize) {
    let (oh, ow) = ((h + 2 * pad - k) / stride + 1, (w + 2 * pad - k) / stride + 1);
    let mut out = vec![0.0; oh * ow * o];
    for oy in 0..oh {
        for ox in 0..ow {
            for co in 0..o {
                let mut s = bias.map_or(0.0, |b| b[co]);
                for ci in 0..c {
                    for ky in 0..k {
                        for kx in 0..k {
                            let (iy, ix) = ((oy * stride + ky) as isize - pad as isize, (ox * stride + kx) as isize - pad as isize);
                            if iy < 0 || ix < 0 || iy >= h as isize || ix >= w as isize {
                                continue;
                            }
                            let v = x[(iy as usize * w + ix as usize) * c + ci];
                            s += if relu_in { v.max(0.0) } else { v } * wt[((co * c + ci) * k + ky) * k + kx];
                        }
                    }
                }
                out[(oy * ow + ox) * o + co] = s;
            }
        }
    }
    (out, oh, ow)
}

/// align_corners=True 的双线性放大（HWC）
fn up_ref(x: &[f32], (h, w, c): (usize, usize, usize), (oh, ow): (usize, usize)) -> Vec<f32> {
    let (ry, rx) = (ratio(h as u32, oh as u32), ratio(w as u32, ow as u32));
    let mut out = vec![0.0; oh * ow * c];
    for oy in 0..oh {
        for ox in 0..ow {
            let (fy, fx) = (oy as f32 * ry, ox as f32 * rx);
            let (y0, x0) = ((fy as usize).min(h - 1), (fx as usize).min(w - 1));
            let (y1, x1) = ((y0 + 1).min(h - 1), (x0 + 1).min(w - 1));
            let (ly, lx) = (fy - y0 as f32, fx - x0 as f32);
            for ch in 0..c {
                let g = |y: usize, xx: usize| x[(y * w + xx) * c + ch];
                out[(oy * ow + ox) * c + ch] = (1.0 - ly) * ((1.0 - lx) * g(y0, x0) + lx * g(y0, x1)) + ly * ((1.0 - lx) * g(y1, x0) + lx * g(y1, x1));
            }
        }
    }
    out
}

#[test]
fn dense_matmul_with_every_epilogue() {
    let Some(g) = gpu() else { return };
    let (m, n, k, batch) = (70u32, 50u32, 37u32, 2u32);
    let wt = rand((n * k) as usize, 1);
    let bias = rand(n as usize, 2);
    let gamma = rand(n as usize, 3);
    let (buf, w) = weights(&g, &[("l.weight", vec![n as usize, k as usize], wt.clone()), ("l.bias", vec![n as usize], bias.clone()), ("g", vec![n as usize], gamma.clone())]);
    // A：两批，每行 k 个数、行距 k + 3；C 的行距 n + 5
    let (a_rs, c_rs) = (k + 3, n + 5);
    let a = rand((batch * m * a_rs) as usize, 4);
    let res = rand((m * n) as usize, 5);
    let res2 = rand((m * n) as usize, 6);
    let (a_off, res_off, res2_off) = (0, batch * m * a_rs, batch * m * a_rs + m * n);
    let c_off = res2_off + m * n;
    let p = Mm {
        m,
        n,
        k,
        flags: BIAS | GAMMA | RES | RES2,
        a_off,
        a_rs,
        a_bs: m * a_rs,
        b_off: w.at("l.weight").unwrap(),
        b_sk: 1,
        b_sn: k,
        bias_off: w.at("l.bias").unwrap(),
        gamma_off: w.at("g").unwrap(),
        res_off,
        res2_off,
        res_rs: n,
        c_off,
        c_rs,
        c_bs: m * c_rs,
        act: ACT_GELU,
        alpha: 0.5,
        ..Default::default()
    };
    let ops = [op(Kernel::Matmul, &p, [n.div_ceil(64), m.div_ceil(64), batch])];
    let size = c_off + batch * m * c_rs;
    let got = g.execute(&buf, &ops, size, &[(a_off, &a), (res_off, &res), (res2_off, &res2)], (c_off, batch * m * c_rs)).unwrap();
    let mut want = vec![0.0; got.len()];
    let mut keep = vec![false; got.len()];
    for z in 0..batch as usize {
        for i in 0..m as usize {
            for j in 0..n as usize {
                let dot: f32 = (0..k as usize).map(|t| a[z * (m * a_rs) as usize + i * a_rs as usize + t] * wt[j * k as usize + t]).sum();
                let v = gelu(dot * 0.5 + bias[j]) * gamma[j] + res[i * n as usize + j] + res2[i * n as usize + j];
                let at = z * (m * c_rs) as usize + i * c_rs as usize + j;
                (want[at], keep[at]) = (v, true);
            }
        }
    }
    let pick = |v: &[f32]| v.iter().zip(&keep).filter(|(_, k)| **k).map(|(x, _)| *x).collect::<Vec<_>>();
    close(&pick(&got), &pick(&want), "全连接 + 各种收尾");
    assert!(got.iter().zip(&keep).all(|(v, k)| *k || *v == 0.0), "行距之间的空隙没被写");
}

#[test]
fn convolutions_match_a_plain_loop() {
    let Some(g) = gpu() else { return };
    let (h, w_, c, o) = (9usize, 7usize, 3usize, 5usize);
    let wt = rand(o * c * 9, 7);
    let bias = rand(o, 8);
    let (buf, w) = weights(&g, &[("cv.weight", vec![o, c, 3, 3], wt.clone()), ("cv.bias", vec![o], bias.clone())]);
    let x = rand(h * w_ * c, 9);
    let res = rand(5 * 4 * o, 10);
    let mut b = Builder { w: &w, ops: Vec::new(), a: Alloc::default() };
    let xin = b.alloc(h as u32, w_ as u32, c as u32);
    let r = b.alloc(5, 4, o as u32);
    // 步长 2、补 1、先过 ReLU、加残差
    let y = b.conv(xin, "cv", 2, 1, true, None, Some(r), None).unwrap();
    assert_eq!((y.h, y.w, y.c), (5, 4, o as u32));
    // 输入现插放大到 13×11 再卷
    let z = b.conv(xin, "cv", 1, 1, false, Some((13, 11)), None, None).unwrap();
    let ops = std::mem::take(&mut b.ops);
    let size = b.a.top;
    let run = |out: Fm| g.execute(&buf, &ops, size, &[(xin.off, &x), (r.off, &res)], (out.off, out.len())).unwrap();
    let (mut want, ..) = conv_ref(&x, (h, w_, c), &wt, Some(&bias), (o, 3), 2, 1, true);
    want.iter_mut().zip(&res).for_each(|(v, r)| *v += r);
    close(&run(y), &want, "3×3 步长 2 补 1 + ReLU 输入 + 残差");
    let big = up_ref(&x, (h, w_, c), (13, 11));
    let (want, ..) = conv_ref(&big, (13, 11, c), &wt, Some(&bias), (o, 3), 1, 1, false);
    close(&run(z), &want, "现插放大后的卷积");
}

#[test]
fn transposed_conv_and_row_dot() {
    let Some(g) = gpu() else { return };
    let (h, w_, c, s) = (5usize, 6usize, 4usize, 2usize);
    // 转置卷积权重 [输入, 输出, s, s]，输出通道与输入相同
    let wt = rand(c * c * s * s, 11);
    let bias = rand(c, 12);
    let cw = rand(32 * c * 9, 13);
    let cb = rand(32, 14);
    let dot = rand(32, 15);
    let (buf, mut w) = weights(&g, &[("t.weight", vec![c, c, s, s], wt.clone()), ("t.bias", vec![c], bias.clone()), ("o.weight", vec![32, c, 3, 3], cw.clone()), ("o.bias", vec![32], cb.clone()), ("d", vec![1, 32, 1, 1], dot.clone())]);
    w.out_bias = 0.25;
    let x = rand(h * w_ * c, 16);
    let mut b = Builder { w: &w, ops: Vec::new(), a: Alloc::default() };
    let xin = b.alloc(h as u32, w_ as u32, c as u32);
    let (oh, ow) = ((h * s) as u32, (w_ * s) as u32);
    let t = b.alloc(oh, ow, c as u32);
    b.mm(
        Mm {
            m: (h * w_) as u32,
            n: (s * s * c) as u32,
            k: c as u32,
            flags: BIAS | C_SCATTER,
            a_off: xin.off,
            a_rs: c as u32,
            b_off: w.at("t.weight").unwrap(),
            b_sk: (s * s * c) as u32,
            b_sn: 1,
            bias_off: w.at("t.bias").unwrap(),
            c_off: t.off,
            ct_s: s as u32,
            ct_cout: c as u32,
            ct_iw: w_ as u32,
            alpha: 1.0,
            ..Default::default()
        },
        1,
    );
    // 3×3 卷积到 32 通道 + ReLU，再点乘成一个数 + ReLU（解码头最后两层的融合）
    let d = b.alloc(h as u32, w_ as u32, 1);
    b.mm(
        Mm {
            n: 32,
            k: 9 * c as u32,
            flags: A_CONV | BIAS | C_DOT,
            a_off: xin.off,
            cin: c as u32,
            ih: h as u32,
            iw: w_ as u32,
            ow: w_ as u32,
            kw: 3,
            stride: 1,
            pad: 1,
            b_off: w.at("o.weight").unwrap(),
            b_sk: 1,
            b_sn: 9 * c as u32,
            bias_off: w.at("o.bias").unwrap(),
            act: ACT_RELU,
            dot_off: w.at("d").unwrap(),
            dot_bias: w.out_bias,
            c_off: d.off,
            alpha: 1.0,
            m: (h * w_) as u32,
            ..Default::default()
        },
        1,
    );
    let size = b.a.top;
    let got = g.execute(&buf, &b.ops, size, &[(xin.off, &x)], (t.off, t.len())).unwrap();
    let mut want = vec![0.0; t.len() as usize];
    for y in 0..h {
        for xx in 0..w_ {
            for i in 0..s {
                for j in 0..s {
                    for co in 0..c {
                        let v: f32 = (0..c).map(|ci| x[(y * w_ + xx) * c + ci] * wt[((ci * c + co) * s + i) * s + j]).sum::<f32>() + bias[co];
                        want[((y * s + i) * w_ * s + xx * s + j) * c + co] = v;
                    }
                }
            }
        }
    }
    close(&got, &want, "转置卷积散开");
    let got = g.execute(&buf, &b.ops, size, &[(xin.off, &x)], (d.off, (h * w_) as u32)).unwrap();
    let (mid, ..) = conv_ref(&x, (h, w_, c), &cw, Some(&cb), (32, 3), 1, 1, false);
    let want: Vec<f32> = mid.chunks(32).map(|px| (px.iter().zip(&dot).map(|(v, d)| v.max(0.0) * d).sum::<f32>() + 0.25).max(0.0)).collect();
    close(&got, &want, "按行点乘的收尾");
}

#[test]
fn row_and_shape_kernels() {
    let Some(g) = gpu() else { return };
    let (rows, len) = (5u32, DIM);
    let lw = rand(len as usize, 17);
    let lb = rand(len as usize, 18);
    let cls = rand(len as usize, 19);
    let (buf, w) = weights(&g, &[("n.weight", vec![len as usize], lw.clone()), ("n.bias", vec![len as usize], lb.clone()), ("cls", vec![1, 1, len as usize], cls.clone())]);
    let x: Vec<f32> = rand((rows * len) as usize, 20).iter().map(|v| v * 3.0 + 1.0).collect();
    let mut b = Builder { w: &w, ops: Vec::new(), a: Alloc::default() };
    let (xi, ln, sm) = (b.a.get(rows * len), b.a.get(rows * len), b.a.get(rows * 777));
    b.layernorm(rows, xi, ln, "n").unwrap();
    b.rows(Kernel::Softmax, Rows { rows, len: 777, in_off: sm, in_rs: 777, ..Default::default() });
    let fm = Fm { off: b.a.get(3 * 4 * 6), h: 3, w: 4, c: 6 };
    let up = b.upsample(fm, 7, 10);
    let pos = b.a.get(3 * len);
    let tok = b.a.get(3 * len);
    let p = Shape { total: 3 * len, c: len, src: pos, dst: tok, cls: w.at("cls").unwrap(), ..Default::default() };
    b.ops.push(op(Kernel::Embed, &p, spread(p.total)));
    let s_in = rand((rows * 777) as usize, 21).iter().map(|v| v * 20.0).collect::<Vec<_>>();
    let f_in = rand(fm.len() as usize, 22);
    let pos_in = rand(3 * len as usize, 23);
    let tok_in = rand(3 * len as usize, 24);
    let size = b.a.top;
    let inputs = [(xi, &x[..]), (sm, &s_in[..]), (fm.off, &f_in[..]), (pos, &pos_in[..]), (tok, &tok_in[..])];
    let run = |off: u32, n: u32| g.execute(&buf, &b.ops, size, &inputs, (off, n)).unwrap();

    let (lw, lb) = (&lw, &lb);
    let want: Vec<f32> = x
        .chunks(len as usize)
        .flat_map(|r| {
            let mean = r.iter().map(|v| f64::from(*v)).sum::<f64>() / f64::from(len);
            let var = r.iter().map(|v| (f64::from(*v) - mean).powi(2)).sum::<f64>() / f64::from(len);
            let inv = 1.0 / (var + 1e-6).sqrt();
            r.iter().enumerate().map(move |(i, v)| ((f64::from(*v) - mean) * inv) as f32 * lw[i] + lb[i]).collect::<Vec<_>>()
        })
        .collect();
    close(&run(ln, rows * len), &want, "LayerNorm");
    let want: Vec<f32> = s_in
        .chunks(777)
        .flat_map(|r| {
            let m = r.iter().copied().fold(f32::MIN, f32::max);
            let e: Vec<f64> = r.iter().map(|v| f64::from(v - m).exp()).collect();
            let sum: f64 = e.iter().sum();
            e.into_iter().map(move |v| (v / sum) as f32).collect::<Vec<_>>()
        })
        .collect();
    close(&run(sm, rows * 777), &want, "softmax");
    close(&run(up.off, up.len()), &up_ref(&f_in, (3, 4, 6), (7, 10)), "双线性放大");
    let mut want = tok_in.clone();
    for (i, v) in want.iter_mut().enumerate() {
        *v = if i < len as usize { cls[i] + pos_in[i] } else { *v + pos_in[i] };
    }
    close(&run(tok, 3 * len), &want, "加位置编码");
}

/// 显卡报错（这里是工作组数超了上限）当这次失败，不 panic：在应用的进程里 panic 就是整个退出
#[test]
fn gpu_errors_fail_the_run_instead_of_panicking() {
    let Some(g) = gpu() else { return };
    let (buf, _) = weights(&g, &[("x", vec![1], vec![0.0])]);
    let p = Shape { total: 1, c: 1, ..Default::default() };
    let bad = [op(Kernel::Embed, &p, [70_000, 1, 1])];
    let e = g.execute(&buf, &bad, 64, &[], (0, 1)).unwrap_err();
    assert!(e.contains("显卡出错"), "{e}");
    let ok = [op(Kernel::Embed, &p, [1, 1, 1])];
    assert!(g.execute(&buf, &ok, 64, &[], (0, 1)).is_ok(), "出过错之后还能接着用");
    assert!(g.execute(&buf, &ok, u32::MAX, &[], (0, 1)).is_err(), "场地超过存储缓冲的上限");
}

#[test]
fn alloc_reuses_and_merges() {
    let mut a = Alloc::default();
    let x = a.get(100);
    let y = a.get(64);
    let z = a.get(10);
    assert_eq!((x, y, z), (0, 128, 192));
    a.put(y, 64);
    a.put(x, 100);
    assert_eq!(a.free, vec![(0, 192)], "相邻的合并");
    assert_eq!(a.get(150), 0, "合并后的放得下");
    a.put(z, 10);
    let big = a.get(500);
    assert_eq!(big, 192, "顶上空着的接着往上长");
    assert_eq!(a.top, 192 + 512);
}

#[test]
fn pos_table_keeps_the_trained_grid_and_interpolates_others() {
    let n = (GRID * GRID + 1) as usize * DIM as usize;
    let pos: Vec<f32> = (0..n).map(|i| (i % 7) as f32).collect();
    assert_eq!(pos_table(&pos, GRID, GRID), pos);
    // 每个通道都是常数的位置编码插值后还是那个常数（权重和为 1）
    let flat: Vec<f32> = (0..n).map(|i| (i % DIM as usize) as f32).collect();
    let t = pos_table(&flat, 20, 50);
    assert_eq!(t.len(), (20 * 50 + 1) * DIM as usize);
    assert!(t.iter().enumerate().all(|(i, v)| (v - (i % DIM as usize) as f32).abs() < 1e-3));
}
