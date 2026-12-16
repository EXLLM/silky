//! 液态玻璃的设置：统一光源、各表面的材质与微调。

use serde::{Deserialize, Deserializer, Serialize};

use crate::i18n::{tr, trc};

use super::*;

/// 读定长数组时容忍长度对不上：新版本多了一块界面（Surface），旧配置里的 tune 就短一截，严格按定长读的话
/// 整个设置文件解析失败，API Key 连同所有设置都回到默认。少的补默认值，多的丢掉
pub(super) fn lenient_array<'de, D, T, const N: usize>(d: D) -> Result<[T; N], D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default + Copy,
{
    let mut out = [T::default(); N];
    for (slot, v) in out.iter_mut().zip(Vec::<T>::deserialize(d)?) {
        *slot = v;
    }
    Ok(out)
}

/// 液态玻璃（见 gpu/glass.rs）：开关与材质参数。默认是“水滴”：折射率 1.33、阿贝数 56
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct GlassSettings {
    pub(crate) enabled: bool,
    /// 折射率
    pub(crate) ior: f32,
    /// 阿贝数：越小色散越强（红绿蓝折得越开）
    pub(crate) abbe: f32,
    /// 厚度（逻辑像素）：倒角处折射的位移
    pub(crate) thickness: f32,
    /// 倒角宽度（逻辑像素）
    pub(crate) bevel: f32,
    /// 相邻玻璃的融合半径（逻辑像素）
    pub(crate) merge: f32,
    /// 高光开关（液态玻璃、毛玻璃的反射）：开着时表面按精确的菲涅尔反射周围——外缘是旁边画面的倒影，
    /// 光照方向那侧倒角上一道柔光箱的亮弧（对面一道暗些的补光），平的地方一层百分之二的天光（见 glass.wgsl 的 reflection）
    pub(crate) highlight: bool,
    /// 高光强度：柔光箱的亮度
    pub(crate) specular: f32,
    /// 光照方向（度，0 朝右、逆时针）
    pub(crate) light: f32,
    /// 磨砂：透出的画面先按这个 σ（逻辑像素）模糊
    pub(crate) frost: f32,
    /// 毛玻璃：模糊的 σ（逻辑像素）
    pub(crate) blur: f32,
    /// 毛玻璃：透出的画面的饱和度（1 为原样）
    pub(crate) saturate: f32,
    /// 毛玻璃：颗粒（默认没有）
    pub(crate) grain: f32,
    /// 液态玻璃上的字的易读性：0 为纯透明不管，1 时保证字与透出的画面之间 4.5:1 的对比度（只在背后太亮、太暗处局部压光）
    pub(crate) clarity: f32,
    /// 流体（见 gpu/fluid.rs）：玻璃是一层水，指针划过推出尾迹、按下去落下涟漪，碰到玻璃的边弹回来
    pub(crate) fluid: bool,
    /// 流体：涟漪的强度（扰动与折射、高光的倍数）
    pub(crate) ripple: f32,
    /// 流体：黏稠（越大涟漪平得越快、细浪越少）
    pub(crate) viscosity: f32,
    /// 流体：晃动（0 为不晃，默认）。玻璃挪动、停下时里面的水按惯性甩向一边再荡回来（见 gpu/fluid.rs 的 kicks）
    pub(crate) slosh: f32,
    /// 焦散（0 为没有，默认 0.6）：主光源（光照方向那边、斜上方的一块柔光）的光里有多少按光路算——光穿过液态玻璃，
    /// 倒角把它往里折：外缘接不到光成一圈暗边，光在像翻转处叠成一道亮线，圆角处更亮，三个波长各走各的、带彩边；
    /// 透过玻璃看到的画面与玻璃外的投影都按它被照亮（见 glass.wgsl 的 irradiance）。为 1 时整束光都按光路走，暗边是全黑的
    pub(crate) caustics: f32,
    /// 偏振：液态玻璃、光学玻璃各自要不要换成偏振的（带应力的玻璃或晶体、可以贴偏振膜，见 gpu/polar.wgsl）。
    /// 开着时这种材质的每一块都画成偏振的（见 effective），材质里不另设一项
    pub(crate) polar_liquid: bool,
    pub(crate) polar_optic: bool,
    /// 偏振玻璃（见 gpu/polar.wgsl）：底面、顶面各贴不贴偏振膜。两面都贴就是一台偏光仪，玻璃里的应力显出彩色条纹
    pub(crate) film_bottom: bool,
    pub(crate) film_top: bool,
    /// 偏振玻璃：顶面那张膜的透光轴相对底面那张转过多少（度）：90 为正交（暗场，只有应力处透光），0 为平行
    pub(crate) film_angle: f32,
    /// 偏振玻璃：底面那张膜的透光轴（度，0 朝右、逆时针）。只贴底面那张时在玻璃上转（见 gpu/polar_touch.rs 的 turn）改的是它
    pub(crate) film_base: f32,
    /// 偏振玻璃：玻璃里的残余应力，以竖直穿过最厚处、应力最大处的光程差计（nm）：530 左右是一级紫红，越大条纹越多、颜色越淡
    pub(crate) stress: f32,
    /// 偏振玻璃的材料：带残余应力的玻璃、方解石（双像）、石英（旋光）。晶体的折射率、阿贝数按真实的值，不看上面那两项（见 seen_as）
    pub(crate) crystal: Crystal,
    /// 石英：竖直穿过最厚处时偏振面转过多少（度，589nm 的钠黄光）。约 21.7°/mm，180° 约是 8mm 厚；短波转得多（旋光色散），两张膜之间转动时颜色连续地变
    pub(crate) rotation: f32,
    /// 方解石：光轴往屏幕平面里倒向哪边（度，0 朝右、逆时针；光轴与板面的法线成 44.6°，同天然的解理菱体）。底下的字的第二个像往这边错开
    pub(crate) axis: f32,
    /// 应力玻璃：按住它，按的地方压出一圈圈彩色的条纹（按得越久越用力）
    pub(crate) press: bool,
    /// 偏振玻璃：透过膜看天空、水面时按它们真实的偏振（天空离太阳 90° 一带最强、水面的倒影、彩虹）。
    /// 关掉时天空当作不偏振的光，天空的合成与界面逐位照旧（见 sees_sky_polarization）
    pub(crate) sky_polar: bool,
    /// 界面上每一块用什么材质
    pub(crate) surfaces: GlassSurfaces,
    /// 统一光源：[对话管理, 设置]，按 Surface::light_area 对应
    #[serde(deserialize_with = "lenient_array")]
    pub(crate) lights: [UnifiedLight; 2],
}

