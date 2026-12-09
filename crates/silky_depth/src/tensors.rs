//! 读 safetensors：8 字节小端的头长度 + JSON 头（张量名 → dtype、shape、data_offsets）+ 紧排的数据区。
//!
//! 文件是下载来的，头里的每样东西都不信：只认 F32；每个张量的字节区间要落在数据区里、互不重叠，
//! 元素数（形状各维相乘，不许溢出）要与字节数对得上。JSON 只解析这里用得到的那部分语法，嵌套深度有上限

use std::collections::HashMap;
use std::ops::Range;

/// 头的长度上限：这份权重的头只有 25 KB
const MAX_HEADER: usize = 1 << 20;
/// JSON 的嵌套层数上限（头本身只有三层）
const MAX_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    /// 在整个文件里的字节区间
    pub bytes: Range<usize>,
}

impl Tensor {
    pub fn len(&self) -> usize {
        self.shape.iter().product()
    }
}

/// 解析头，返回各张量在文件里的位置
pub fn parse(file: &[u8]) -> Result<HashMap<String, Tensor>, String> {
    let head = file.get(..8).ok_or("文件太短")?;
    let n = u64::from_le_bytes(head.try_into().expect("8 字节"));
    let n = usize::try_from(n).ok().filter(|&n| n <= MAX_HEADER).ok_or("头的长度不对")?;
    let text = file.get(8..8 + n).ok_or("头被截断了")?;
    let text = std::str::from_utf8(text).map_err(|_| "头不是 UTF-8")?;
    let data = 8 + n..file.len();
    let Json::Object(entries) = Parser::new(text).document()? else { return Err("头不是 JSON 对象".into()) };
    let mut out = HashMap::with_capacity(entries.len());
    let mut spans = Vec::with_capacity(entries.len());
    for (name, v) in entries {
        if name == "__metadata__" {
            continue;
        }
        let Json::Object(fields) = v else { return Err(format!("{name}：不是对象")) };
        let field = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| v);
        match field("dtype") {
            Some(Json::String(d)) if d == "F32" => {}
            Some(Json::String(d)) => return Err(format!("{name}：只认 F32，这里是 {d}")),
            _ => return Err(format!("{name}：没有 dtype")),
        }
        let ints = |key: &str| -> Result<Vec<usize>, String> {
            let Some(Json::Array(a)) = field(key) else { return Err(format!("{name}：没有 {key}")) };
            a.iter().map(|x| if let Json::Uint(v) = x { usize::try_from(*v).map_err(|_| format!("{name}：{key} 太大")) } else { Err(format!("{name}：{key} 不是整数")) }).collect()
        };
        let shape = ints("shape")?;
        let [a, b] = ints("data_offsets")?[..] else { return Err(format!("{name}：data_offsets 不是两个数")) };
        let count = shape.iter().try_fold(1usize, |acc, &d| acc.checked_mul(d)).ok_or_else(|| format!("{name}：形状太大"))?;
        let (start, end) = (data.start.checked_add(a), data.start.checked_add(b));
        let (Some(start), Some(end)) = (start, end) else { return Err(format!("{name}：偏移越界")) };
        if a > b || end > data.end || Some(b - a) != count.checked_mul(4) {
            return Err(format!("{name}：偏移与形状对不上"));
        }
        spans.push((start, end));
        if out.insert(name.clone(), Tensor { shape, bytes: start..end }).is_some() {
            return Err(format!("{name}：重复"));
        }
    }
    spans.sort_unstable();
    if spans.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err("张量的数据有重叠".into());
    }
    Ok(out)
}

