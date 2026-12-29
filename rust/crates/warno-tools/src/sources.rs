//! 游戏安装目录探测、分层 `ZZ_{1,2,3}.dat` 读取、`base.zip` 与 `MAPS.txt` 提取。

use memmap2::Mmap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use zip::ZipArchive;

use crate::dic::read_dictionary_bytes;
use crate::edat::Edat;

pub const BASE_NDF_FILES: &[&str] = &[
    "TacticalUnits.ndf",
    "BuildingDescriptors.ndf",
    "DeckSerializer.ndf",
    "DeckPacks.ndf",
    "Divisions.ndf",
    "DivisionRules.ndf",
    "DivisionCostMatrix.ndf",
    "ButtonTexturesUnites.ndf",
    "DivisionTextures.ndf",
    "UISpecificCountriesInfos.ndf",
    "CommonTextures.ndf",
    "Factories.ndf",
];

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("打开文件失败 ({}): {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

pub fn detect_revision_from_exe(game_dir: &Path) -> Result<u32, String> {
    let exe = game_dir.join("WARNO.exe");
    if !exe.is_file() {
        return Err(format!("未找到 WARNO.exe: {}", exe.display()));
    }
    let f = File::open(&exe).map_err(|e| e.to_string())?;
    // SAFETY: 只读打开游戏主程序读取版本号标记
    let mmap = unsafe { Mmap::map(&f) }.map_err(|e| e.to_string())?;
    let re = regex::bytes::Regex::new(r"####SVNREVISION####(\d+)####SVNREVISION####")
        .expect("svn rev re");
    let mut found = HashSet::new();
    for m in re.captures_iter(&mmap) {
        if let Ok(s) = std::str::from_utf8(&m[1])
            && let Ok(n) = s.parse::<u32>()
        {
            found.insert(n);
        }
    }
    if found.len() == 1 {
        return Ok(*found.iter().next().expect("1 rev"));
    }
    // 兜底：GRENAA_(\d{6})
    let re2 = regex::bytes::Regex::new(r"GRENAA_(\d{6})").expect("grenaa re");
    let mut counts: HashMap<u32, usize> = HashMap::new();
    for m in re2.captures_iter(&mmap) {
        if let Ok(s) = std::str::from_utf8(&m[1])
            && let Ok(n) = s.parse::<u32>()
        {
            *counts.entry(n).or_insert(0) += 1;
        }
    }
    if let Some((rev, _)) = counts.into_iter().max_by_key(|(_, c)| *c) {
        return Ok(rev);
    }
    // 兜底：Data/PC/ 最大数字目录
    let pc_dir = game_dir.join("Data").join("PC");
    if let Ok(rd) = fs::read_dir(&pc_dir) {
        let max_dir = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .max();
        if let Some(n) = max_dir {
            return Ok(n);
        }
    }
    Err("无法从 WARNO.exe 或 Data/PC/ 识别版本号".to_string())
}

fn revision_of_path(path: &Path, base: &Path) -> Option<u32> {
    let rel = path.strip_prefix(base).ok()?;
    let comps: Vec<_> = rel.components().collect();
    comps
        .iter()
        .take(comps.len().saturating_sub(1))
        .filter_map(|c| c.as_os_str().to_str()?.parse::<u32>().ok())
        .max()
}

fn find_dat_files(dir: &Path, target: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            find_dat_files(&p, target, out);
        } else if p.is_file() && p.file_name().and_then(|s| s.to_str()) == Some(target) {
            out.push(p);
        }
    }
}

pub struct PackageSet {
    pub packs: HashMap<String, Vec<(u32, Edat)>>,
}

impl PackageSet {
    pub fn open(game_dir: &Path, revision: u32) -> Result<Self, String> {
        let base = game_dir.join("Data").join("PC");
        let mut packs = HashMap::new();
        for kind in ["ZZ_1", "ZZ_2", "ZZ_3"] {
            let fname = format!("{kind}.dat");
            let mut found = Vec::new();
            find_dat_files(&base, &fname, &mut found);
            let mut keyed: Vec<(u32, PathBuf)> = found
                .into_iter()
                .filter_map(|p| {
                    let r = revision_of_path(&p, &base)?;
                    (r <= revision).then_some((r, p))
                })
                .collect();
            keyed.sort_by_key(|(r, _)| *r);
            let mut layer_list = Vec::with_capacity(keyed.len());
            for (r, p) in keyed {
                layer_list.push((r, Edat::open(p)?));
            }
            if layer_list.is_empty() {
                return Err(format!("缺少 {kind}.dat 数据包"));
            }
            packs.insert(kind.to_string(), layer_list);
        }
        Ok(Self { packs })
    }

    pub fn names(&self, kind: &str) -> Vec<String> {
        let mut set = HashSet::new();
        if let Some(list) = self.packs.get(kind) {
            for (_, ed) in list {
                for k in ed.files.keys() {
                    set.insert(k.clone());
                }
            }
        }
        let mut out: Vec<String> = set.into_iter().collect();
        out.sort();
        out
    }

    pub fn read(&self, kind: &str, name: &str) -> Result<(u32, Vec<u8>), String> {
        let list = self
            .packs
            .get(kind)
            .ok_or_else(|| format!("未知包类型: {kind}"))?;
        for (rev, ed) in list.iter().rev() {
            if ed.files.contains_key(name) {
                return Ok((*rev, ed.read_vec(name)?));
            }
        }
        Err(format!("数据包 {kind} 缺少资源: {name}"))
    }