/// 统一光源：一块区域里的玻璃共用同一个光源（方向与强度），开了以后代替各自的光照方向与高光强度
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct UnifiedLight {
    pub(crate) on: bool,
    /// 强度：即这块区域玻璃的高光强度
    pub(crate) intensity: f32,
    /// 光源的位置（度，与光照方向同一套：0 朝右、逆时针）
    pub(crate) angle: f32,
}

impl Default for UnifiedLight {
    fn default() -> Self {
        Self { on: false, intensity: 0.8, angle: 135.0 }
    }
}

impl UnifiedLight {
    pub(crate) const INTENSITY: (f32, f32) = (0.0, 1.5);
    pub(crate) const ANGLE: (f32, f32) = (0.0, 360.0);

    fn normalized(self) -> Self {
        let d = Self::default();
        let cl = |v: f32, (lo, hi): (f32, f32), fb: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { fb
            }
        };
        Self { on: self.on, intensity: cl(self.intensity, Self::INTENSITY, d.intensity), angle: cl(self.angle, Self::ANGLE, d.angle) }
    }
}

/// 偏振玻璃的材料（见 gpu/polar.wgsl）
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Crystal {
    /// 带残余应力的玻璃（应力双折射：彩色条纹）
    #[default]
    Stressed,
    /// 方解石（n_o = 1.658、n_e = 1.486，光轴斜着）：o 光、e 光走开，底下的东西成两个像，各自线偏振、互相垂直
    Calcite,
    /// 石英（光轴垂直板面）：旋光，偏振面转过的角按波长变
    Quartz,
}

