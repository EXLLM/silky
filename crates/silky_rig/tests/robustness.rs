//! 畸形文件：把模型的 physics3.json、pose3.json、动作、表情（名单放开之后还有 .moc3）随机改坏，读入、演几帧、画一遍。
//! 可以读不了（报错），不能崩溃：panic、栈溢出都算失败。
//! 平时跑几百轮；SILKY_FUZZ_ROUNDS 可以加大，再配上 `ulimit -v` 能查出内存失控（SILKY_FUZZ_SEED 换一组随机数）
#![cfg(feature = "gpu")]

use std::path::Path;
use std::time::{Duration, Instant};

use silky_rig::{render, Model, Puppet};

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        self.next() as usize % n.max(1)
    }
}

/// 解析时最容易出事的几种数：极大、负数、NaN、无穷大（大端序的 i32 / f32）
const NASTY: [[u8; 4]; 8] = [
    [0x7f, 0xff, 0xff, 0xff],
    [0xff, 0xff, 0xff, 0xff],
    [0x80, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00, 0x21],
    [0x7f, 0xc0, 0x00, 0x00],
    [0x7f, 0x80, 0x00, 0x00],
    [0xff, 0x80, 0x00, 0x00],
];

fn mutate(bytes: &mut Vec<u8>, rng: &mut Rng) {
    for _ in 0..1 + rng.below(6) {
        if bytes.is_empty() {
            return;
        }
        let at = rng.below(bytes.len());
        match rng.below(6) {
            0 | 1 => bytes[at] = rng.next() as u8,
            2 => bytes[at] ^= 1 << rng.below(8),
            3 => {
                let v = NASTY[rng.below(NASTY.len())];
                let n = v.len().min(bytes.len() - at);
                bytes[at..at + n].copy_from_slice(&v[..n]);
            }
            4 => {
                let end = (at + 1 + rng.below(64)).min(bytes.len());
                bytes.drain(at..end);
            }
            _ => {
                let end = (at + 1 + rng.below(64)).min(bytes.len());
                let chunk = bytes[at..end].to_vec();
                let to = rng.below(bytes.len());
                bytes.splice(to..to, chunk);
            }
        }
    }
}

/// 官方样例 Mao（不随源码发布，没取来时跳过），或 SILKY_FUZZ_MODEL3 给出的一个 model3.json：把它的 physics3.json、
/// pose3.json、第一个动作与第一个表情随机改坏，同样读入、演几帧、画一遍。.moc3 只在名单放开（src/allow.rs）时改：
/// 名单收紧时改过的 .moc3 一律读不进来，改了也走不到 Core 后面的路径
#[test]
fn damaged_models_never_crash() {
    let builtin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d/Mao/Mao.model3.json");
    let src = std::env::var_os("SILKY_FUZZ_MODEL3").map(std::path::PathBuf::from).unwrap_or(builtin);
    if !src.exists() || !cfg!(cubism_core) {
        return;
    }
    let base = src.parent().unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&src).unwrap()).unwrap();
    let refs = &manifest["FileReferences"];
    let pick = |v: &serde_json::Value| v.as_str().map(|p| std::fs::read(base.join(p)).unwrap());
    let first_motion = refs["Motions"].as_object().and_then(|g| g.values().next()).and_then(|l| l.get(0)).map_or(&serde_json::Value::Null, |m| &m["File"]);
    let mut originals: Vec<(&str, Vec<u8>)> = vec![("m.moc3", pick(&refs["Moc"]).unwrap())];
    for (name, v) in [("p.json", &refs["Physics"]), ("pose.json", &refs["Pose"]), ("a.json", first_motion), ("e.json", &refs["Expressions"][0]["File"])] {
        if let Some(b) = pick(v) {
            originals.push((name, b));
        }
    }
    let has = |n: &str| originals.iter().any(|(k, _)| *k == n);
    let mut m = serde_json::json!({ "Version": 3, "FileReferences": { "Moc": "m.moc3", "Textures": ["t.png", "t.png", "t.png", "t.png"] } });
    let r = &mut m["FileReferences"];
    if has("p.json") {
        r["Physics"] = "p.json".into();
    }
    if has("pose.json") {
        r["Pose"] = "pose.json".into();
    }
    if has("a.json") {
        r["Motions"] = serde_json::json!({ "Idle": [{ "File": "a.json" }] });
    }
    if has("e.json") {
        r["Expressions"] = serde_json::json!([{ "Name": "e", "File": "e.json" }]);
    }
    originals.push(("model3.json", m.to_string().into_bytes()));

    let env_num = |key: &str, default: u32| std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    let rounds = env_num("SILKY_FUZZ_ROUNDS", 300);
    let mut rng = Rng(env_num("SILKY_FUZZ_SEED", 0x5eed_1234).max(1));
    let dir = std::env::temp_dir().join(format!("silky-l2d-fuzz3-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255])).save(dir.join("t.png")).unwrap();
    for (name, bytes) in &originals {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    let (mut loaded, mut slowest) = (0u32, Duration::ZERO);
    for round in 0..rounds {
        let k = if silky_rig::allow::OPEN && rng.below(10) < 7 { 0 } else { 1 + rng.below(originals.len() - 1) };
        let (name, original) = &originals[k];
        let mut bytes = original.clone();
        if k == 0 && rng.below(2) == 0 {
            // 段偏移表、计数表里的数（小端序）：指向别处、长度离谱、-1
            let counts = u32::from_le_bytes(bytes[64..68].try_into().unwrap()) as usize;
            for _ in 0..1 + rng.below(3) {
                let at = if rng.below(2) == 0 { 64 + 4 * rng.below(160) } else { counts + 4 * rng.below(40) };
                let v: u32 = match rng.below(5) {
                    0 => u32::MAX,
                    1 => rng.next(),
                    2 => rng.below(bytes.len()) as u32,
                    3 => 0,
                    _ => rng.below(1 << 16) as u32,
                };
                if at + 4 <= bytes.len() {
                    bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
        } else {
            mutate(&mut bytes, &mut rng);
        }
        std::fs::write(dir.join(name), &bytes).unwrap();
        let t = Instant::now();
        if let Ok(model) = Model::load(&dir.join("model3.json")) {
            loaded += 1;
            let mut p = Puppet::new(&model);
            p.set_expression(&model, Some("e"));
            p.play(&model, "idle");
            for dt in [1.0 / 60.0, 0.1, 0.0, 1.0 / 144.0, 0.05] {
                p.update(&model, dt);
            }
            let _ = render(&model, &p, 48, 48);
        }
        let took = t.elapsed();
        if took > slowest {
            slowest = took;
            eprintln!("第 {round} 轮（改 {name}）：{took:?}");
        }
        std::fs::write(dir.join(name), original).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    eprintln!("{rounds} 轮，读得进的 {loaded} 轮，最慢 {slowest:?}");
    assert!(loaded > 0, "一个也读不进：样例模型本身有问题");
}
