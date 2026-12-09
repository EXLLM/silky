//! 网格的材质（受光用，见 silky_sky 的 actor.wgsl）：皮肤、头发、光滑的（眼睛、宝石、金属件），其余当布料。
//! 按名字认：网格自己的 ID，再沿所在部件一层层往上，每层看部件的 ID 和 cdi3.json 里的显示名（“前发”“脸”“EYE_R”）。
//! 越具体的越先：一层名字里认出了就用它，认不出往上一层；到顶都认不出是布料。很多模型的 ID 只是 Part12、ArtMesh37，
//! 显示名才有意思；连显示名都没有的模型整个当布料（与没有材质时一样受光）。
//!
//! 结果是每个网格一份 [r 皮肤, g 头发, b 光滑, a 1]，画进材质图（gpu.wgsl 的 fs_draw_lit），与 silky_sky 的 materials.rs 同一个约定。
//! 眼睛分开认：瞳孔（虹膜）上面是角膜，每帧按它的网格量出每只眼的圆（gpu.rs 的 eyes），受光时角膜按这个球面反光；
//! 眼白光滑但不是角膜；只认得出“眼”的（睫毛、眼线、眼皮、没起名的眼白都在一个“EYE”部件里）按布料受光

use std::collections::HashMap;

use crate::rig::Rig;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Material {
    Cloth,
    Skin,
    Hair,
    Gloss,
    /// 瞳孔、虹膜：上面盖着角膜（光滑的）
    Cornea,
    /// 眼白（光滑的）
    Sclera,
    /// 只知道是眼睛附近的东西（睫毛、眼线、眼皮）：按布料受光，形体上与皮肤、光滑的一样当花纹
    Eye,
}

impl Material {
    /// 形体上画在皮肤上的花纹（bulk.rs 的 lift）：皮肤上的皮肤、眼睛里的东西、宝石不另鼓起来
    pub(crate) fn flat_on_skin(self) -> bool {
        !matches!(self, Material::Cloth | Material::Hair)
    }
}

/// 关键词：小写比较，从上往下第一组里有一个对上就是它。顺序要紧：“眼珠”在“发饰”之前（不会被当成头发），
/// 饰物在头发之前（“发饰”“HairBow”是布），眉毛、睫毛在“眼”之前（eyebrow 里有 eye），眼皮在“眼”之前（是皮肤），
/// 衣物、项链在皮肤之前（Topwear 里有 ear，necklace 里有 neck）。“高光”不单独认：头发的高光是头发；眼睛的高光在瞳孔之前
/// （“瞳高光”不是角膜，量眼睛的圆时不算它）。Cubism 2 的模板把虹膜放在 EYE_BALL 部件里
const RULES: &[(Material, &[&str])] = &[
    (Material::Gloss, &["eyeshine", "eye_shine", "瞳高光", "瞳孔高光", "眼高光", "眼睛高光", "ハイライト"]),
    (Material::Cornea, &["瞳", "眼珠", "眼球", "虹膜", "黑目", "黒目", "目玉", "iris", "irid", "pupil", "eyeball", "eye_ball"]),
    (Material::Sclera, &["眼白", "白目", "eyewhite", "eye_white", "sclera"]),
    (Material::Gloss, &["宝石", "水晶", "jewel", "gem", "crystal", "ruby", "glass", "眼镜", "镜片", "金属", "metal", "chain", "链", "necklace", "铃", "bell", "耳环", "earring"]),
    (Material::Cloth, &["饰", "ornament", "accessor", "bow", "ribbon", "蝴蝶结", "リボン", "衣", "服", "裙", "袖", "套", "袜", "sock", "stocking", "glove", "帽", "hat", "collar", "领", "shirt", "skirt", "dress", "coat", "wear", "outfit"]),
    (Material::Hair, &["发", "髪", "hair", "bang", "ahoge", "呆毛", "马尾", "ponytail", "twintail", "眉", "brow", "睫", "lash"]),
    (Material::Skin, &["眼皮", "眼影", "眼线", "睑", "まぶた", "lid", "脸", "颜", "顔", "face", "skin", "肌", "肤", "neck", "颈", "耳", "ear", "鼻", "nose", "嘴", "唇", "口", "mouth", "lip", "腮", "頬", "cheek", "手", "hand", "臂", "腕", "arm", "腿", "脚", "足", "leg", "foot"]),
    (Material::Eye, &["眼", "目", "eye"]),
];

