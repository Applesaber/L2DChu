//! `.pose3.json` 部件互斥显示与平滑渐隐

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Pose3Json {
    #[serde(default = "default_fade")]
    fade_in_time: f32,
    #[serde(default)]
    groups: Vec<Vec<RawPosePart>>,
}

fn default_fade() -> f32 {
    0.5
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPosePart {
    id: String,
    #[serde(default)]
    link: Vec<String>,
}

struct PosePart {
    part_index: usize,
    link_indices: Vec<usize>,
}

pub struct PoseRig {
    fade_in_time: f32,
    groups: Vec<Vec<PosePart>>,
}

impl PoseRig {
    pub fn load_from_path(path: &Path, part_map: &HashMap<String, usize>) -> Result<Self, String> {
        let bytes =
            fs::read(path).map_err(|e| format!("读取 Pose 失败 {}: {e}", path.display()))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("Pose 文件非 UTF-8 {}: {e}", path.display()))?;
        let raw: Pose3Json = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("解析 Pose JSON 失败 {}: {e}", path.display()))?;

        let mut groups = Vec::new();
        for g in raw.groups {
            let mut compiled = Vec::new();
            for p in g {
                let Some(&part_index) = part_map.get(&p.id) else {
                    continue;
                };
                let link_indices = p
                    .link
                    .iter()
                    .filter_map(|id| part_map.get(id).copied())
                    .collect();
                compiled.push(PosePart {
                    part_index,
                    link_indices,
                });
            }
            if !compiled.is_empty() {
                groups.push(compiled);
            }
        }

        Ok(Self {
            fade_in_time: raw.fade_in_time.max(0.001),
            groups,
        })
    }

    /// 首次加载模型时立即收敛互斥组透明度，避免首帧出现多套手臂重叠
    pub fn initialize(&self, parts: &mut [f32]) {
        for group in &self.groups {
            for (i, part) in group.iter().enumerate() {
                let op = if i == 0 { 1.0 } else { 0.0 };
                if let Some(slot) = parts.get_mut(part.part_index) {
                    *slot = op;
                }
                for &link_idx in &part.link_indices {
                    if let Some(slot) = parts.get_mut(link_idx) {
                        *slot = op;
                    }
                }
            }
        }
    }

    /// 维持每组首个可见部件完全不透明，其余同组部件淡出并同步联动子部件透明度
    pub fn update(&self, dt: f32, parts: &mut [f32]) {
        const EPSILON: f32 = 0.001;
        for group in &self.groups {
            let mut visible_idx = 0usize;
            for (i, part) in group.iter().enumerate() {
                if parts.get(part.part_index).copied().unwrap_or(0.0) > EPSILON {
                    visible_idx = i;
                    break;
                }
            }

            let visible_part = group[visible_idx].part_index;
            let cur = parts.get(visible_part).copied().unwrap_or(1.0);
            let new_opacity = (cur + dt / self.fade_in_time).min(1.0);
            if let Some(slot) = parts.get_mut(visible_part) {
                *slot = new_opacity;
            }

            for (i, part) in group.iter().enumerate() {
                if i == visible_idx {
                    continue;
                }
                if let Some(slot) = parts.get_mut(part.part_index) {
                    let next = if new_opacity > 0.5 {
                        (*slot - dt / self.fade_in_time).max(0.0)
                    } else {
                        ((1.0 - new_opacity) * 0.5).min(*slot)
                    };
                    *slot = next;
                }
            }

            for part in group {
                let opacity = parts.get(part.part_index).copied().unwrap_or(0.0);
                for &link_idx in &part.link_indices {
                    if let Some(slot) = parts.get_mut(link_idx) {
                        *slot = opacity;
                    }
                }
            }
        }
    }
}
