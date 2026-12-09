# Silky

[简体中文](README.md) | **English**

> **The silkiest AI chat client with the richest visual effects**  

If you like Silky, please give it a star—thank you!

---

## Visual Showcase (Animated Previews + 2K Videos)

> The tables below display lightweight animated WebP previews directly on GitHub; click the links underneath to view or download the 2K MP4s in [`film-out/`](film-out/).

### Character Lighting Comparison (Lit vs. Unlit)

With character lighting enabled, Silky dynamically relights the character using physical skylight, forest Tyndall dappled sunlight, screen-space self-shadowing, back-surface HG transmission, and dual-track white balance so the character blends naturally into the atmospheric background.

| Scene | Lit (Lighting Enabled) | Unlit (Lighting Disabled) |
| :--- | :--- | :--- |
| **Clear Sky** | ![Clear Sky - Lit](film-out/preview/mao-clear-lit-4k.webp)<br>[▶ 2K Video (mao-clear-lit-2k.mp4)](film-out/mao-clear-lit-2k.mp4) | ![Clear Sky - Unlit](film-out/preview/mao-clear-unlit-4k.webp)<br>[▶ 2K Video (mao-clear-unlit-2k.mp4)](film-out/mao-clear-unlit-2k.mp4) |
| **Forest** | ![Forest - Lit](film-out/preview/mao-forest-lit-4k.webp)<br>[▶ 2K Video (mao-forest-lit-2k.mp4)](film-out/mao-forest-lit-2k.mp4) | ![Forest - Unlit](film-out/preview/mao-forest-unlit-4k.webp)<br>[▶ 2K Video (mao-forest-unlit-2k.mp4)](film-out/mao-forest-unlit-2k.mp4) |
| **Sunset** | ![Sunset - Lit](film-out/preview/mao-sunset-lit-4k.webp)<br>[▶ 2K Video (mao-sunset-lit-2k.mp4)](film-out/mao-sunset-lit-2k.mp4) | ![Sunset - Unlit](film-out/preview/mao-sunset-unlit-4k.webp)<br>[▶ 2K Video (mao-sunset-unlit-2k.mp4)](film-out/mao-sunset-unlit-2k.mp4) |

### Optical Glass & UI Physics Demos

| Liquid Glass Lighting | Calcite Birefringent Glass Lighting | Visual Novel Clear-Sky Calcite Glass |
| :--- | :--- | :--- |
| ![Liquid Glass Lighting](film-out/preview/glass-material-light-liquid-4k.webp)<br>[▶ 2K Video](film-out/glass-material-light-liquid-2k.mp4) | ![Calcite Birefringent Glass Lighting](film-out/preview/glass-material-light-calcite-4k.webp)<br>[▶ 2K Video](film-out/glass-material-light-calcite-2k.mp4) | ![Visual Novel Clear-Sky Calcite Glass](film-out/preview/glass-vn-clear-calcite-4k.webp)<br>[▶ 2K Video](film-out/glass-vn-clear-calcite-2k.mp4) |

- **Streaming Reply**: [▶ stream-reply-2k.mp4](film-out/stream-reply-2k.mp4)
- **Droplet-Splitting Bubble Toolbar**: [▶ toolbar-drop-pull-collapse-2k.mp4](film-out/toolbar-drop-pull-collapse-2k.mp4)
- **Pull-to-Search Slingshot**: [▶ new-chat-pull-search-2k.mp4](film-out/new-chat-pull-search-2k.mp4)
- **Drawer Open & Close**: [▶ drawer-open-close-2k.mp4](film-out/drawer-open-close-2k.mp4)
- **Hover & Top-Bar Interactions**: [▶ hover-drawer-bars-2k.mp4](film-out/hover-drawer-bars-2k.mp4)
- **Choice, Toggle & Slider Physics**: [▶ choice-toggle-slider-2k.mp4](film-out/choice-toggle-slider-2k.mp4)
- **Input Newline & Caret**: [▶ input-newline-2k.mp4](film-out/input-newline-2k.mp4)
- **Idle Dark (Zero-Frame Sleep)**: [▶ idle-dark-2k.mp4](film-out/idle-dark-2k.mp4)

---

## Building & Running on Linux, Windows, and macOS

Requires a recent stable Rust toolchain (1.99 was used during development).

