//! 离屏画面的基准按 RGBA 字节比较。
use std::fs::{self, OpenOptions};
use std::io::BufWriter;
use std::path::PathBuf;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

pub(super) fn enabled() -> bool {
    std::env::var_os("SILKY_GOLD").is_some()
}

fn saving() -> bool {
    enabled() && std::env::var_os("SILKY_GOLD_SAVE").is_some()
}

pub(super) fn picture(name: &str, shot: &(u32, Vec<u8>)) {
    if let Err(error) = check_picture(name, shot) {
        panic!("{error}");
    }
}

pub(super) fn check_picture(name: &str, shot: &(u32, Vec<u8>)) -> Result<(), String> {
    let Some(dir) = std::env::var_os("SILKY_GOLD").map(PathBuf::from) else { return Ok(());
    };
    let path = dir.join(format!("{name}.png"));
    let (width, rgba) = shot;
    let height = rgba.len() as u32 / 4 / width;
    if saving() {
        fs::create_dir_all(&dir).expect("建基准目录");
        let file = OpenOptions::new().write(true).create_new(true).open(&path).unwrap_or_else(|e| panic!("{}：{e}", path.display()));
        PngEncoder::new(BufWriter::new(file)).write_image(rgba, *width, height, ExtendedColorType::Rgba8).expect("存基准图");
        println!("{name}：已存");
        return Ok(());
    }
    let img = image::open(path).map_err(|e| format!("{name}：{e}"))?.into_rgba8();
    if img.dimensions() != (*width, height) {
        return Err(format!("{name}：尺寸 {:?} → {:?}", img.dimensions(), (width, height)));
    }
    let (changed, max, bounds) = difference(*width, img.as_raw(), rgba, 0);
    if changed != 0 {
        return Err(format!("{name}：{changed} 个不同的像素，最大差 {max}，范围 {bounds:?}"));
    }
    println!("{name}：0 个不同的像素");
    Ok(())
}

pub(super) fn difference(width: u32, a: &[u8], b: &[u8], tolerance: u8) -> (usize, u8, [u32; 4]) {
    assert_eq!(a.len(), b.len());
    let mut changed = 0;
    let mut max = 0;
    let mut bounds = [u32::MAX, u32::MAX, 0, 0];
    for (i, (a, b)) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).enumerate() {
        let delta = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        if delta > tolerance {
            changed += 1;
            max = max.max(delta);
            let (x, y) = (i as u32 % width, i as u32 / width);
            bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
        }
    }
    (changed, max, bounds)
}
