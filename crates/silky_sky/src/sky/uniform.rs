//! 每帧的 uniform：结构体、它的布局、由预设与输入填进去。

use bytemuck::{Pod, Zeroable};

use crate::actor::Look;
use crate::forest::self;
use crate::preset::Preset;

use super::*;

/// 着色器里的 Sky（common.wgsl）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Uniform {
    pub(super) right: [f32; 4],
    pub(super) up: [f32; 4],
    pub(super) forward: [f32; 4],
    pub(super) light_dir: [f32; 4],
    pub(super) light_color: [f32; 4],
    pub(super) rayleigh: [f32; 4],
    pub(super) mie: [f32; 4],
    pub(super) ozone: [f32; 4],
    pub(super) ground: [f32; 4],
    pub(super) clouds: [f32; 4],
    pub(super) cirrus: [f32; 4],
    pub(super) wind: [f32; 4],
    pub(super) night: [f32; 4],
    pub(super) time: [f32; 4],
    pub(super) resolution: [f32; 4],
    pub(super) star_x: [f32; 4],
    pub(super) star_y: [f32; 4],
    pub(super) star_z: [f32; 4],
    pub(super) water: [f32; 4],
    pub(super) land: [f32; 4],
    pub(super) rock: [f32; 4],
    pub(super) haze: [f32; 4],
    pub(super) grade: [f32; 4],
    pub(super) sea: [f32; 4],
    pub(super) weather: [f32; 4],
    pub(super) motion: [f32; 4],
    pub(super) lens: [f32; 4],
    pub(super) halo: [f32; 4],
    pub(super) glow: [f32; 4],
    pub(super) dusk: [f32; 4],
    pub(super) corona: [f32; 4],
    pub(super) bow: [f32; 4],
    pub(super) belt: [f32; 4],
    pub(super) mirage: [f32; 4],
    /// x 离上一次更新的真实秒数，y 为 1 时不平滑（common.wgsl 的 clock）
    pub(super) clock: [f32; 4],
}

impl Uniform {
    /// 背景图那盏灯（lamp.rs）：相机平视（世界坐标就是相机坐标，z 反过来），光不过大气（common.wgsl 的 lens.y），
    /// 没有光盘、云、夜色。light 指向灯（世界坐标），sun 为灯照在正对它的面上的辐照度，aspect 为窗口的宽高比
    pub(crate) fn lamp(light: [f32; 3], sun: [f32; 3], aspect: f32) -> Self {
        let tan_v = HALF_FOV.to_radians().tan();
        Self {
            right: [1.0, 0.0, 0.0, tan_v * aspect],
            up: [0.0, 1.0, 0.0, tan_v],
            forward: [0.0, 0.0, 1.0, 0.002],
            light_dir: [light[0], light[1], light[2], crate::lamp::ANGULAR_RADIUS],
            light_color: [sun[0], sun[1], sun[2], 0.0],
            time: [0.0, 0.0, 1.0, 1.0],
            haze: [0.0, 1.0, 1.0, 1.0],
            grade: [1.0, 1.0, 1.0, 1.0],
            lens: [0.0, 1.0, 1.0, 0.0],
            clock: [0.0, 1.0, 0.0, 0.0],
            ..Self::zeroed()
        }
    }
}