    pub fn read_suffix(&self, kind: &str, suffix: &str) -> Result<(u32, Vec<u8>), String> {
        let list = self
            .packs
            .get(kind)
            .ok_or_else(|| format!("未知包类型: {kind}"))?;
        let alt = format!("/{suffix}");
        for (rev, ed) in list.iter().rev() {
            for k in ed.files.keys() {
                if k == suffix || k.ends_with(&alt) || k.ends_with(suffix) {
                    return Ok((*rev, ed.read_vec(k)?));
                }
            }
        }
        Err(format!("数据包 {kind} 缺少后缀资源: {suffix}"))
    }
}

pub fn read_ndfs_from_zip(
    zip_path: &Path,
    wanted: &[&str],
) -> Result<HashMap<String, String>, String> {
    let f = File::open(zip_path).map_err(|e| format!("打开 base.zip 失败: {e}"))?;
    let mut z = ZipArchive::new(f).map_err(|e| format!("解析 base.zip 失败: {e}"))?;
    let mut map_idx: HashMap<String, (usize, usize)> = HashMap::new();
    for i in 0..z.len() {
        if let Ok(file) = z.by_index(i)
            && let Ok(raw_name) = file.name()
        {
            let name = raw_name.replace('\\', "/");
            if let Some(base) = name.rsplit('/').next() {
                let len = name.len();
                match map_idx.get(base) {
                    Some(&(_, prev_len)) if prev_len <= len => {}
                    _ => {
                        map_idx.insert(base.to_string(), (i, len));
                    }
                }
            }
        }
    }
    let mut out = HashMap::new();
    for &w in wanted {
        let (idx, _) = *map_idx
            .get(w)
            .ok_or_else(|| format!("base.zip 缺少 NDF: {w}"))?;
        let mut entry = z.by_index(idx).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&buf)
            .strip_prefix('\u{feff}')
            .unwrap_or(&String::from_utf8_lossy(&buf))
            .to_string();
        out.insert(w.to_string(), text);
    }
    Ok(out)
}

pub fn read_dic_from_packages(
    packages: &PackageSet,
    name: &str,
) -> Result<HashMap<u64, String>, String> {
    let primary = format!("Localisation/Localisation/Core/{name}");
    let fallback = format!("Localisation/Core/{name}");
    let (_, raw) = packages
        .read("ZZ_1", &primary)
        .or_else(|_| packages.read_suffix("ZZ_1", &fallback))?;
    read_dictionary_bytes(&raw, name)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapEntry {
    pub name: String,
    pub code: String,
    pub mode: String,
    pub zh: String,
}

pub fn extract_maps(game_dir: &Path, packages: &PackageSet) -> Result<Vec<MapEntry>, String> {
    let maps_txt = game_dir.join("MAPS.txt");
    let raw_txt = fs::read_to_string(&maps_txt)
        .map_err(|e| format!("读取 MAPS.txt 失败 ({}): {e}", maps_txt.display()))?;
    let us_dic = read_dic_from_packages(packages, "MAPS-US.dic")?;
    let sc_dic = read_dic_from_packages(packages, "MAPS-SC.dic")?;
    let mut en_to_zh: HashMap<String, String> = HashMap::new();
    for (k, en) in &us_dic {
        if let Some(sc) = sc_dic.get(k)
            && !en.trim().is_empty()
            && !sc.trim().is_empty()
        {
            let key = en.trim().to_ascii_uppercase();
            let sc_t = sc.trim();
            let has_zh = sc_t.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c));
            match en_to_zh.get(&key) {
                Some(prev) if prev.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)) => {}
                None if !has_zh => {
                    en_to_zh.insert(key, sc_t.to_string());
                }
                _ => {
                    en_to_zh.insert(key, sc_t.to_string());
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in raw_txt.strip_prefix('\u{feff}').unwrap_or(&raw_txt).lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let Some(code_idx) = parts.iter().position(|t| t.starts_with('_')) else {
            continue;
        };
        if code_idx == 0 {
            continue;
        }
        let code = parts[code_idx].to_string();
        if !seen.insert(code.clone()) {
            continue;
        }
        let en_name = parts[..code_idx].join(" ");
        let mode = if code.contains("_CONQ") {
            "CONQ"
        } else if code.contains("_DEST") {
            "DEST"
        } else {
            "OTHER"
        }
        .to_string();
        let zh = en_to_zh
            .get(&en_name.to_ascii_uppercase())
            .cloned()
            .unwrap_or_else(|| en_name.clone());
        out.push(MapEntry {
            name: en_name,
            code,
            mode,
            zh,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_9_extracts_real_r217301_base_zip_sample() {
        let zip_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../data/game_archives/r217301/base.zip");
        if !zip_path.is_file() {
            // CI 环境不含 9MB 本地游戏存档时平滑跳过，本机含存档时必须真跑
            return;
        }
        let extracted =
            read_ndfs_from_zip(&zip_path, BASE_NDF_FILES).expect("读取真实 base.zip 失败");
        assert_eq!(extracted.len(), BASE_NDF_FILES.len());
        assert!(
            extracted["TacticalUnits.ndf"].len() > 100_000,
            "TacticalUnits.ndf 内容过短"
        );
        assert!(
            extracted["Divisions.ndf"].len() > 10_000,
            "Divisions.ndf 内容过短"
        );
    }
}
