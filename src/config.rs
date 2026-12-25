//! 全局配置与独立资源目录挂载发现
//!
//! 资源放在 <游戏bin>\mods\L2DChu\models\<自定义目录名>\live2d.toml：
//! - 写 [character] 即可在 mods 目录内生成并虚拟挂载独立新角色，不覆盖原版角色也不触碰 option\
//! - 写 [target] 则可把模型挂到既有游戏角色立绘上

use std::fs;
use std::path::{Path, PathBuf};

use live2d_runtime::framing::FramingParams;
use live2d_runtime::model_json::discover_model_json;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct GlobalConfig {
    pub enabled: bool,
    pub default_fps: u32,
    pub max_texture_size: u32,
    pub frame_budget_ms: f64,
    pub idle_unload_secs: f64,
    pub resource_dir: String,
    pub verbose: bool,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_fps: 60,
            max_texture_size: 2048,
            frame_budget_ms: 1.5,
            idle_unload_secs: 60.0,
            resource_dir: "L2DChu".to_owned(),
            verbose: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(default)]
pub struct TargetSpec {
    pub dds_image_id: Option<u32>,
    pub chara_id: Option<u32>,
    pub variant: Option<u32>,
}

/// 独立新建角色定义（动态分配无冲突的虚拟 option\Axxx 包，绝不碰 A000/A001 及真实磁盘包）
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct CharacterSpec {
    pub id: Option<u32>,
    pub name: String,
    pub sort_name: Option<String>,
    pub works_id: Option<u32>,
    pub works_name: String,
    pub works_sort_name: Option<String>,
    pub illustrator: String,
    pub pack_name: Option<String>,
    pub custom_body_png: Option<String>,
    pub custom_card_png: Option<String>,
    pub custom_avatar_png: Option<String>,
}

impl Default for CharacterSpec {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            sort_name: None,
            works_id: None,
            works_name: "Live2D".to_owned(),
            works_sort_name: None,
            illustrator: "Live2D".to_owned(),
            pack_name: None,
            custom_body_png: None,
            custom_card_png: None,
            custom_avatar_png: None,
        }
    }
}

/// 槽位级 Live2D 开关：关闭某槽位（如 avatar_128=false）时保留静态自定义 DDS
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct SlotsSpec {
    pub body_1080: bool,
    pub card_512: bool,
    pub avatar_128: bool,
}

impl Default for SlotsSpec {
    fn default() -> Self {
        Self {
            body_1080: true,
            card_512: true,
            avatar_128: true,
        }
    }
}