impl Crystal {
    pub(crate) const ALL: [Self; 3] = [Self::Stressed, Self::Calcite, Self::Quartz];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Stressed => tr("应力玻璃"),
            Self::Calcite => tr("方解石"),
            Self::Quartz => tr("石英"),
        }
    }

    /// 晶体 o 光在 d 线的折射率与阿贝数（真实的值）；应力玻璃为 None（用设置里的）
    fn optics(self) -> Option<(f32, f32)> {
        match self {
            Self::Stressed => None,
            Self::Calcite => Some((1.6584, 48.7)),
            Self::Quartz => Some((1.5443, 69.8)),
        }
    }
}

/// 一块界面的材质
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Material {
    Solid,
    Frost,
    Liquid,
    /// 光学玻璃（gpu/optic.rs）：同一块形状换成真的实体与统一的布光，与液态玻璃各自独立，用户自选
    Optic,
    /// 偏振光学：光学玻璃的实体换成带残余应力的玻璃（或晶体）、贴偏振膜（gpu/polar.wgsl）。
    /// 不在材质里选：光学玻璃开着偏振（GlassSettings::polar_optic）时画成它（见 GlassSettings::effective）；旧的设置里存着它的读进来换成光学 + 开偏振
    Polar,
    /// 偏振液态：液态玻璃同样换材料、贴膜，颜色变换与偏振光学共用一张偏振图（gpu/glass_polar.wgsl）。同上，由 polar_liquid 来
    PolarLiquid,
}

impl Material {
    /// 材质里能选的（两种偏振由液态、光学各自的偏振开关来，见 GlassSettings::effective）
    pub(crate) const ALL: [Self; 4] = [Self::Solid, Self::Frost, Self::Liquid, Self::Optic];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Solid => tr("实色"),
            Self::Frost => trc("材质选项", "毛玻璃"),
            Self::Liquid => tr("液态"),
            Self::Optic => tr("光学"),
            Self::Polar => tr("偏振光学"),
            Self::PolarLiquid => tr("偏振液态"),
        }
    }

    /// 偏振的两种（贴膜、应力、晶体，见 gpu/polar.wgsl）
    pub(crate) fn polarized(self) -> bool {
        matches!(self, Self::Polar | Self::PolarLiquid)
    }

    /// 透明、折射的那几种（液态、光学与两种偏振）
    pub(crate) fn clear(self) -> bool {
        matches!(self, Self::Liquid | Self::Optic | Self::Polar | Self::PolarLiquid)
    }
}

/// 可以换材质的界面
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    Input,
    User,
    Reply,
    Think,
    Toolbar,
    TopBar,
    Drawer,
    Card,
    VnButtons,
    Panel,
    /// 文字光标（一根细线）
    Caret,
    /// 输入框的边框（框的轮廓线，不是框里的底色）
    Border,
    /// 设置抽屉的背景
    SettingsBg,
    /// 设置里的输入框
    SettingsInput,
    /// 对话管理里的每一条对话
    Conversation,
    /// 对话管理里的亮条（光标所在的那一行）
    BarShine,
    /// 对话管理里的“新建对话”
    NewChat,
    /// 附件卡片：输入框上方要发的、消息里带着的文件
    Attach,
}

impl Surface {
    pub(crate) const ALL: [Self; 18] = [Self::Input, Self::User, Self::Reply, Self::Think, Self::Toolbar, Self::TopBar, Self::Drawer, Self::Card, Self::VnButtons, Self::Panel, Self::Caret, Self::Border, Self::SettingsBg, Self::SettingsInput, Self::Conversation, Self::BarShine, Self::NewChat, Self::Attach];

    /// 属于哪一块统一光源的区域（0 对话管理、1 设置），不在区域里的为 None
    pub(crate) fn light_area(self) -> Option<usize> {
        match self {
            Self::Conversation | Self::BarShine | Self::NewChat => Some(0),
            Self::SettingsBg | Self::SettingsInput => Some(1),
            _ => None,
        }
    }

