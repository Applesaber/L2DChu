//! `.exp3.json` 表情解析与混合

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Exp3Json {
    #[serde(default)]
    parameters: Vec<RawExpParam>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawExpParam {
    id: String,
    value: f32,
    #[serde(default = "default_add")]
    blend: String,
}

fn default_add() -> String {
    "Add".to_owned()
}

#[derive(Clone, Copy, Debug)]
enum BlendKind {
    Add,
    Multiply,
    Overwrite,
}

#[derive(Clone, Debug)]
struct CompiledExpParam {
    index: usize,
    value: f32,
    blend: BlendKind,
}

#[derive(Clone, Debug)]
pub struct Expression {
    params: Vec<CompiledExpParam>,
}

impl Expression {
    pub fn load_from_path(path: &Path, param_map: &HashMap<String, usize>) -> Result<Self, String> {
        let bytes =
            fs::read(path).map_err(|e| format!("读取表情文件失败 {}: {e}", path.display()))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("表情文件非 UTF-8 {}: {e}", path.display()))?;
        let raw: Exp3Json = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("解析表情 JSON 失败 {}: {e}", path.display()))?;

        let mut params = Vec::new();
        for p in raw.parameters {
            let Some(&index) = param_map.get(&p.id) else {
                continue;
            };
            let blend = match p.blend.as_str() {
                "Multiply" => BlendKind::Multiply,
                "Overwrite" => BlendKind::Overwrite,
                _ => BlendKind::Add,
            };
            params.push(CompiledExpParam {
                index,
                value: p.value,
                blend,
            });
        }

        Ok(Self { params })
    }

    pub fn apply(&self, values: &mut [f32], mins: &[f32], maxs: &[f32], weight: f32) {
        let w = weight.clamp(0.0, 1.0);
        for p in &self.params {
            let Some(slot) = values.get_mut(p.index) else {
                continue;
            };
            let next = match p.blend {
                BlendKind::Add => *slot + p.value * w,
                BlendKind::Multiply => *slot * (1.0 + (p.value - 1.0) * w),
                BlendKind::Overwrite => *slot * (1.0 - w) + p.value * w,
            };
            *slot = next.clamp(mins[p.index], maxs[p.index]);
        }
    }
}