/// 一个名字认得出是什么；认不出为 None。Live2D 的蒙皮形变器自动起名 ArtMesh12_Skinning，里面的 skin 不算
pub(crate) fn classify(name: &str) -> Option<Material> {
    let lower = name.to_lowercase().replace("skinning", "");
    RULES.iter().find(|(_, keys)| keys.iter().any(|k| lower.contains(k))).map(|(m, _)| *m)
}

pub(crate) fn weights(m: Material) -> [f32; 4] {
    match m {
        Material::Cloth => [0.0, 0.0, 0.0, 1.0],
        Material::Skin => [1.0, 0.0, 0.0, 1.0],
        Material::Hair => [0.0, 1.0, 0.0, 1.0],
        Material::Gloss | Material::Cornea | Material::Sclera => [0.0, 0.0, 1.0, 1.0],
        Material::Eye => [0.0, 0.0, 0.0, 1.0],
    }
}

/// 每个网格的材质。display 为 cdi3.json 里部件 ID 到显示名
pub(crate) fn of_drawables(rig: &Rig, display: &HashMap<String, String>) -> Vec<Material> {
    rig.drawables
        .iter()
        .map(|d| {
            let mut found = classify(rig.ids.name(d.id));
            let mut part = Some(d.part);
            // 部件的父子关系不会成环（读的时候查过），层数再设个上限
            for _ in 0..64 {
                let Some(p) = part.filter(|_| found.is_none()) else { break };
                let Some(rp) = rig.parts.get(p) else { break };
                let id = rig.ids.name(rp.id);
                found = classify(id).or_else(|| display.get(id).and_then(|n| classify(n)));
                part = rp.parent;
            }
            found.unwrap_or(Material::Cloth)
        })
        .collect()
}

/// cdi3.json 里部件的显示名：ID → 名字。读不了、格式不对的当没有
pub(crate) fn display_names(json: &serde_json::Value) -> HashMap<String, String> {
    json.get("Parts")
        .and_then(serde_json::Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| Some((p.get("Id")?.as_str()?.to_owned(), p.get("Name")?.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_real_models_classify() {
        use Material::*;
        // 取自几个真实模型的部件、网格名
        let cases = [
            ("前发", Hair),
            ("后发", Hair),
            ("双马尾", Hair),
            ("头发投影", Hair),
            ("FRONT_HAIR__SEPARATED_WIP", Hair),
            ("ArtMeshBackHairL", Hair),
            ("BANG_LEFT__MAIN_AND_WISP", Hair),
            ("ArtMeshEyebrowL", Hair),
            ("ArtMeshEyelashR", Hair),
            ("眉毛", Hair),
            ("发饰", Cloth),
            ("HAIR_ORNAMENT_R__ORIGINAL_MOON_CRYSTAL", Gloss),
            ("HairBow_R_Wing_L", Cloth),
            ("袖子", Cloth),
            ("外套", Cloth),
            ("ArtMeshTopwear", Cloth),
            ("脸", Skin),
            ("FACE__CONTINUOUS_UNDERPAINT", Skin),
            ("ArtMeshNeck", Skin),
            ("EARS__INDEPENDENT_WITH_HIDDEN_ROOTS", Skin),
            ("腮红", Skin),
            ("嘴巴", Skin),
            ("l手", Skin),
            ("WarpEyeLidUpperL", Skin),
            ("眼影", Skin),
            ("眼睛", Eye),
            ("EYE_R__MATERIAL_STUDY", Eye),
            ("PARTS_01_EYE_001", Eye),
            ("ArtMeshIridesL", Cornea),
            ("PARTS_01_EYE_BALL_001", Cornea),
            ("PartEyeBall", Cornea),
            ("右瞳", Cornea),
            ("ArtMeshEyewhiteR", Sclera),
            ("白目L", Sclera),
            ("EyeShineTopR", Gloss),
            ("瞳高光", Gloss),
            ("HairBow_R_KnotRuby", Gloss),
        ];
        for (name, want) in cases {
            assert_eq!(classify(name), Some(want), "{name}");
        }
        for name in ["Part12", "ArtMesh37", "ArtMesh177_Skinning", "色相/饱和度 5(蒙皮)", "头", "身体", "HEAD__IDENTITY_T007_LOCKED", "组 33"] {
            assert_eq!(classify(name), None, "{name}");
        }
    }

    #[test]
    fn display_names_read_parts() {
        let v: serde_json::Value = serde_json::from_str(r#"{"Version":3,"Parts":[{"Id":"Part12","Name":"前发"},{"Id":"Part3"},{"Name":"x"}]}"#).unwrap();
        let d = display_names(&v);
        assert_eq!(d.len(), 1);
        assert_eq!(d["Part12"], "前发");
    }
}