    /// 在 ALL 里的位置（各块的通用参数按它存）
    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Input => tr("输入框与对白框"),
            Self::User => tr("提问对话框"),
            Self::Reply => tr("回复对话框"),
            Self::Think => tr("思考过程"),
            Self::Toolbar => tr("消息工具栏"),
            Self::TopBar => tr("顶栏按钮"),
            Self::Drawer => tr("设置与对话记录抽屉"),
            Self::Card => tr("删除确认卡片"),
            Self::VnButtons => tr("视觉小说的按钮"),
            Self::Panel => tr("这一页的面板"),
            Self::Caret => tr("文字光标"),
            Self::Border => tr("输入框边框"),
            Self::SettingsBg => tr("设置背景"),
            Self::SettingsInput => tr("设置输入框"),
            Self::Conversation => tr("对话管理的对话"),
            Self::BarShine => tr("对话管理的亮条"),
            Self::NewChat => tr("新建对话"),
            Self::Attach => tr("附件卡片"),
        }
    }
}

/// 各块界面的材质。默认：浮在内容之上的面板（思考过程的胶囊、抽屉、卡片、面板）用液态玻璃，消息、顶栏与工具栏照旧实色
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct GlassSurfaces {
    input: Material,
    user: Material,
    reply: Material,
    think: Material,
    toolbar: Material,
    top_bar: Material,
    drawer: Material,
    card: Material,
    vn_buttons: Material,
    panel: Material,
    caret: Material,
    border: Material,
    settings_bg: Material,
    settings_input: Material,
    conversation: Material,
    bar_shine: Material,
    new_chat: Material,
    attach: Material,
    /// 每一块自己的通用参数（按 Surface::index 存）
    #[serde(deserialize_with = "lenient_array")]
    tune: [GlassTune; Surface::ALL.len()],
}

impl Default for GlassSurfaces {
    fn default() -> Self {
        Self {
            tune: [GlassTune::default(); Surface::ALL.len()],
            input: Material::Liquid,
            user: Material::Liquid,
            reply: Material::Liquid,
            think: Material::Liquid,
            toolbar: Material::Liquid,
            top_bar: Material::Liquid,
            drawer: Material::Liquid,
            card: Material::Liquid,
            vn_buttons: Material::Liquid,
            panel: Material::Liquid,
            caret: Material::Liquid,
            border: Material::Liquid,
            settings_bg: Material::Liquid,
            settings_input: Material::Liquid,
            conversation: Material::Liquid,
            bar_shine: Material::Liquid,
            new_chat: Material::Liquid,
            attach: Material::Liquid,
        }
    }
}

/// 一块界面自己的通用参数：透明度、着色浓度、着色颜色、投影（开关与强度）。每块玻璃各调各的
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct GlassTune {
    /// 玻璃的透明度（倍数，1 为不透明）：液态与毛玻璃都乘在输出上，透出背后的画面
    pub(crate) opacity: f32,
    /// 着色浓度：盖在着色上的那层颜色有多浓（毛玻璃总有，液态玻璃着色后才有）
    pub(crate) veil: f32,
    /// 投影开关：关掉时两种玻璃都没有投影
    pub(crate) shadow_on: bool,
    /// 投影强度的倍数（毛玻璃）
    pub(crate) shadow: f32,
    /// 着色颜色：None 时按界面深浅取白或黑（对话框的玻璃用自己的颜色，不看这里）
    pub(crate) tint: Option<BoxStyle>,
}

impl Default for GlassTune {
    fn default() -> Self {
        Self { opacity: 1.0, veil: 0.5, shadow_on: true, shadow: 1.0, tint: None }
    }
}

impl GlassTune {
    pub(crate) const OPACITY: (f32, f32) = (0.0, 1.0);
    pub(crate) const VEIL: (f32, f32) = (0.0, 1.0);
    pub(crate) const SHADOW: (f32, f32) = (0.0, 2.0);

