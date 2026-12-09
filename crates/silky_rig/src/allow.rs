//! 能用哪些 Live2D 模型：在 Live2D 批准“拓展性应用”（Expandable Application）之前，只认官方样例 Mao。
//!
//! 情况：Live2D 的许可（Live2D Proprietary Software License Agreement 第 1.5 条）把“通过添加文件或数据，
//! 使用不特定多数模型”的作品（例子是 avatars、直播应用、视频生成器）定为拓展性应用；这类应用正式发布前要向 Live2D 申请、
//! 由 Live2D 审批，个人与小规模事业者的豁免对它不适用（第 2.2 条）。让用户导入任意模型的人物形象正属于此类，
//! 申请批下来之前只认固定的人物：导入照常走文件，但 .moc3 不是名单里的就不收。
//!
//! 固定的人物是 Live2D 的原创样例角色 Mao（Free Material License）：样例条款里对它没有单独的附加条件；
//! Hiyori、Mark、Wanko 有（不得改变设计等），Natori 是合作角色、不能商用，初音未来、Unity-chan 另有第三方许可，都不用。
//! 条款：<https://www.live2d.com/eula/live2d-proprietary-software-license-agreement_jp.html>、
//! <https://www.live2d.com/eula/live2d-free-material-license-agreement_jp.html>、<https://www.live2d.com/en/learn/sample/model-terms/>
//!
//! 按 .moc3 文件内容的 SHA-256 认，不看文件名：导入时、每次读入时都查（Model::load），以前导入的其他模型也不再显示。
//! 申请批下来后把 [`OPEN`] 改成 true 即可导入任意模型。程序里不带 Mao（Free Material License 不许单独再分发，
//! 预编译的程序里也不放）：用户自己从 Live2D 取来再导入；开发时由 scripts/fetch_live2d_samples.sh 取到 assets/live2d/，
//! 那里固定了版本，换版本时这里的哈希一起改

/// 是否允许任意模型（拓展性应用的许可批下来之前为 false，只认 [`ALLOWED`] 里的）
pub const OPEN: bool = false;

/// 名单里的人物
pub struct Allowed {
    pub name: &'static str,
    /// 模型描述文件（相对模型文件夹）
    pub manifest: &'static str,
    /// .moc3 文件的 SHA-256（十六进制）
    sha256: &'static str,
}

pub const ALLOWED: &[Allowed] = &[
    Allowed { name: "Mao", manifest: "Mao.model3.json", sha256: "ad5195b39e35e0da8ba0c825ad9cc2d60571502007f6f7d4f00963b768bb90d8" },
];

/// 这个模型文件能不能用；不能用时的提示
pub(crate) fn check(moc: &[u8]) -> Result<(), String> {
    if OPEN {
        return Ok(());
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, moc);
    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    if ALLOWED.iter().any(|b| b.sha256 == hex) {
        Ok(())
    } else {
        Err(NOT_ALLOWED.into())
    }
}

/// 不在名单里的模型的提示（app 的 i18n 按这句原文翻译）
pub const NOT_ALLOWED: &str = "Live2D 形象暂时只能用官方样例 Mao：Live2D 批准拓展性应用的许可之前，不能导入其他模型";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_mocs_pass() {
        assert!(check(b"MOC3 not a listed model").is_err());
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d");
        for b in ALLOWED {
            let moc = dir.join(b.name).join(format!("{}.moc3", b.name));
            // 样例模型不随源码发布：没取下来时跳过
            let Ok(bytes) = std::fs::read(&moc) else { continue };
            assert!(check(&bytes).is_ok(), "{}", b.name);
        }
    }
}