impl SlotsSpec {
    pub fn is_enabled(&self, size_index: u8) -> bool {
        match size_index {
            0 => self.body_1080,
            1 => self.card_512,
            2 => self.avatar_128,
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(default)]
pub struct ModelSpec {
    pub model_json: Option<String>,
    pub motion: Option<String>,
    pub motion_group: Option<String>,
    pub expression: Option<String>,
    pub fps: Option<u32>,
    pub max_texture_size: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct BodyViewSpec {
    pub scale: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub top_fade: f32,
}

impl Default for BodyViewSpec {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            top_fade: 0.08,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AvatarViewSpec {
    pub auto_head: bool,
    pub scale: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub head_zoom: f32,
}

impl Default for AvatarViewSpec {
    fn default() -> Self {
        Self {
            auto_head: true,
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            head_zoom: 1.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(default)]
struct RawMountToml {
    target: TargetSpec,
    character: Option<CharacterSpec>,
    slots: SlotsSpec,
    model: ModelSpec,
    body: BodyViewSpec,
    avatar: AvatarViewSpec,
}

#[derive(Clone, Debug)]
pub struct ModelMountConfig {
    pub name: String,
    pub model_dir: PathBuf,
    pub model_json_path: PathBuf,
    pub target: TargetSpec,
    pub character: Option<CharacterSpec>,
    pub slots: SlotsSpec,
    pub motion: Option<String>,
    pub motion_group: Option<String>,
    pub expression: Option<String>,
    pub fps: u32,
    pub max_texture_size: u32,
    pub body: BodyViewSpec,
    pub avatar: AvatarViewSpec,
}

impl ModelMountConfig {
    pub fn framing_for_size(&self, width: u32) -> FramingParams {
        let is_avatar = width <= 192;
        if is_avatar {
            FramingParams {
                scale: self.avatar.scale,
                offset_x: self.avatar.offset_x,
                offset_y: self.avatar.offset_y,
                avatar_mode: true,
                auto_head: self.avatar.auto_head,
                head_zoom: self.avatar.head_zoom,
                top_fade: 0.0,
            }
        } else {
            FramingParams {
                scale: self.body.scale,
                offset_x: self.body.offset_x,
                offset_y: self.body.offset_y,
                avatar_mode: false,
                auto_head: false,
                head_zoom: 1.0,
                top_fade: self.body.top_fade,
            }
        }
    }
}

pub fn load_global_config(mods_dir: &Path) -> GlobalConfig {
    let path = mods_dir.join("config").join("L2DChu.toml");
    let Ok(text) = fs::read_to_string(&path) else {
        return GlobalConfig::default();
    };
    toml::from_str::<GlobalConfig>(text.trim_start_matches('\u{feff}')).unwrap_or_default()
}

/// 扫描 `<mods_dir>/<resource_dir>/models/*` 发现所有带 live2d.toml 的模型挂载项
pub fn discover_mounts(mods_dir: &Path, global: &GlobalConfig) -> (PathBuf, Vec<ModelMountConfig>) {
    let res_root = mods_dir.join(&global.resource_dir);
    let models_dir = res_root.join("models");
    let mut mounts = Vec::new();

    let Ok(rd) = fs::read_dir(&models_dir) else {
        return (res_root, mounts);
    };

    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let cfg_path = dir.join("live2d.toml");
        if !cfg_path.is_file() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&cfg_path) else {
            continue;
        };
        let Ok(mut raw) = toml::from_str::<RawMountToml>(text.trim_start_matches('\u{feff}'))
        else {
            continue;
        };
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_owned();

        let character = raw.character.take().map(|mut c| {
            if c.id == Some(0) {
                c.id = None;
            }
            if c.name.trim().is_empty() {
                c.name = name.clone();
            }
            if raw.target.dds_image_id.is_none() {
                raw.target.dds_image_id = c.id;
            }
            c
        });

        if character.is_none() && raw.target.dds_image_id.is_none() && raw.target.chara_id.is_none()
        {
            continue;
        }
        let model_json_path = match raw.model.model_json.as_deref().filter(|s| !s.is_empty()) {
            Some(rel) => {
                let p = dir.join(rel);
                if p.is_file() {
                    p
                } else {
                    continue;
                }
            }
            None => match discover_model_json_shallow(&dir) {
                Some(p) => p,
                None => continue,
            },
        };

        mounts.push(ModelMountConfig {
            name,
            model_dir: dir,
            model_json_path,
            target: raw.target,
            character,
            slots: raw.slots,
            motion: raw.model.motion,
            motion_group: raw.model.motion_group,
            expression: raw.model.expression,
            fps: raw.model.fps.unwrap_or(global.default_fps),
            max_texture_size: raw
                .model
                .max_texture_size
                .unwrap_or(global.max_texture_size),
            body: raw.body,
            avatar: raw.avatar,
        });
    }

    (res_root, mounts)
}

/// 根目录找不到 `.model3.json` 时向下扫描一层子目录（跳过隐藏目录如 `.pack`），
/// 让用户可以直接把导出的模型子文件夹放进 `models\<角色名>\` 而无需扁平化
fn discover_model_json_shallow(dir: &Path) -> Option<PathBuf> {
    if let Some(p) = discover_model_json(dir) {
        return Some(p);
    }
    let mut subdirs: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    subdirs.sort();
    for sub in subdirs {
        if let Some(p) = discover_model_json(&sub) {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_custom_named_model_folder_mounted_to_dds_image() {
        let dir = std::env::temp_dir().join(format!("l2dchu-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let model_dir = dir.join("L2DChu").join("models").join("my_custom_rei");
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("rei.model3.json"), "{}").unwrap();
        fs::write(
            model_dir.join("live2d.toml"),
            "[target]\ndds_image_id = 10\n[body]\nscale = 1.15\n",
        )
        .unwrap();

        let global = GlobalConfig::default();
        let (_, mounts) = discover_mounts(&dir, &global);
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].name, "my_custom_rei");
        assert_eq!(mounts[0].target.dds_image_id, Some(10));
        assert!((mounts[0].body.scale - 1.15).abs() < 1e-4);
        assert!(mounts[0].model_json_path.ends_with("rei.model3.json"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_standalone_character_with_slots_and_auto_pack_name() {
        let dir =
            std::env::temp_dir().join(format!("l2dchu-chara-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let model_dir = dir.join("L2DChu").join("models").join("rei");
        fs::create_dir_all(model_dir.join("runtime")).unwrap();
        fs::write(model_dir.join("runtime").join("rei.model3.json"), "{}").unwrap();
        fs::write(
            model_dir.join("live2d.toml"),
            "[character]\nid = 500010\nname = \"玲\"\n[slots]\navatar_128 = false\n",
        )
        .unwrap();

        let global = GlobalConfig::default();
        let (_, mounts) = discover_mounts(&dir, &global);
        assert_eq!(mounts.len(), 1);
        let chara = mounts[0].character.as_ref().expect("应解析 [character]");
        assert_eq!(chara.id, Some(500010));
        assert_eq!(chara.pack_name, None);
        assert_eq!(mounts[0].target.dds_image_id, Some(500010));
        assert!(mounts[0].slots.is_enabled(0));
        assert!(mounts[0].slots.is_enabled(1));
        assert!(!mounts[0].slots.is_enabled(2));
        assert!(mounts[0].model_json_path.ends_with("rei.model3.json"));

        let _ = fs::remove_dir_all(&dir);
    }
}