    /// 着色颜色没调过时，滑块从界面的白开始
    pub(crate) fn tint_or_white(&self) -> BoxStyle {
        self.tint.unwrap_or_else(|| BoxStyle::of(silky_flat::hex_rgb(0xf7f9fc).into()))
    }

    /// 第一次调着色颜色时，从白开始改
    pub(crate) fn tint_mut(&mut self) -> &mut BoxStyle {
        let white = self.tint_or_white();
        self.tint.get_or_insert(white)
    }

    /// 投影强度：开关关了为 0
    pub(crate) fn shadow_strength(&self) -> f32 {
        if self.shadow_on { self.shadow } else { 0.0 }
    }

    /// 夹进范围（手改过的配置文件里可能是离谱的值、NaN）
    pub(crate) fn normalized(self) -> Self {
        let d = Self::default();
        let cl = |v: f32, (lo, hi): (f32, f32), fb: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { fb
            }
        };
        Self {
            opacity: cl(self.opacity, Self::OPACITY, d.opacity),
            veil: cl(self.veil, Self::VEIL, d.veil),
            shadow_on: self.shadow_on,
            shadow: cl(self.shadow, Self::SHADOW, d.shadow),
            tint: self.tint.map(|t| BoxStyle::of(t.color())),
        }
    }
}

impl GlassSurfaces {
    pub(crate) fn tune(&self, s: Surface) -> GlassTune {
        self.tune[s.index()]
    }

    pub(crate) fn tune_mut(&mut self, s: Surface) -> &mut GlassTune {
        &mut self.tune[s.index()]
    }

    fn normalized(self) -> Self {
        Self { tune: self.tune.map(GlassTune::normalized), ..self }
    }

    pub(crate) fn get(&self, s: Surface) -> Material {
        match s {
            Surface::Input => self.input,
            Surface::User => self.user,
            Surface::Reply => self.reply,
            Surface::Think => self.think,
            Surface::Toolbar => self.toolbar,
            Surface::TopBar => self.top_bar,
            Surface::Drawer => self.drawer,
            Surface::Card => self.card,
            Surface::VnButtons => self.vn_buttons,
            Surface::Panel => self.panel,
            Surface::Caret => self.caret,
            Surface::Border => self.border,
            Surface::SettingsBg => self.settings_bg,
            Surface::SettingsInput => self.settings_input,
            Surface::Conversation => self.conversation,
            Surface::BarShine => self.bar_shine,
            Surface::NewChat => self.new_chat,
            Surface::Attach => self.attach,
        }
    }

    pub(crate) fn set(&mut self, s: Surface, m: Material) {
        match s {
            Surface::Input => self.input = m,
            Surface::User => self.user = m,
            Surface::Reply => self.reply = m,
            Surface::Think => self.think = m,
            Surface::Toolbar => self.toolbar = m,
            Surface::TopBar => self.top_bar = m,
            Surface::Drawer => self.drawer = m,
            Surface::Card => self.card = m,
            Surface::VnButtons => self.vn_buttons = m,
            Surface::Panel => self.panel = m,
            Surface::Caret => self.caret = m,
            Surface::Border => self.border = m,
            Surface::SettingsBg => self.settings_bg = m,
            Surface::SettingsInput => self.settings_input = m,
            Surface::Conversation => self.conversation = m,
            Surface::BarShine => self.bar_shine = m,
            Surface::NewChat => self.new_chat = m,
            Surface::Attach => self.attach = m,
        }
    }
}

impl Default for GlassSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            ior: 1.18,
            abbe: 43.0,
            thickness: 44.0,
            bevel: 24.0,
            merge: 50.0,
            highlight: false,
            specular: 0.0,
            light: 0.0,
            frost: 0.0,
            blur: 14.0,
            saturate: 1.5,
            grain: 0.0,
            clarity: 0.0,
            fluid: false,
            ripple: 1.0,
            viscosity: 0.35,
            slosh: 0.0,
            caustics: 0.0,
            polar_liquid: false,
            polar_optic: false,
            film_bottom: true,
            film_top: true,
            film_angle: 0.0,
            film_base: 0.0,
            stress: 0.0,
            crystal: Crystal::Calcite,
            rotation: 180.0,
            axis: 135.0,
            press: true,
            sky_polar: true,
            surfaces: GlassSurfaces::default(),
            lights: [UnifiedLight::default(); 2],
        }
    }
}