impl Sky {
    pub(super) fn fill(&mut self, p: &Preset, input: &SkyInput, aspect: f32) -> (Uniform, f32) {
        let t = input.time;
        let tan_v = p.fov.to_radians().tan();
        let tan_h = tan_v * aspect;
        let pitch = p.pitch.to_radians();
        let (sp, cp) = pitch.sin_cos();
        let forward = [0.0, sp, cp];
        let up = [0.0, cp, -sp];
        let elevation = sun_elevation(p, t).to_radians();
        let az = if p.world {
            p.light_x.to_radians()
        } else {
            // 窗口多窄，太阳都留在画面里：方位按屏幕位置反算
            ((p.light_x * tan_h) / (cp + elevation.tan() * sp)).atan()
        };
        let (se, ce) = elevation.sin_cos();
        let dir = normalize([az.sin() * ce, se, az.cos() * ce]);
        let [star_x, star_y, star_z] = star_frame(t);
        let m = 3.996e-3 * p.turbidity;
        let frames = self.frames as f32 + 1.0;
        let blend = (1.0 / frames).max(p.blend);
        // 绕回去之后不要落回“前几帧算全部”，周期也要是 CLOUD_PHASES 的倍数
        let tick = if self.frames < CLOUD_PHASES { self.frames } else { CLOUD_PHASES + (self.frames - CLOUD_PHASES) % (CLOUD_PHASES * 63) };
        let wind = [t * p.wind[0], t * p.wind[0] * 0.35, t * p.wind[1], t * p.wind[1] * 0.2];
        // 时钟往回走、一下跳很远（换了场景、改了速度之后）就不挪：那时多半整张都要重算
        let motion = match self.wind_was.replace(wind) {
            Some(was) if self.frames > 0 => {
                let d: [f32; 4] = std::array::from_fn(|i| wind[i] - was[i]);
                if d.iter().all(|v| v.is_finite() && v.abs() < MAX_MOTION_KM) { d } else { [0.0; 4] }
            }
            _ => [0.0; 4],
        };
        let uniform = Uniform {
            right: [1.0, 0.0, 0.0, tan_h],
            up: [up[0], up[1], up[2], tan_v],
            forward: [forward[0], forward[1], forward[2], p.camera_km],
            light_dir: [dir[0], dir[1], dir[2], p.radius_deg.to_radians()],
            light_color: [p.light_color[0], p.light_color[1], p.light_color[2], p.disc],
            rayleigh: [5.802e-3 * p.rayleigh_k, 13.558e-3 * p.rayleigh_k, 33.1e-3 * p.rayleigh_k, 8.0],
            mie: [m, m * 0.11, p.mie_height, p.mie_g],
            ozone: [0.650e-3, 1.881e-3, 0.085e-3, 0.0],
            ground: [p.ground[0], p.ground[1], p.ground[2], 0.0],
            clouds: p.clouds,
            cirrus: [p.cirrus[0], p.cirrus[1], p.cirrus[2], p.cloud_scale],
            wind,
            night: [p.stars, p.milky_way, p.airglow, p.aurora],
            time: [t, tick as f32, p.exposure, blend],
            resolution: {
                let s = self.sized.as_ref().expect("resize 建好了");
                let e = s.scene[0].texture.size();
                [s.size.0 as f32, s.size.1 as f32, e.width as f32, e.height as f32]
            },
            star_x: [star_x[0], star_x[1], star_x[2], 0.0],
            star_y: [star_y[0], star_y[1], star_y[2], 0.0],
            star_z: [star_z[0], star_z[1], star_z[2], 0.0],
            water: p.water,
            land: p.land,
            rock: p.rock,
            haze: p.haze,
            grade: [p.grade[0], p.grade[1], p.grade[2], p.saturation],
            sea: [p.sea[0], p.sea[1], p.sea[2], 0.0],
            weather: [p.rain, p.overcast, p.slant, if input.speed > FAST_CLOUDS { 2.0 } else { 0.0 }],
            motion,
            lens: [p.shift, 0.0, self.composite_size.1 as f32 / input.height.max(1) as f32, 0.0],
            // 冰晶的晕与弧那张图（ice.rs）按哪个太阳高度算的；还没算好（刚换场景）就不画
            halo: match self.halo_shown {
                Some(e) => [1.0, e.to_radians() as f32, 0.0, 0.0],
                None => [0.0; 4],
            },
            glow: {
                let (m, g) = (input.optics, p.optics.glow);
                [
                    if m.iridescence { g[0] } else { 0.0 },
                    if m.twilight_rays { g[1] } else { 0.0 },
                    if m.noctilucent { g[2] } else { 0.0 },
                    if m.afterglow { g[3] } else { 0.0 },
                ]
            },
            dusk: {
                let [az, el] = p.optics.dusk.map(f32::to_radians);
                [az.sin() * el.cos(), el.sin(), az.cos() * el.cos(), 0.0]
            },
            corona: [if input.optics.corona { p.optics.corona[0] } else { 0.0 }, p.optics.corona[1], 0.0, 0.0],
            // 雨幕是天气，不跟着开关走；关掉的只是彩虹
            bow: [if input.optics.rainbow { p.optics.bow[0] } else { 0.0 }, p.optics.bow[1], p.optics.bow[2], 0.0],
            belt: [if input.optics.earth_shadow { p.optics.belt } else { 0.0 }, 0.0, 0.0, 0.0],
            mirage: {
                let shimmer = if input.optics.mirage { p.optics.mirage[2].to_radians() } else { 0.0 };
                match &self.bending {
                    Some((_, b)) => {
                        let lift = b.apparent(f64::from(elevation)) - f64::from(elevation);
                        let (low, fold) = b.horizon_band();
                        [shimmer, lift as f32, (0.5 * (low + fold)) as f32, (0.5 * (fold - low)) as f32]
                    }
                    None => [0.0; 4],
                }
            },
            // z：探针这一次往新值走多少（只在 update 里更新探针的那一帧用得上）
            clock: [self.real_dt.unwrap_or(0.0), if self.real_dt.is_none() { 1.0 } else { 0.0 }, 1.0 - (-self.probe_age / PROBE_TAU).exp(), 0.0],
        };
        let screen = (dir[1] * up[1] + dir[2] * up[2], dir[1] * sp + dir[2] * cp);
        let front = screen.1 > 0.05;
        let sx = (dir[0] / screen.1) / tan_h * 0.5 + 0.5;
        let sy = 0.5 - (screen.0 / screen.1 - p.shift) / tan_v * 0.5;
        self.actor_look = Look { look: p.actor, adapt: ACTOR_ADAPT, scene: p.actor_scene, saturation: 1.0 + (p.saturation - 1.0) * ACTOR_SATURATION };
        self.frame = forest::Frame { right: [1.0, 0.0, 0.0], up, forward, tan_h, tan_v, shift: p.shift, light: dir, time: t, speed: input.speed, size: self.frame.size };
        self.light_radius = uniform.light_dir[3];
        self.light = Light {
            camera: [dir[0], screen.0, -screen.1],
            color: p.page_light,
            tint: p.page_tint,
            screen: front.then_some([sx, sy]),
            rays: if front { p.rays } else { 0.0 },
            shadow: p.shadow,
            rain: p.rain,
        };
        (uniform, az)
    }
}

/// 场景时钟 t 时太阳（主光源）的真高度（度）
pub(super) fn sun_elevation(p: &Preset, t: f32) -> f32 {
    p.light_elevation + p.light_swing * (t / p.swing_period * std::f32::consts::TAU).sin()
}
