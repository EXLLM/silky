# 第三方署名

Silky 本身按 Apache-2.0 发布（见 [LICENSE](LICENSE)）。下面是用到、改写或参考过的外部来源。

## 改写的代码与文字（要保留原许可声明）

### deepseek-harness（MIT）

本地 Agent 的提示词、工具说明和结果格式改写自 deepseek-harness 的 `packages/shell/tool-bash`、`packages/fs/tool-fs`、
`packages/fs/tool-fs-search` 和 `core/system-prompt`（见 `app/src/ai/agent/mod.rs`、`prompt.rs`）。

```
MIT License

Copyright (c) 2026 DeepSeek

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Live2D Cubism SDK

`crates/silky_rig/src/cubism.rs` 的 FFI 声明照 Cubism SDK for Native 的 `Live2DCubismCore.h`（Core 06.00）手写，
混合模式与绘制顺序的约定照 Cubism SDK Framework。Cubism Core 不随源码发布，构建时由用户自行下载并接受
Live2D Proprietary Software License（见 `crates/silky_rig/build.rs`）。

Live2D 及 Cubism 是 Live2D Inc. 的商标或注册商标。

## 随 Android 包分发的程序

本地 Agent 的 Linux 环境在 APK 里带着 proot 与它的 loader（`libproot.so`、`libproot-loader.so`），由
`scripts/proot.sh` 从固定版本的源码编译。它们是独立的可执行程序，与 Silky 不链接。对应源码：

- proot（termux 分支，GPL-2.0）：<https://github.com/termux/proot>，提交 `c0b2d098469a64a88c0a7e240b1a1dc252988cdb`
- talloc 2.5.0（LGPL-3.0）：<https://download.samba.org/pub/talloc/talloc-2.5.0.tar.gz>

## 不随源码发布、由用户自行取得的素材

- **Live2D 样例模型 Mao**：Live2D Inc. 的原创样例角色，按 Live2D Free Material License 发布，不能单独再分发。
  用户从 Live2D 官网或 <https://github.com/Live2D/CubismWebSamples> 取来，在设置里导入；程序（包括预编译的版本）不带它。
  开发和测试用的副本由 `scripts/fetch_live2d_samples.sh` 取到 `assets/live2d/`。
  条款：<https://www.live2d.com/eula/live2d-free-material-license-agreement_jp.html>
- **Depth Anything V2 Small 权重**（背景光影用的深度模型，Apache-2.0）：用户自行下载后在设置里导入，
  例如 Hugging Face 上的 `jeroenvlek/depth-anything-v2-safetensors`。网络结构按 Depth Anything V2 与 DINOv2
  （均为 Apache-2.0）用 WGSL 重写。Base、Large 两种权重是 CC-BY-NC，不能商用。

## 素材

- **Poly Haven**（CC0）：森林场景的地面、树干和林下植物贴图，明细见 `crates/silky_sky/assets/forest/README.md`。
- **森林**，参考图来源，https://pixabay.com/photos/sunbeams-sun-fog-heaven-sunrise-1555249，我觉得这个图片拍的很好看，谢谢！
## 依赖的库

Rust 依赖的许可由 `cargo deny check licenses` 检查（允许列表见 `deny.toml`）。其中 symphonia（经 rodio 引入）是
MPL-2.0，按原样使用，未作修改。

## 参考的论文与标准

以下只是按公开的论文或标准实现，没有复制代码，列在这里表示感谢。

**天空与大气**
- S. Hillaire, *A Scalable and Production Ready Sky and Atmosphere Rendering Technique*, 2020
- E. Bruneton, F. Neyret, *Precomputed Atmospheric Scattering*, 2008
- W. M. Cornette, J. G. Shanks, *Physically reasonable analytic expression for the single-scattering phase function*, 1992
- L. G. Henyey, J. L. Greenstein, *Diffuse radiation in the Galaxy*, 1941
- G. B. Airy, *On the intensity of light in the neighbourhood of a caustic*, 1838
- C. F. Bohren, D. R. Huffman, *Absorption and Scattering of Light by Small Particles*（BHMIE）, 1983
- C. Wyman, P.-P. Sloan, P. Shirley, *Simple Analytic Approximations to the CIE XYZ Color Matching Functions*, 2013
- CIE 标准光源 D65 光谱（CIE 15）

**着色**
- B. Walter et al., *Microfacet Models for Refraction through Rough Surfaces*（GGX）, 2007
- B. Karis, *Physically Based Shading on Mobile*, 2014
- J. Jimenez et al., *Practical Real-Time Strategies for Accurate Indirect Occlusion*（GTAO）, 2016
- S. R. Marschner et al., *Light Scattering from Human Hair Fibers*, 2003
- A. Kaplanyan, S. Hill, A. Patney, A. Lefohn, *Filtering Distributions of Normals for Shading Antialiasing*, 2016
- P. Beckmann, A. Spizzichino, *The Scattering of Electromagnetic Waves from Rough Surfaces*, 1963
- C. Schlick, *Fast Alternatives to Perlin's Bias and Gain Functions*, 1994
- T. Sobotka, AgX 色调映射
- B. Ottosson, *A perceptual color space for image processing*（OKLab）, 2020
- E. Catmull, R. Rom, *A Class of Local Interpolating Splines*, 1974
- K. Perlin, *An Image Synthesizer*, 1985；S. Worley, *A Cellular Texture Basis Function*, 1996
- ITU-R BT.601、BT.709、BT.2020

**流体**
- J. Stam, *Stable Fluids*, 1999

**网络**
- RFC 8305（Happy Eyeballs v2）、RFC 1928 / 1929（SOCKS5）、RFC 9110–9114、RFC 3986