impl GlassSettings {
    /// 天空要不要另外算偏振：开着玻璃、开着这一项、至少一面贴了膜、界面上有一块是偏振玻璃。
    /// 窗口透明、天空关着这些另外由调用的地方看（见 view/root.rs）
    pub(crate) fn sees_sky_polarization(&self) -> bool {
        self.enabled && self.sky_polar && (self.film_bottom || self.film_top) && self.any_polarized()
    }

    /// 材质 m 实际画成什么：液态、光学开着各自的偏振时换成偏振的那种
    pub(crate) fn effective(&self, m: Material) -> Material {
        match m {
            Material::Liquid if self.polar_liquid => Material::PolarLiquid,
            Material::Optic if self.polar_optic => Material::Polar,
            m => m,
        }
    }

    /// 界面上有没有一块画成偏振的
    fn any_polarized(&self) -> bool {
        Surface::ALL.iter().any(|&s| self.effective(self.surfaces.get(s)).polarized())
    }

    /// 各参数的范围（设置面板的滑块与读入时的校验共用）
    pub(crate) const IOR: (f32, f32) = (1.0, 2.4);
    pub(crate) const ABBE: (f32, f32) = (8.0, 90.0);
    pub(crate) const THICKNESS: (f32, f32) = (0.0, 120.0);
    pub(crate) const BEVEL: (f32, f32) = (2.0, 60.0);
    pub(crate) const MERGE: (f32, f32) = (0.0, 100.0);
    pub(crate) const SPECULAR: (f32, f32) = (0.0, 1.5);
    pub(crate) const LIGHT: (f32, f32) = (0.0, 360.0);
    pub(crate) const FROST: (f32, f32) = (0.0, 24.0);
    pub(crate) const BLUR: (f32, f32) = (0.0, 40.0);
    pub(crate) const SATURATE: (f32, f32) = (0.0, 2.5);
    pub(crate) const GRAIN: (f32, f32) = (0.0, 1.0);
    pub(crate) const CLARITY: (f32, f32) = (0.0, 1.0);
    pub(crate) const RIPPLE: (f32, f32) = (0.0, 2.0);
    pub(crate) const VISCOSITY: (f32, f32) = (0.0, 1.0);
    pub(crate) const SLOSH: (f32, f32) = (0.0, 2.0);
    pub(crate) const CAUSTICS: (f32, f32) = (0.0, 1.0);
    pub(crate) const FILM_ANGLE: (f32, f32) = (0.0, 180.0);
    pub(crate) const STRESS: (f32, f32) = (0.0, 2000.0);
    pub(crate) const ROTATION: (f32, f32) = (0.0, 720.0);
    pub(crate) const AXIS: (f32, f32) = (0.0, 360.0);

    /// 材质 m 实际用的设置：偏振玻璃选了晶体时折射率、阿贝数换成晶体的（o 光的）
    pub(crate) fn seen_as(&self, m: Material) -> Self {
        match self.crystal.optics() {
            Some((ior, abbe)) if m.polarized() => Self { ior, abbe, ..*self },
            _ => *self,
        }
    }

    /// 按住偏振玻璃会不会压出条纹（应力玻璃、开着这一项）
    pub(crate) fn presses(&self) -> bool {
        self.enabled && self.press && self.crystal == Crystal::Stressed && self.any_polarized()
    }

    /// 这一块界面此刻用的玻璃设置：在统一光源的区域里，光照方向与高光强度换成区域的光源
    pub(crate) fn lit(&self, s: Surface) -> Self {
        match s.light_area().map(|i| self.lights[i]) {
            Some(l) if l.on => Self { light: l.angle, specular: l.intensity, ..*self },
            _ => *self,
        }
    }

