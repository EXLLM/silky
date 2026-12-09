//! API 密钥：持有期间保存在清零的缓冲里，Debug 输出脱敏，生成鉴权头。

use std::{env, fmt};

use anyhow::{anyhow, bail, ensure};
use http::HeaderValue;
use zeroize::Zeroizing;

/// API 密钥：自身持有的副本在释放时清零，Debug 输出脱敏。
///
/// 局限：进程环境块里的原值、`HeaderValue` 内部副本以及 HPACK/QPACK 编码缓冲区不在本类型控制范围内。
pub struct ApiKey(pub(super) Zeroizing<String>);

impl ApiKey {
    pub fn new(raw: &str) -> anyhow::Result<Self> {
        let k = raw.trim();
        ensure!(!k.is_empty(), "API Key 不能为空");
        // 只接受可见 ASCII：既排除换行/控制字符导致的头注入，也避免非 ASCII 在不同实现间的歧义。
        // 错误信息不包含原值，防止密钥泄露到错误输出。
        ensure!(
            k.bytes().all(|b| b.is_ascii_graphic()),
            "API Key 含非法字符（仅允许可见 ASCII）"
        );
        Ok(Self(Zeroizing::new(k.to_owned())))
    }

    pub fn from_env() -> anyhow::Result<Self> {
        match env::var("DEEPSEEK_API_KEY") {
            Ok(raw) => Self::new(&Zeroizing::new(raw)),
            Err(env::VarError::NotPresent) => {
                bail!("未设置 DEEPSEEK_API_KEY；本地体验请设置环境变量 PIPE_MOCK=1")
            }
            Err(env::VarError::NotUnicode(os)) => {
                drop(Zeroizing::new(os.into_encoded_bytes()));
                bail!("DEEPSEEK_API_KEY 含非 UTF-8 字节")
            }
        }
    }

    /// 构造 `Bearer` 头：中间缓冲区预留精确容量（避免扩容留下未清零的旧分配），用后清零；
    /// 标记为敏感，HPACK/QPACK 不会将其写入动态表，`Debug` 也不会打印。
    pub fn bearer(&self) -> anyhow::Result<HeaderValue> {
        self.header_value("Bearer ")
    }

    /// 以 prefix 打头的敏感头字段值（搜索服务的 `X-API-KEY`、`X-Subscription-Token` 等用空前缀）
    pub fn header_value(&self, prefix: &str) -> anyhow::Result<HeaderValue> {
        let mut buf = Zeroizing::new(Vec::with_capacity(prefix.len() + self.0.len()));
        buf.extend_from_slice(prefix.as_bytes());
        buf.extend_from_slice(self.0.as_bytes());
        let mut v =
            HeaderValue::from_bytes(&buf).map_err(|_| anyhow!("API Key 含非法字符"))?;
        v.set_sensitive(true);
        Ok(v)
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(***)")
    }
}