> Local Build (Linux, Windows, macOS, FreeBSD)  
(Pros: optimized for your own hardware; Cons: larger build artifacts and takes some time to compile)  
Measured `--release` build time on an i5-12600KF: 3 minutes.
```bash
git clone https://github.com/EXLLM/silky
cargo run --release
```
> Prebuilt Binaries (Pros: no compilation wait, no build artifacts; Cons: optimized for the author's hardware)

`cargo build` / `cargo run` at the workspace root only targets the desktop app (`app/`); other workspace members must be specified with `-p`.

- Linux: Building requires a C compiler, `pkg-config`, and ALSA development headers (for TTS audio output). Video backgrounds require `ffmpeg` / `ffprobe` on the system; system dark-mode tracking relies on `xdg-desktop-portal`.
- Android / iOS: See [mobile/README.md](mobile/README.md).

Settings are stored in `silky-ai-chat-3.1/settings.json` under the config directory, and conversation history is stored in `silky/conversations/` under the data directory (`~/.config` and `~/.local/share` on Linux). API keys are stored solely in your local settings file.

```bash
cargo test -p silky-chat       # Application itself
cargo test --workspace         # All workspace members (Android requires NDK; use --exclude silky-ai-chat-android to skip)
```

### Android Download

- **Prebuilt APK (`arm64-v8a`, Android 10 / API 29+)**: Download `silky-chat.apk` (`arm64-v8a`) from [GitHub Releases](https://github.com/EXLLM/silky/releases).
- **Local Packaging**: Requires Android SDK (`platforms;android-35`, `build-tools;35.0.0`), NDK, and JDK 17. Run:
  ```bash
  scripts/android.sh build --abi arm64 --release
  ```
  The output APK is placed at `target/android-apk/release-arm64-v8a/silky-chat.apk` (supports 16 KB page alignment and bundles `proot` for a local Agent Linux environment; set `ANDROID_KEYSTORE` for release signing).

### iOS Download

- **Prebuilt IPA (`arm64`, iOS 15.0+)**: Download `SilkyChat.ipa` (unsigned / ad-hoc signed package; can be self-signed and sideloaded using tools like AltStore, SideStore, or Sideloadly) from [GitHub Releases](https://github.com/EXLLM/silky/releases).
- **Local Packaging**: Must be run on **macOS** with Xcode installed:
  ```bash
  scripts/ios.sh ipa --release
  ```
  The output IPA is placed at `target/ios-app/SilkyChat.ipa` (set `IOS_SIGN_IDENTITY` and `IOS_PROVISIONING_PROFILE` for device signing).

---

## Tech Stack

| Domain | Core Implementation | Technical Highlights |
| :--- | :--- | :--- |
| **Frontend Runtime** | `silky_flat` (custom flat-table UI framework, Rust + wgpu) | **Single-World & Unified Flat-Table Architecture**: The entire app is a plain Rust root struct `World` (`ChatRoot`) with no signal trees or subscription tables; events/inboxes mutate fields directly via `&mut World`, side effects go through `Fx`, and any mutation increments the `EPOCH` generation; windowing/input/layout/renderer are all unified into `silky_flat`; **64-byte** preorder `Row` nodes, read-only pure-function views, and `Copy` event closures stored by value in tables with zero boxing; changes only rewrite affected flat tables and diff byte-by-byte (~`0.15 µs/row`), while cross-frame `Slots` and a Fenwick tree `ListMem` retain layout/glyphs/animations; 8-submodule incremental engine (`write → solve → settle → paint → nodes`) + pure-animation `tick`; **32-byte primitive `FlatInst` + three `Rgba32Float` data textures + group transform `FlatClip::pose`** (scrolling/paging only updates 1 group-table entry with zero primitive re-emission) + `Table::patch` incremental upload and **pixel-level damage repainting**; full platform backends for winit / Android JNI / iOS / Headless |
| **Rendering Pipeline** | wgpu + WGSL | `Rgba16Float` HDR, **dual-triangle sharpened downsampling**, **closed-form rounded-rectangle coverage integral (`atan2`)**, **anti-aliased deduplication across all clip regions**, **anti-pixel-jitter system** (`round_edge` unified floor across zero crossings, `sample_phased` 4-phase continuous interpolation, `sample_moving` 4×4 Catmull-Rom resampling) |
| **Custom Drawing** | `CustomDraw` 3-stage pipeline | `prepare` / `backdrop` / `draw`, **10-phase CPU profiling + 4-stage GPU encoder profiling + 1024 named-segment in-pass timestamps (zero pipeline stall)**, **device warmup thread, zero-allocation frame scheduling** |
| **Shader Runtime** | `silky_shader` | `wgsl!()` macro, **`Hot<T>` hot-reloading**, automatic dependency-graph capture, dual error-domain capture |
| **Glyph Rasterization** | Custom polynomial quadrature (`glyph_raster.rs`) | **Green's theorem winding-number quadrature**, **analytical antiderivative integration (no polyline tessellation)**, **`union_coverage` exact Boolean union for overlapping/self-intersecting contours**, **Illinois superlinear root-finding**, **1/65536 px subpixel snapping**, **stepless `1/64 px` per-frame exact rasterization (`fine_glyph`)** |
| **Long-List Virtualization** | `HeightIndex` + `Seg` 3-state stream | **Why $O(\log n)$ viewport binary search instead of $O(1)$**: AI chat is a **dynamically variable-height list** (streaming growth / code-block wrapping / card collapsing), where the information-theoretic lower bound for range lookup is $O(\log n)$; forcing $O(1)$ reads via bucketing or spatial grids triggers an $O(n)$ cascading rebuild of all subsequent buckets on any height change (write amplification); monotonic `f64`-precision prefix sums `top` paired with `dirty_from` tail-write reflow achieve **0.13 µs** binary search across 499 complex messages and amortized $O(1)$ tail streaming appends; **character-density line-wrap estimation** (preventing first-frame stalls) + `MEASURE_BASE` byte-budget amortization, **Schmitt dual-threshold hysteresis** (eliminating churning), **`rescale` & intra-message proportional-anchor zero-drift compensation**, **`absorb` dual-threshold / negative-placeholder `Seg::Skip` collapsing**, **$O(1)$ round-robin GC** |
| **Spring Dynamics (3rd/2nd-order ODE analytical solutions + Bézier continuation)** | `silky_flat::spring` / `segment.rs` / `ease.rs` / `sway.rs` | **2nd-order 3-phase-space closed-form solution**: $x(t)=x_t+d·C(t)+(v+ζωd)·S(t)$, `exp_m1(-2st)` to avoid catastrophic cancellation, 3-branch $C^\infty$ continuity<br>**3rd-order critically damped ODE closed-form solution (`Damping::Smooth`, partially enabled by default)**: $(D+ω)^3x=0$, $x=(A+Bt+Ct^2)e^{-ωt}$, `SMOOTH_RATIO=1.245` to match settling time, eliminating acceleration-jump stutter during continuous retargeting / streaming growth (120Hz stutter reduced from 0.67 to 0.24 px, well within frame-jitter noise); direct dragging / bottom-pinning / entrances still use 2nd-order to avoid startup lag; no 4th/5th-order (gains fall below noise while lag increases sharply)<br>**Quartic Bézier mid-flight retargeting (partially enabled)**: normal starts still use standard cubic Bézier; only mid-flight retargeting (`Track::carried`) elevates $y(u)$ to quartic to carry half of the current acceleration (`ACCEL_CARRY=0.5`), eliminating the "nudge" stutter; no quintic to avoid further extending overshoot<br>**Monotonic quintic Bézier landing (`Spring::landing`)**: seamlessly joins position, velocity, and acceleration ($C^2$ continuous) for critically damped / overdamped / 3rd-order springs, reaching zero cleanly in finite time<br>**Unified-timeline evaluation (`ease::secs`)**: supports $O(1)$ seeking to any timestamp, bit-exact idempotence, 52+ decoupled springs, piecewise phase-space relays, and `stall` adaptive stall defense |
| **Liquid Glass & Optical Glass (Optics / Physics)** | Continuous height field + solid raytraced baking (`glass.rs`, `optic.rs`, `glass_optics.rs`) | **Liquid Glass**: height-field differential geometry ($C^2$ smooth union / analytical Hessian), anisotropic refraction footprint, Cauchy 65-band continuous spectral dispersion, 1D flux-folding caustics (energy conservation <0.5%), Lekner-Dorf wetting base, phase-transition `presence` against double-imaging, `clarity` 10-point Poisson glare suppression<br>**Optical Glass**: true 3D solid (vertical sidewalls + chamfered cap + 1px air gap), $s/p$-polarized Fresnel and TIR folding; unified 3-source lighting (24°/4° key light + 66°/15° softbox + 4-ring dome); compute-shader EWA-kernel fixed-point baking of fine/coarse lightmaps (24-entry LRU); bottom diffuse $1/(1-\rho R)$ passing the **white-furnace test**; linear-light `Rgba16Float` luminance Mip pyramid + hardware `dpdxFine` covariance anisotropic footprint (16×); CPU closed-form cross-validation (Stokes slab / prism deviation angle) |
| **Polarized Light** | Covector Mueller matrices + spectral Fourier LUT + Airy stress field + Berry neutral points (`polar.wgsl`, `polar_optics.rs`, `optic_common.wgsl`, `atmosphere.wgsl`, `luts.wgsl`) | **Covector backward Mueller matrices**: index-free `Chain` preventing local-memory spilling; trig-free TIR phase shift (complex squared ratio $r_s^2, r_p^2$ for $\cos\delta,\sin\delta$) and double-angle trig-free `reframe`; HN38-like dichroic film spectral equivalent $k_1/k_2$ (with out-of-gamut negative green clamping preserving orthogonal blue-violet light leak) and long-path decoherence `scramble`<br>**Continuous spectral integration & carrier-stripped LUT**: CIE D65 + logistic tri-primary spectral matrix inversion for identity reconstruction (error $<10^{-9}$); `Fourier` (6144 cells) / `Rotation` (3600 cells) stripping high-frequency carrier $e^{-ix\kappa_0}$ to store slowly varying envelopes (error $<2\times 10^{-4}$), naturally reproducing Michel-Lévy interference colors<br>**Three physical media (`Crystal`)**: **Stressed Glass** (analytical Hessian $\mathbf{H}_\varphi$ of free-boundary Airy stress function yielding edge compressive stress layers and $C^2$ tempered grids, oblique secondary principal stress difference projection, press-induced $\ln(r^2+a^2)$ concentric interference rings and black cross), **Calcite** ($n_o=1.6584, n_e=1.4864, V_d=48.7$, 2-iteration $e$-ray wave normal and Poynting vector `walk_off`, double-image superposition), **Quartz** ($n_o=1.5443, V_d=69.8$, Drude optical-activity dispersion and oblique attenuation of the gyration tensor)<br>**Atmospheric & Water Polarization**: `skyview_t.a` strips the angle factor to isolate Rayleigh polarization fraction, Berry 4-neutral-point stereographic complex-polynomial conformal mapping solves polarization direction; exact $r_s/r_p$ Mueller matrix water reflection, glint $s$-polarization, and HDR tone-mapping secant `slope` compensation; CPU Jones-vector reference cross-checked against 400 random GPU light paths |
| **Dual-Fluid Solvers (Fluid Mechanics)** | `silky_fluid` (Surface + Ink) | **Surface (Dispersive Shallow Water SWE)**: isotropic 9-point Laplacian, $\kappa=\frac{1-c^2\Delta t^2}{12}$ simultaneously cancels $k^4/12$ spatial and $c^2\Delta t^2/12$ temporal truncation errors, dispersion relation matched to $k^4$ order, 2.6% spatial error / 0.2% anisotropy<br>**Dual-layer nested domains**: bottom pass-through / top trapped reflection (`trap` impedance ratio), dynamic water transport preventing tearing<br>**Adaptive damping & stability**: analytical exponential decay tracking $E(t)$, `REST_SLOPE=0.002` zero idle load, symplectic Euler $\omega\Delta t\le 2$ with substeps $\le 6$<br>**Inverse-cubic damping for narrow slots**: $\Delta\gamma\propto r^{-3}$, settling standing waves in a 44 px row within 40 ms<br>**Riemann-invariant transmitting/trapping boundaries**: $J_{\text{out}}=\frac{c\cdot h+u_n}{2}$, bottom pass-through / top reflective bounce, multi-layer boundary continuity<br>**Active-rect culling**: simulates only disturbed regions for massive GPU savings<br>**Ink (Incompressible Navier-Stokes)**: MAC staggered grid naturally avoiding checkerboard pressure oscillations<br>**Semi-Lagrangian RK2 advection**: midpoint backtracking for 2nd-order accuracy and nonlinear self-advection<br>**Chebyshev-accelerated Jacobi pressure projection**: 24 iterations (enforced even), optimal polynomial residual decay 2.5–4× faster, zero-mean source subtraction preserving Neumann solvability<br>**MacCormack + monotonic cubic Hermite**: predictor-corrector, overshoot-free, sharper than bilinear<br>**Open-boundary Dirichlet zero pressure**: $p=0$ at both ends, closed loop → directional overflow, smooth ink spreading<br>**Decoupled source gain**: independent control over injected mass and initial jet velocity<br>**Cubic B-spline upsampling**: tensor product, precomputed 4×4 weight table, bicubic reconstruction in 4 texture fetches<br> |
| **Atmospheric Optics, Volumetric Lighting & Character Optics** | `silky_sky` (`sky.rs`, `ice.rs`, `drops.rs`, `corona.rs`, `refraction.rs`, `optics.wgsl`, `actor.rs`, `delight.rs`) | **Physical Atmosphere & Volumetric Light**: Hillaire 2020 + Bruneton 3-table LUT, dual-lobe HG Mie scattering, 3-cascade forest shadows + 48-layer penumbra volumetric god rays, $64^3$ 5-octave FBM wind-advected reprojected volumetric clouds, true aurora emission spectra (557.7 / 630.0 / 391.4 nm), 24×12 all-sky probe, AgX tone mapping<br>**True Ice-Crystal Monte Carlo + Unified Optical LUT**: 5 hexagonal-prism ice-crystal populations traced in the background with **24 million rays** into a `720×360×11` layer table (22°/46° halos, upper/lower tangent & circumscribed halos, Parry arc, sundogs/parhelic circle, **120° parhelia**, **column upper/lower lateral arcs**, circumzenithal/circumhorizontal arcs, sun pillars); `2304×34` unified optical LUT `drops_t` combining rainbows (Airy + geometric optics), coronae/cloud iridescence (Fraunhofer Airy disk + geometric optics, both cross-validated against **exact Lorenz–Mie theory**), and spherical-shell atmospheric refraction (Edlén dispersion, **horizon green flash**, sunset flattening, **inferior mirage**, and `shimmer` heat haze); crepuscular/anticrepuscular rays, Earth's shadow & Belt of Venus, 82 km noctilucent clouds; **Berry 4-neutral-point sky polarization** and water/rainbow polarization<br>**Character Optics**: silhouette `R32Float` multigrid V(1,1) Poisson inflation ($\kappa=32$ anti-aliased boundary) / 2D Rig mesh independently baked and layered; cel-shading de-lighting stripping artist-painted shadows; HSV skin-material recognition; physical skylight / forest dappled light / screen-space self-shadowing and back-side HG transmission, dielectric GGX + sheen + light wrap, planar orthogonal metering, and dual-track white balance |
| **Local Agent (Dual-Track Tool Calling & Safety Review)** | `app/src/ai/agent/` + `native.rs` + `subagent.rs` + `review.rs` | **13 Local Tools**: `bash`/`powershell`, `read` (supports reading images into `IMAGE_MARK`), `write`, `edit`, `glob`, `grep`, `fetch`, `web_search`, `job` (background commands, ≤8 concurrent / 256 MB cap / proactive wakeup on completion), `task` (subagents ≤40 steps / ≤8 calls per step / auto-summary report), `todo` (≤30 items), `ask` (interactive 2–8 option table)<br>**Dual-Track Calling**: seamless interconversion between native Function Calling (OpenAI / Claude / Gemini / DeepSeek / Kimi / Zhipu / Qwen / Mistral / OpenRouter, passing through thinking signatures) and plain-text tags `<agent_start>…<agent_end>`, preserving continuity even when switching models mid-session<br>**Safety & Isolation**: dedicated thread per call, Esc / switching conversations / new message immediately force-kills the child process tree; 3-tier approval (ask every time / **AI Safety Review** judging allow/deny/ask solely from the user's original prompt to block prompt injection from web pages/files / auto-execute) |
| **Stepless Zoom** | `PageZoom` + `GlyphZoom` + `Snap::handoff` (`zoom.rs`, `geometry.rs`, `atlas.rs`) | **`0.5x–3.0x` global logical-reflow zoom**: zoom is folded into device pixel ratio, driven in log space by a critically damped spring (`OMEGA=26.0`) or two-finger pinch-to-zoom; **CPU atlas ladder / exact dual modes** (`Balanced` 4 steps/octave, `Aggressive` 24 steps/octave multithreaded rasterization, both settling at `0.5 ms/frame` with zero snap; `Exact`/`Fine` `1/64 px` real-time rasterization with `1.000` sharpness, auto-downgrading if 2 consecutive frames exceed `1.5×` budget); **`Snap::handoff` grid handoff** (placement by $p$, length by $q=pt/s$ linear handoff + `ahead` prediction, zero jitter and no seam cracks); **narrowest-width pre-wrapping to prevent line-jump** and `600 ms` focus anchoring |
| **Interaction & Physics Animation** | `msg_actions.rs`, `render/goo.rs`, `pull.rs`, `bar_drag.rs`, `knob.rs`, `kit.rs`, `swipe.rs` | **Droplet-splitting bubble toolbar**: pulling down a message bubble swells it (`swell`), splits a bottom droplet via cubic-polynomial smooth union (`Goo::new`), flows outward laterally after neck snap (`spread`) with **3rd-order critically damped color transition** (`TINT_OMEGA`), reverses into a bubble-swallowing pulse (`SWALLOW`), and sweeps a tape-measure collapse glow on button press (`PRESS_HOLD`); **Pull-up/down slingshot search**: long-press charge-and-bounce, direct pull-up ceiling squash (`SQUASH`) to expand search, and pull-down rubber-band (`DOWN_REACH=60px`) slingshot launch; **Top-bar flinging**: orthogonal velocity decoupling + cubic lateral braking + GPU ink fusion; **Slider & switch physics**: out-of-bounds rubber-banding, high-speed end-stop impulse injection, asymmetric `Rebound` wall bounce and edge squash (`KNOB_SQUASH`) |
| **Network Transport** | `silky-ai-hd` (HTTP/1.1/2/3 & UDS) | **Typing `prewarm` + `MuxPool` connection pool (H3 120s / H2·H1 50s keepalive, zero handshake wait) + `cached_tls_config` 1-RTT session-ticket resumption (0-RTT explicitly disabled to prevent `POST` replay)**, **Unix Domain Sockets UDS (`unix:` / `http+unix://` local direct HTTP/1.1)**, **lock-free SPSC + Dekker cross-thread sync**, **zero-copy SSE (`Cow` borrowing)** |

---

## Supported Platforms

| Platform | Status |
| :--- | :--- |
| Linux | Supported |
| Windows | Supported |
| macOS | Supported |
| Android | Supported |
| iOS | Supported |

## Author Contact
Author's email: yuehanexllm@gmail.com

## Group Chats
Discord:  
https://discord.gg/NUrHZzNwd
<br>
<br>
QQ:  
Chat Group: 1090128832  
Tech Group: 786389943
---

## Note: This project does not accept PRs

## Architecture FAQ
- [1. Why Closed-Form Springs Instead of RK4?](#1-why-closed-form-springs-instead-of-rk4)
- [2. Why Use $O(\log n)$ Viewport Binary Search Instead of $O(1)$ for Long-List Virtualization?](#2-why-use-olog-n-viewport-binary-search-instead-of-o1-for-long-list-virtualization)
- [3. Why Not Compute Springs Directly in the GPU Vertex Shader?](#3-why-not-compute-springs-directly-in-the-gpu-vertex-shader)
- [4. Why Does First-Frame Bottom-Pinning (`pin_bottom`) in Long Conversations Bypass the Spring?](#4-why-does-first-frame-bottom-pinning-pin_bottom-in-long-conversations-bypass-the-spring)
- [5. Why Use a Piecewise Relay of "Strong Overdamped Overshoot + Critically Damped Return" for List Overscroll?](#5-why-use-a-piecewise-relay-of-strong-overdamped-overshoot--critically-damped-return-for-list-overscroll)
- [6. Why Use a Cubic Polynomial Instead of a Spring for Normal/Lateral Deceleration in Top-Bar Flinging?](#6-why-use-a-cubic-polynomial-instead-of-a-spring-for-normallateral-deceleration-in-top-bar-flinging)
- [7. Why Add 3rd-Order Springs and Quartic (Plus Partial Quintic) Bézier Curves? Why Only Use Them Partially and Not Higher Orders?](#7-why-add-3rd-order-springs-and-quartic-plus-partial-quintic-bézier-curves-why-only-use-them-partially-and-not-higher-orders)
- [8. Why Use a CPU Glyph Atlas with Ladder/Exact Scaling Instead of GPU Vector Outlines?](#8-why-use-a-cpu-glyph-atlas-with-ladderexact-scaling-instead-of-gpu-vector-outlines)

---

### 1. Why Closed-Form Springs Instead of RK4?

- **Better stability at no extra performance cost**: A single closed-form evaluation takes only 3.2–9.8 ns, on par with RK4 (3.3 ns). Under typical UI interaction parameters, a single stutter frame step ($\Delta t_{\max} = 1/15\text{s} \approx 66.7\text{ms}$) or high-frequency stiff parameters (cursor $\omega = 38$, rebound ceiling $\omega = 90$) causes semi-implicit Euler and RK4 to destabilize severely or diverge completely (RK4 error can reach 25–334 px or even $\infty$ blowup). By contrast, the closed-form analytical solution is unconditionally stable mathematically, with error consistently on the order of $10^{-5}\text{px}$.
- **Irreplaceable analytical splitting at key event instants**: Edge collisions, rebound peak time (`peak_time`), and quintic landing entry points (`Spring::landing`) can all be solved analytically within the frame via closed-form equations and split cleanly on the timeline, with a strict analytical upper bound on overshoot; numerical integrators can only sample per frame or perform intra-step interpolation.
- **Exact settling timestamp (zero-frame CPU sleep)**: At segment-split time, the exact settling time `Spring::settle` is computed via analytical extrema and safeguarded Newton's method; once animations settle, the render loop stops immediately and enters zero-frame CPU sleep.
All interactive springs are evaluated uniformly in [`silky_flat::segment`](crates/silky_flat/src/segment.rs) against the process-wide timeline `ease::secs`. Dynamic targets use `Spring::track` (segment splitting + constant-velocity target within the step), supporting $O(1)$ seeking to any timestamp while eliminating frame-to-frame lag on moving targets.
- *(For detailed comparison data and 7 benchmark suites, see [ARCHITECTURE_EN.md](ARCHITECTURE_EN.md) — "Why Closed-Form Springs Instead of RK4?")*

---

### 2. Why Use $O(\log n)$ Viewport Binary Search Instead of $O(1)$ for Long-List Virtualization?

- **Information-theoretic lower bound for variable-height lists**: Fixed-height lists can achieve $O(1)$ addressing via simple scalar division $\lfloor y / h_{\text{item}} \rfloor$. However, messages in an AI chat UI form a **fully dynamic, unpredictable variable-height list** (multi-level Markdown headings, wrapped long prose, fenced code blocks, thinking-chain panels, dynamic loading, etc.). Mathematically, for a sequence with mutable heights supporting dynamic insertion and modification, the theoretical lower bound for range lookup is $O(\log n)$.
- **Avoiding severe write amplification from bucket/grid indices**: If one builds a spatial hash grid or fixed-height bucket index to force $O(1)$ reads, whenever any historical message changes height (e.g., streaming token output, expanding/collapsing code blocks, async image loading), all subsequent buckets or the global grid must be rebuilt in cascade, incurring up to $O(n)$ reflow overhead and frequent memory reallocations.
- **Optimal engineering trade-off between reads and writes**: Silky uses a **strictly monotonically increasing materialized prefix-sum array** (`top[i]`):
  - **Read path**: Given the viewport's continuous vertical interval $[y_{\text{lo}}, y_{\text{hi}}]$, two binary searches determine the rendered slice $[a, b)$, strictly bounded by $O(\log n)$. In benchmarks on 499 real, complex Markdown messages, binary search plus schedule-stream generation took only **0.13 µs** ($1.3 \times 10^{-4}\text{ms}$)—completing in sub-microsecond time;
  - **Write path**: `HeightIndex` pairs with `dirty_from` incremental tail reflow, recomputing only the affected suffix $[d, n)$. Tail appends and streaming updates on large conversations have amortized $O(1)$ cost and zero memory allocation;
  - **Lookup path**: Mapping a message index to its vertical absolute coordinate is a direct materialized-array lookup, naturally $O(1)$.
- *(For detailed design mechanisms, see [ARCHITECTURE_EN.md](ARCHITECTURE_EN.md) — "Long-Conversation Virtualization & $O(\log n)$ Indexing / Memory Reclamation")*

---

### 3. Why Not Compute Springs Directly in the GPU Vertex Shader?

- **Avoiding redundant computation (dozens of layers vs. tens of thousands of vertices)**: A complex page of text or UI panels often contains tens of thousands of vertices. Solving springs per vertex in the vertex shader would run expensive transcendental functions ($\exp, \sin, \cos$) for every vertex on every frame. Silky groups co-moving content into layers, evaluates each layer once per frame as a scalar on the CPU (dozens of layers take only a few microseconds), writes the transform matrices into a uniform buffer for the GPU, and leaves the vertex shader with only cheap additions.
- **Guaranteeing exact hit testing**: User click detection and text selection must run on the CPU. If springs were computed on the GPU, the CPU would not know the instantaneous position, and reading back VRAM would cause fatal pipeline stalls. Unified CPU evaluation guarantees that the hit-test position strictly equals the rendered visual position.
- **Nested soft clipping and subpixel glyph rendering**: Soft clip bands under multi-layer nested animations must distinguish between co-moving intra-layer clips and fixed outer clips; glyph rasterization requires strict 1/4-subpixel alignment, and shifting vertices directly would break grid sharpness and cause contour-edge jitter.
- **Curve-shape generality**: Layered `Motion` accepts any `Fn(f64) -> Pose` closure, seamlessly reusing the same pipeline for 2nd-order springs, cubic Béziers, staggered delayed braking, and shimmer sweeps.
- *(For the detailed trade-off table, see [ARCHITECTURE_EN.md](ARCHITECTURE_EN.md) — "Why Not Compute Springs in GPU Vertex Shaders?")*

---

### 4. Why Does First-Frame Bottom-Pinning (`pin_bottom`) in Long Conversations Bypass the Spring?

- When opening a long conversation, off-screen unshown messages use on-demand measurement and polynomial line-wrap heuristics, so their true heights are still being measured and corrected before entering the viewport.
- If a spring were used to animate scrolling to the bottom at that moment, as off-screen historical messages get height-corrected, the scroll ceiling would slightly expand or contract; the spring would continuously "chase a moving target," causing unnatural secondary viewport jitter and pointless layout/repaint cycles.
- `pin_bottom` snaps the current position and internal spring state directly (`pos = max_raw; max_s.snap(max_raw)`), clamps the elastic margin to 0, skips unnecessary external shaping, and dedicates compute straight to presenting the first screen.

---

### 5. Why Use a Piecewise Relay of "Strong Overdamped Overshoot + Critically Damped Return" for List Overscroll?

- **A single damping ratio cannot balance energy absorption and return**: When a user flings at high speed (thousands of px/s) into the boundary, critical damping produces a harsh "wall-hit" jolt, while underdamping causes dizzying repeated oscillations at the edge.
- **Overshoot phase plunges into mud**: The overshoot phase uses strong overdamping ($\omega = 4.941, \zeta = 2.830$) with characteristic roots $-0.90$ and $-27.1$. Velocity decays purely viscously and exponentially with $\tau \approx 37\text{ms}$, smoothly absorbing high-speed kinetic energy as if plunging into mud; peak time $t^* \approx 0.13\text{s}$ is decoupled from initial velocity.
- **Return phase pulls back smoothly in screen space**: At the peak, it seamlessly switches to critical damping ($\omega = 11.0, \zeta = 1.0$). The key is **solving in screen-space visual coordinates rather than logical coordinates**: because deep-overscroll rubber-banding has a very high compression ratio, solving in logical space would move less than half a pixel on screen early in the rebound, creating a "stuck at the extremum for tens of milliseconds" feel; solving in screen space yields a steady, natural, comfortable rebound.

---

### 6. Why Use a Cubic Polynomial Instead of a Spring for Normal/Lateral Deceleration in Top-Bar Flinging?

- When a top-bar control is long-pressed to float and flung on release, the release velocity is decomposed into a longitudinal component $v_\parallel$ toward the target and a normal/lateral component $\mathbf{v}_\perp$.
- Using a spring to absorb lateral velocity pulls the control back toward the target line, but inertia causes it to oscillate back and forth across the line—producing an ugly "snake-like" path and an infinite exponential tail.
- Silky introduces a closed-form cubic-polynomial lateral decay equation: $l(t) = v_\perp \cdot t (1 - t/T)^2$ ($T \le 0.3\text{s}$), guaranteeing that both lateral displacement and lateral velocity reach zero cleanly and simultaneously within finite time $T$ ($C^1$ velocity-continuous), preserving the crisp physical fling feel at release while ensuring accurate target arrival.

---

### 7. Why Add 3rd-Order Springs and Quartic (Plus Partial Quintic) Bézier Curves? Why Only Use Them Partially and Not Higher Orders?

- **3rd-order ODE springs (used only for partial scenarios where the target changes mid-flight without direct hand dragging)**:
  - **Why add 3rd-order**: When a 2nd-order spring's target jumps, acceleration jumps instantaneously by $\omega^2 \cdot \Delta$, causing a "stepped/jerky" feel during continuous wheel scrolling or line-by-line streaming box growth. Silky adds the closed-form analytical solution `respond3` for the 3rd-order critically damped ODE $(D + \omega)^3 x = 0$ ($x = (A + Bt + Ct^2)e^{-\omega t}$), matching the 2nd-order settling time via `SMOOTH_RATIO = 1.245` so displacement, velocity, and acceleration are all continuous on retargeting (only jerk jumps). In streaming-growth simulations (24 px growth every 60–120 ms, 253 ms settle), the peak per-frame 3rd-order displacement difference drops from `2.23 px` to `1.21 px` at 60 Hz and from `0.67 px` to `0.24 px` at 120 Hz—already down into the $\pm 0.5\text{ms}$ frame-timing jitter noise floor (~`0.25 px`).
  - **Why only partial use**: Starting from rest, a 3rd-order spring ramps acceleration from 0, taking 7–19 ms longer to get moving (time to 5% rises from `13.6 ms` to `24.8 ms`), and tracking lag for a constant-velocity target increases from $2v/\omega$ to $3v/\omega$. Thus it is **only** used for rebound returns, mid-scroll wheel notches, message/thinking/source-card/input-box growth, cursor sliding, and editor cursor-follow scrolling; **direct hand-tracked interactions (swipe, drag), bottom-pinning, entrances, collapsing, and fades remain 2nd-order** to avoid perceptible lag under the finger.
  - **Why not 4th- or 5th-order springs**: Under the same simulation, 4th-order takes `34.6 ms` and 5th-order takes `43.2 ms` to reach 5% (each higher order adds ~10 ms startup lag and ~10 ms constant-velocity tracking lag), while stutter at 120 Hz only drops from `0.24 px` to `0.14 px` (already below ~`0.2 px` frame-jitter noise and indistinguishable to the eye), and at 60 Hz only from `1.21 px` to `0.89 px` (26% less). Moving from 2nd to 3rd halves stutter and pushes it into the noise floor; going higher brings only lag penalties.
- **Quartic Bézier curves (used only for partial mid-flight retargeting transitions)**:
  - **Why add quartic and only use it partially**: Normal starts from rest and uninterrupted transitions still use standard CSS **cubic Bézier curves** (bit-identical to the original transitions); gesture fling releases (`Track::launch`) also keep cubic because only velocity is known while hand acceleration is noise. **Only on mid-flight retargeting (`Track::carried` / `retarget` / `redirect`)** is $y(u)$ elevated to a **quartic Bézier** ($x(u)$ stays cubic, sharing the same `param` root-solve). If retargeting only matches velocity without acceleration, closing a half-open drawer causes acceleration to jump instantly from ~`-23` to `-370` full-range/s², creating a "push" jolt; the extra control point in the quartic curve carries half of the current acceleration (`ACCEL_CARRY = 0.5`), halving the jump and lowering overall peak acceleration.
  - **Why not quintic for mid-flight retargeting**: Adding another control point would make initial jerk continuous too, but would further extend inertia-driven travel past the turning point—carrying half the acceleration already increases extra travel by ~40%, and carrying jerk stacks on top of that; moreover, at 120 Hz the remaining stutter after carrying acceleration is already within $\pm 0.5\text{ms}$ frame-timing jitter noise, yielding no visual benefit.
- **Quintic Bézier curves (used only for spring landing `Spring::landing`)**:
  - In [`segment.rs`](crates/silky_flat/src/segment.rs), when a critically damped / overdamped / 3rd-order spring enters its landing distance (`land`), it switches to a **monotonic quintic Bézier landing curve** whose last three control points are all 0 ($p_0 = d, p_1 = d + \frac{Tv}{5}, p_2 = d + \frac{2Tv}{5} + \frac{T^2 a}{20}, p_3 = p_4 = p_5 = 0$). Its derivative points toward the target across the entire interval without overshoot while keeping **position, velocity, and acceleration $C^2$ continuous**, settling cleanly to `(target, 0, 0)` within finite time $T \le 4/\omega$ and eliminating the long exponential tail of critical/overdamping.

---

### 8. Why Use a CPU Glyph Atlas with Ladder/Exact Scaling Instead of GPU Vector Outlines?

In stepless zoom and high-magnification scenarios, [`atlas.rs`](crates/silky_flat/src/atlas.rs) pairs a CPU pre-rasterized glyph atlas with [`GlyphZoom::Ladder`](crates/silky_flat/src/text.rs#L46) / [`GlyphZoom::Fine`](crates/silky_flat/src/text.rs#L50), instead of evaluating vector-outline coverage per pixel in the shader. The core trade-offs are:

- **Placing compute where it belongs (avoiding tens of millions of per-frame curve evaluations on mobile)**:
  - In a CPU atlas, each glyph is rasterized once (`28–65 µs/glyph` at `56` device pixels including 4 vertical phases in desktop release), after which every pixel on every frame needs only a single texture fetch;
  - With GPU vector outlines, every pixel on every frame must evaluate all curves crossing its scanline band (dozens to a hundred segments per CJK character, and CFF cubics must first be split into quadratics). On a phone screen with ~`400` `56`-device-pixel CJK glyphs, over a million pixels, and 20–30 curves per pixel, that means **tens of millions of evaluations per frame**—and during scrolling the entire screen redraws every frame so `damage.rs` partial repainting cannot help, burning mobile fill-rate and battery. Reference benchmarks (RTX 2060): full-screen static text `0.39 ms`, rising to `1.26 ms` during outline scaling (8.6k English glyphs); on a 2× display with CJK text, `0.29 ms → 1.35 ms`.
- **Zero-snap settling and image quality**:
  - Static glyphs use `glyph_raster.rs`'s `f64` degree-6 polynomial Green's-theorem exact area integration (error far below `1/255`), perform Boolean union (`union_coverage`) on overlapping strokes first, and apply `skrifa` hinting plus CJK `even_rows` regularization; an `f32` shader cannot match this precision or hinting.
  - Using a different coverage formula in the shader during motion causes stroke weight and shape to pop when switching back to the atlas at rest; `Ladder` mode steps relative to the endpoint `target` (`target × 2^(k/steps)`), so **the frame that lands on the endpoint already draws the exact static bitmap—no cross-fade needed to hide a pop**.
- **High-DPI atlas crowding is solved, and Emoji do not suit outline shading**:
  - A `56`-device-pixel CJK glyph with 4 vertical phases takes ~`11k` texels; a 4096 page holds ~`1500` slots (plenty for hundreds of glyphs on screen even with all 4 horizontal phases), and `end_frame` reclaims unrendered glyphs when crowded to avoid full-page flushes;
  - Color glyphs (Emoji) use only 1 phase; bitmap Emoji (`CBDT`/`sbix`) have no outlines at all, while `COLR` requires per-layer outline coverage and compositing in the shader—far costlier than monochrome text.
- **Measured overhead and Exact-mode (`GlyphZoom::Fine`) fallback**:
  - In `root_test::zoom_costs` (`900×640` mixed CJK/English zoomed `1.33×`): **Balanced ladder** (4 steps/octave) takes `12 ms` total rasterization, averaging `0.5 ms/frame`; **Aggressive ladder** (24 steps/octave, multithreaded `rasterize_many`) takes `18 ms` total (`7.8 ms` in wheel scenarios), averaging `0.5 ms/frame`, with `typeset_test::zoom_sharpness` motion sharpness `0.81–0.87` (loss comes mostly from fractional-position cubic interpolation, independent of step spacing); CJK-only `82 ms → 13 / 19 ms`, English-only `55 ms → 9 / 15 ms`.
  - **Exact mode (`Fine`)**, sparing no expense for quality, rasterizes every frame at the exact current font size and `1/64 px` subpixel position and samples 1:1, achieving **`1.000`** motion sharpness (`149 ms` total for `1.33×` wheel zoom, `7.3 ms` slowest frame), and automatically downgrades to Aggressive if 2 consecutive frames exceed `1.5×` frame budget.
- **Patent avoidance**: Stepped rasterization with scaled sampling follows traditional mipmapping principles, completely avoiding vector-outline coverage patents such as Slug / Loop–Blinn (some valid until around 2033).

---
## Third-Party Assets

- Forest textures are from [Poly Haven](https://polyhaven.com) (CC0); see `crates/silky_sky/assets/forest/README.md`.
- Forest reference image is from [pixa bay](https://pixabay.com/photos/sunbeams-sun-fog-heaven-sunrise-1555249).
- The repository does not include any animated character models or character illustrations: visual-novel characters are imported by users themselves, and copyright belongs to their respective original authors.

## Disclaimer & Intellectual Property Notice

- This project is not affiliated with any third-party proprietary SDKs or trademark holders (including but not limited to Live2D Inc.).
- For details, please refer to **[DISCLAIMER.md](DISCLAIMER.md)** (legal disclaimer and trademark notice).
- The repository contains no copyrighted third-party models, illustrations, or motion assets.

## License

Open-sourced under the [Apache License, Version 2.0](LICENSE).

## Detailed Technical Implementation

It is quite long, so it is kept separate from this README in **[ARCHITECTURE_EN.md](ARCHITECTURE_EN.md)**.
