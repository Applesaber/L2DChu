//! `.model3.json` 解析与模型附属文件定位

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Model3Json {
    #[serde(default)]
    pub version: u32,
    pub file_references: FileReferences,
    #[serde(default)]
    pub groups: Vec<ModelGroup>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct FileReferences {
    pub moc: String,
    #[serde(default)]
    pub textures: Vec<String>,
    pub physics: Option<String>,
    pub pose: Option<String>,
    #[serde(default)]
    pub expressions: Vec<ExpressionRef>,
    #[serde(default)]
    pub motions: HashMap<String, Vec<MotionRef>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ExpressionRef {
    pub name: String,
    pub file: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MotionRef {
    pub file: String,
    #[serde(default)]
    pub fade_in_time: Option<f32>,
    #[serde(default)]
    pub fade_out_time: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ModelGroup {
    pub target: String,
    pub name: String,
    #[serde(default)]
    pub ids: Vec<String>,
}

/// 解析相对模型目录的资源路径，兼容贴图被扁平化放在根目录或 textures 子目录的情况
pub fn resolve_asset_path(base_dir: &Path, rel: &str) -> Option<PathBuf> {
    let direct = base_dir.join(rel);
    if direct.is_file() {
        return Some(direct);
    }
    let file_name = Path::new(rel).file_name()?;
    let flat = base_dir.join(file_name);
    if flat.is_file() {
        return Some(flat);
    }
    let in_textures = base_dir.join("textures").join(file_name);
    if in_textures.is_file() {
        return Some(in_textures);
    }
    None
}

/// 查找目录下第一个 `.model3.json` 文件以支持配置中省略 model_json 字段
pub fn discover_model_json(dir: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with(".model3.json"))
        })
        .collect();
    entries.sort();
    entries.into_iter().next()
}

/// 当 `.model3.json` 未登记动作列表时，按文件名启发式寻找待机动作文件
pub fn discover_idle_motion(dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    collect_motions(dir, &mut candidates);
    let motions_sub = dir.join("motions");
    if motions_sub.is_dir() {
        collect_motions(&motions_sub, &mut candidates);
    }
    candidates.sort();
    if let Some(preferred) = candidates.iter().find(|p| {
        let lower = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        lower.contains("idle") || lower.contains("待机") || lower.contains("wait")
    }) {
        return Some(preferred.clone());
    }
    candidates.into_iter().next()
}

fn collect_motions(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".motion3.json"))
        {
            out.push(path);
        }
    }
}