    /// 夹进范围（手改过的配置文件里可能是离谱的值、NaN）
    pub(crate) fn normalized(self) -> Self {
        let d = Self::default();
        let cl = |v: f32, (lo, hi): (f32, f32), fb: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { fb
            }
        };
        let mut out = Self {
            enabled: self.enabled,
            ior: cl(self.ior, Self::IOR, d.ior),
            abbe: cl(self.abbe, Self::ABBE, d.abbe),
            thickness: cl(self.thickness, Self::THICKNESS, d.thickness),
            bevel: cl(self.bevel, Self::BEVEL, d.bevel),
            merge: cl(self.merge, Self::MERGE, d.merge),
            highlight: self.highlight,
            specular: cl(self.specular, Self::SPECULAR, d.specular),
            light: cl(self.light, Self::LIGHT, d.light),
            frost: cl(self.frost, Self::FROST, d.frost),
            blur: cl(self.blur, Self::BLUR, d.blur),
            saturate: cl(self.saturate, Self::SATURATE, d.saturate),
            grain: cl(self.grain, Self::GRAIN, d.grain),
            clarity: cl(self.clarity, Self::CLARITY, d.clarity),
            fluid: self.fluid,
            ripple: cl(self.ripple, Self::RIPPLE, d.ripple),
            viscosity: cl(self.viscosity, Self::VISCOSITY, d.viscosity),
            slosh: cl(self.slosh, Self::SLOSH, d.slosh),
            caustics: cl(self.caustics, Self::CAUSTICS, d.caustics),
            film_bottom: self.film_bottom,
            film_top: self.film_top,
            film_angle: cl(self.film_angle, Self::FILM_ANGLE, d.film_angle),
            film_base: cl(self.film_base, Self::FILM_ANGLE, d.film_base),
            stress: cl(self.stress, Self::STRESS, d.stress),
            crystal: self.crystal,
            rotation: cl(self.rotation, Self::ROTATION, d.rotation),
            axis: cl(self.axis, Self::AXIS, d.axis),
            press: self.press,
            sky_polar: self.sky_polar,
            surfaces: self.surfaces.normalized(),
            polar_liquid: self.polar_liquid,
            polar_optic: self.polar_optic,
            lights: self.lights.map(UnifiedLight::normalized),
        };
        // 旧的设置里偏振是材质里的一项：换成液态、光学，开着那种的偏振
        for surface in Surface::ALL {
            match out.surfaces.get(surface) {
                Material::Polar => {
                    out.surfaces.set(surface, Material::Optic);
                    out.polar_optic = true;
                }
                Material::PolarLiquid => {
                    out.surfaces.set(surface, Material::Liquid);
                    out.polar_liquid = true;
                }
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 偏振不在材质里选：液态、光学开着各自的偏振开关时画成偏振的那种；旧设置里存着的两种偏振读进来换成液态、光学并开着对应的开关，
    /// 只开一种时另一种照旧
    #[test]
    fn polarization_is_a_switch_and_old_materials_migrate() {
        assert!(!Material::ALL.iter().any(|m| m.polarized()));
        let mut g = GlassSettings { polar_optic: true, ..GlassSettings::default() };
        assert_eq!(g.effective(Material::Optic), Material::Polar);
        assert_eq!(g.effective(Material::Liquid), Material::Liquid);
        g.polar_liquid = true;
        assert_eq!(g.effective(Material::Liquid), Material::PolarLiquid);
        assert_eq!(g.effective(Material::Frost), Material::Frost);
        let json = r#"{"surfaces": {"input": "polar", "reply": "polarliquid", "user": "frost"}}"#;
        let old: GlassSettings = serde_json::from_str(json).unwrap();
        let g = old.normalized();
        assert_eq!((g.surfaces.get(Surface::Input), g.surfaces.get(Surface::Reply), g.surfaces.get(Surface::User)), (Material::Optic, Material::Liquid, Material::Frost));
        assert!(g.polar_optic && g.polar_liquid);
        // 默认都关着：界面上没有一块是偏振的
        let d = GlassSettings::default().normalized();
        assert!(!d.polar_liquid && !d.polar_optic && !d.sees_sky_polarization() && !d.presses());
    }
}