enum Json {
    Object(Vec<(String, Json)>),
    Array(Vec<Json>),
    String(String),
    /// 非负整数（偏移、形状）
    Uint(u64),
    /// 别的数、true / false / null：这里用不到，只跳过
    Other,
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self { s: s.as_bytes(), at: 0 }
    }

    fn document(mut self) -> Result<Json, String> {
        let v = self.value(0)?;
        self.space();
        if self.at != self.s.len() {
            return Err("头的 JSON 后面还有东西".into());
        }
        Ok(v)
    }

    fn space(&mut self) {
        while self.s.get(self.at).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.space();
        let hit = self.s.get(self.at) == Some(&c);
        self.at += usize::from(hit);
        hit
    }

    fn expect(&mut self, c: u8) -> Result<(), String> {
        if self.eat(c) { Ok(()) } else { Err(format!("头的 JSON 在第 {} 字节处应为 '{}'", self.at, c as char)) }
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err("头的 JSON 嵌套太深".into());
        }
        self.space();
        match self.s.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                if !self.eat(b'}') {
                    loop {
                        self.space();
                        let k = self.string()?;
                        self.expect(b':')?;
                        fields.push((k, self.value(depth + 1)?));
                        if self.eat(b'}') {
                            break;
                        }
                        self.expect(b',')?;
                    }
                }
                Ok(Json::Object(fields))
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                if !self.eat(b']') {
                    loop {
                        items.push(self.value(depth + 1)?);
                        if self.eat(b']') {
                            break;
                        }
                        self.expect(b',')?;
                    }
                }
                Ok(Json::Array(items))
            }
            Some(b'"') => self.string().map(Json::String),
            Some(b'0'..=b'9') => self.number(),
            Some(b'-') => self.number(),
            _ => {
                for word in ["true", "false", "null"] {
                    if self.s[self.at..].starts_with(word.as_bytes()) {
                        self.at += word.len();
                        return Ok(Json::Other);
                    }
                }
                Err(format!("头的 JSON 在第 {} 字节处有错", self.at))
            }
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.at;
        while self.s.get(self.at).is_some_and(|c| matches!(c, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.at += 1;
        }
        let text = std::str::from_utf8(&self.s[start..self.at]).expect("全是 ASCII");
        if text.bytes().all(|c| c.is_ascii_digit()) && (text == "0" || !text.starts_with('0')) {
            return text.parse().map(Json::Uint).map_err(|_| "头里的整数太大".into());
        }
        text.parse::<f64>().map(|_| Json::Other).map_err(|_| format!("头里的数 {text} 不对"))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let h = self.s.get(self.at..self.at + 4).ok_or("头的 JSON 转义被截断了")?;
        self.at += 4;
        let h = std::str::from_utf8(h).map_err(|_| "转义不对")?;
        u32::from_str_radix(h, 16).map_err(|_| "转义不对".into())
    }

    fn string(&mut self) -> Result<String, String> {
        if self.s.get(self.at) != Some(&b'"') {
            return Err(format!("头的 JSON 在第 {} 字节处应为字符串", self.at));
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let start = self.at;
            while self.s.get(self.at).is_some_and(|&c| c != b'"' && c != b'\\' && c >= 0x20) {
                self.at += 1;
            }
            // 原文是 UTF-8，从 start 到这里是一整段没有转义的字符
            out.push_str(std::str::from_utf8(&self.s[start..self.at]).expect("整段 UTF-8"));
            match self.s.get(self.at) {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    let c = *self.s.get(self.at).ok_or("头的 JSON 转义被截断了")?;
                    self.at += 1;
                    match c {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&hi) {
                                if !self.s[self.at..].starts_with(b"\\u") {
                                    return Err("代理对不完整".into());
                                }
                                self.at += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err("代理对不完整".into());
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                hi
                            };
                            out.push(char::from_u32(code).ok_or("转义不是合法字符")?);
                        }
                        _ => return Err("头的 JSON 里有不认识的转义".into()),
                    }
                }
                _ => return Err("头的 JSON 字符串没有结束".into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(header: &str, data: usize) -> Vec<u8> {
        let mut f = (header.len() as u64).to_le_bytes().to_vec();
        f.extend_from_slice(header.as_bytes());
        f.resize(f.len() + data, 0);
        f
    }

    #[test]
    fn reads_tensors_and_skips_metadata() {
        let h = r#"{"__metadata__":{"format":"pt","x":"é😀"},"a.b":{"dtype":"F32","shape":[2,3],"data_offsets":[0,24]},"c":{"dtype":"F32","shape":[],"data_offsets":[24,28]}}"#;
        let f = file(h, 28);
        let t = parse(&f).unwrap();
        assert_eq!(t.len(), 2);
        let start = 8 + h.len();
        assert_eq!(t["a.b"], Tensor { shape: vec![2, 3], bytes: start..start + 24 });
        assert_eq!(t["c"].len(), 1, "标量");
    }

    #[test]
    fn rejects_bad_headers() {
        let ok = |h: &str, n: usize| parse(&file(h, n));
        assert!(ok(r#"{"a":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}"#, 2).is_err(), "只认 F32");
        assert!(ok(r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,4]}}"#, 4).is_err(), "字节数与形状对不上");
        assert!(ok(r#"{"a":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#, 3).is_err(), "越过数据区");
        assert!(ok(r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,8]},"b":{"dtype":"F32","shape":[1],"data_offsets":[4,8]}}"#, 8).is_err(), "重叠");
        assert!(ok(r#"{"a":{"dtype":"F32","shape":[4294967296,4294967296,4294967296],"data_offsets":[0,4]}}"#, 4).is_err(), "形状相乘溢出");
        assert!(ok(r#"{"a":{"dtype":"F32","shape":[1],"data_offsets":[4,0]}}"#, 4).is_err(), "倒着的区间");
        assert!(ok(r#"{"a":1} x"#, 0).is_err(), "尾巴上有垃圾");
        assert!(ok(&format!("{}1{}", "[".repeat(50), "]".repeat(50)), 0).is_err(), "嵌套太深");
        assert!(ok(r#"{"a":"\ud800"}"#, 0).is_err(), "孤立的代理");
        assert!(parse(&[1, 0, 0, 0, 0, 0, 0, 0xff]).is_err(), "头长得离谱");
        assert!(parse(&[3]).is_err());
    }
}
