//! dotLottie(.lottie zip)容器解包 — 取 animations/ 下最大 JSON 作为活动动画。
//!
//! .lottie = zip{ manifest.json, animations/<name>.json, ... }(dotLottie spec);
//! 单动画选取规则:v1 取最大字节序(启发式,无需解析 manifest 依赖图)。

use std::io::Read;

/// 输入字节 → lottie JSON 字节(plain JSON 原样返回;zip 容器解包)
pub fn resolve_lottie_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.starts_with(b"PK") {
        unzip_first_animation(bytes)
    } else {
        Ok(bytes.to_vec())
    }
}

fn unzip_first_animation(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(reader).map_err(|e| format!("dotLottie zip open failed: {e}"))?;
    let mut best: Option<(usize, String)> = None;
    for i in 0..archive.len() {
        let file = archive
            .by_index(i)
            .map_err(|e| format!("dotLottie zip entry {i} read failed: {e}"))?;
        let name = file.name().to_string();
        if !name.starts_with("animations/") || !name.ends_with(".json") {
            continue;
        }
        match &best {
            Some((size, _)) if *size >= file.size() as usize => {}
            _ => best = Some((file.size() as usize, name)),
        }
    }
    let (_, name) = best.ok_or_else(|| "dotLottie zip has no animations/*.json entry".to_string())?;
    let mut out = Vec::new();
    archive
        .by_name(&name)
        .map_err(|e| format!("dotLottie entry {name} reopen failed: {e}"))?
        .read_to_end(&mut out)
        .map_err(|e| format!("dotLottie entry {name} read failed: {e}"))?;
    Ok(out)
}
