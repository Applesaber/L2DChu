//! 游戏角色 DDS 索引表（同时覆盖本体 data\A000 与追加 option\A*）
//!
//! 仅对已挂载 Live2D 的目标角色计算 DDS 内容哈希，避免全量扫盘拖慢游戏启动

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{ModelMountConfig, SlotsSpec, TargetSpec};

#[derive(Clone, Debug)]
pub struct DdsTarget {
    pub mount_index: usize,
    pub dds_image_id: u32,
    pub size_index: u8,
    pub width: u32,
    pub height: u32,
    pub file_name: String,
    pub hash: u64,
}

#[derive(Default)]
pub struct DdsIndex {
    // 键为 (width, height, payload_fnv1a64)：chusanApp.exe 在调 D3DX 前会原地改写 128 字节 DDS 头中的 dwMipMapCount
    by_payload: HashMap<(u32, u32, u64), DdsTarget>,
    by_name: HashMap<String, DdsTarget>,
}

impl DdsIndex {
    /// 根据已挂载配置定位游戏目录与虚拟角色包中的对应 DDS 并建立 O(1) 哈希索引
    pub fn build(
        game_root: &Path,
        extra_dds_roots: &[PathBuf],
        mounts: &[ModelMountConfig],
    ) -> Self {
        let mut index = Self::default();
        if mounts.is_empty() {
            return index;
        }

        let mut roots = collect_dds_image_roots(game_root);
        for extra in extra_dds_roots {
            if extra.is_dir() {
                roots.push(extra.clone());
            }
        }
        for (mount_index, mount) in mounts.iter().enumerate() {
            let folder_names = candidate_dds_folders(&mount.target);
            let mut matched_any = false;
            for root in &roots {
                for folder in &folder_names {
                    let dir = root.join(folder);
                    if dir.is_dir() {
                        index.register_folder(&dir, mount_index, &mount.target, &mount.slots);
                        matched_any = true;
                    }
                }
            }

            // 若按 ddsImage 文件夹名未直接命中，则按 chara_id + variant 文件名回退扫描
            if !matched_any {
                if let Some(chara_id) = mount.target.chara_id {
                    let variant = mount.target.variant.unwrap_or(0);
                    let prefix = format!("CHU_UI_Character_{chara_id:04}_{variant:02}_");
                    for root in &roots {
                        index.scan_root_by_prefix(root, &prefix, mount_index, &mount.slots);
                    }
                }
            }
        }
        index
    }

    pub fn len(&self) -> usize {
        self.by_payload.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_payload.is_empty()
    }

    pub fn entries(&self) -> impl Iterator<Item = &DdsTarget> {
        self.by_payload.values()
    }

    pub fn match_memory(&self, bytes: &[u8]) -> Option<&DdsTarget> {
        let (width, height) = parse_dds_dimensions(bytes)?;
        let h = fnv1a_64(&bytes[128..]);
        self.by_payload.get(&(width, height, h))
    }

    pub fn match_file_path(&self, path: &str) -> Option<&DdsTarget> {
        let name = path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(path)
            .to_ascii_lowercase();
        self.by_name.get(&name)
    }

    fn register_folder(
        &mut self,
        dir: &Path,
        mount_index: usize,
        target: &TargetSpec,
        slots: &SlotsSpec,
    ) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let folder_id = dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("ddsImage"))
            .and_then(|s| s.parse::<u32>().ok())
            .or(target.dds_image_id)
            .unwrap_or(0);

        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !file_name.to_ascii_lowercase().ends_with(".dds") {
                continue;
            }
            self.register_dds_file(&path, file_name, folder_id, mount_index, slots);
        }
    }

    fn scan_root_by_prefix(
        &mut self,
        root: &Path,
        prefix: &str,
        mount_index: usize,
        slots: &SlotsSpec,
    ) {
        let Ok(rd) = fs::read_dir(root) else {
            return;
        };
        let prefix_lower = prefix.to_ascii_lowercase();
        for entry in rd.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let folder_id = dir
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("ddsImage"))
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let Ok(files) = fs::read_dir(&dir) else {
                continue;
            };
            for f in files.flatten() {
                let p = f.path();
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.to_ascii_lowercase().starts_with(&prefix_lower)
                    && name.to_ascii_lowercase().ends_with(".dds")
                {
                    self.register_dds_file(&p, name, folder_id, mount_index, slots);
                }
            }
        }
    }

    fn register_dds_file(
        &mut self,
        path: &Path,
        file_name: &str,
        dds_image_id: u32,
        mount_index: usize,
        slots: &SlotsSpec,
    ) {
        let Ok(bytes) = fs::read(path) else {
            return;
        };
        let Some((width, height)) = parse_dds_dimensions(&bytes) else {
            return;
        };
        let size_index = parse_size_index(file_name).unwrap_or(if width <= 192 {
            2
        } else if width <= 512 {
            1
        } else {
            0
        });
        // 被 [slots] 关闭的尺寸不入索引，让游戏直接显示静态或自定义 DDS
        if !slots.is_enabled(size_index) {
            return;
        }
        // 仅对 128 字节 DDS 头之后的像素载荷计算哈希，规避游戏加载器原地改写 header 字段导致失配
        let hash = fnv1a_64(&bytes[128..]);
        let entry = DdsTarget {
            mount_index,
            dds_image_id,
            size_index,
            width,
            height,
            file_name: file_name.to_owned(),
            hash,
        };
        self.by_payload.insert((width, height, hash), entry.clone());
        self.by_name.insert(file_name.to_ascii_lowercase(), entry);
    }
}

fn collect_dds_image_roots(game_root: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let data_a000 = game_root.join("data").join("A000").join("ddsImage");
    if data_a000.is_dir() {
        roots.push(data_a000);
    }
    let option_dir = game_root.join("option");
    if let Ok(rd) = fs::read_dir(&option_dir) {
        let mut packs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        packs.sort();
        for pack in packs {
            let d = pack.join("ddsImage");
            if d.is_dir() {
                roots.push(d);
            }
        }
    }
    roots
}

fn candidate_dds_folders(target: &TargetSpec) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(id) = target.dds_image_id {
        out.push(format!("ddsImage{id:06}"));
    }
    if let Some(chara_id) = target.chara_id {
        let variant = target.variant.unwrap_or(0);
        // CHUNITHM 常规编号规则：ddsImage = charaId * 10 + variant（如 0001_00 -> 000010）
        if let Some(derived) = chara_id
            .checked_mul(10)
            .and_then(|v| v.checked_add(variant))
        {
            let name = format!("ddsImage{derived:06}");
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn parse_size_index(file_name: &str) -> Option<u8> {
    let stem = file_name
        .strip_suffix(".dds")
        .or_else(|| file_name.strip_suffix(".DDS"))?;
    let tail = stem.rsplit('_').next()?;
    tail.parse::<u8>().ok()
}

pub fn parse_dds_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 128 || &bytes[..4] != b"DDS " {
        return None;
    }
    let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    let width = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AvatarViewSpec, BodyViewSpec};

    #[test]
    fn builds_index_and_matches_mutated_dds_header() {
        let game_root =
            std::env::temp_dir().join(format!("l2dchu-dds-index-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&game_root);
        let dds_dir = game_root
            .join("data")
            .join("A000")
            .join("ddsImage")
            .join("ddsImage000010");
        fs::create_dir_all(&dds_dir).unwrap();
        fs::write(
            dds_dir.join("CHU_UI_Character_0001_00_00.dds"),
            crate::dds_gen::make_unique_placeholder_dds(10, 0, 1080, 1080),
        )
        .unwrap();
        fs::write(
            dds_dir.join("CHU_UI_Character_0001_00_01.dds"),
            crate::dds_gen::make_unique_placeholder_dds(10, 1, 512, 512),
        )
        .unwrap();
        let avatar_dds = crate::dds_gen::make_unique_placeholder_dds(10, 2, 128, 128);
        fs::write(dds_dir.join("CHU_UI_Character_0001_00_02.dds"), &avatar_dds).unwrap();

        let mount = ModelMountConfig {
            name: "test_shizuma".to_owned(),
            model_dir: PathBuf::new(),
            model_json_path: PathBuf::new(),
            target: TargetSpec {
                dds_image_id: Some(10),
                chara_id: None,
                variant: None,
            },
            character: None,
            slots: SlotsSpec::default(),
            motion: None,
            motion_group: None,
            expression: None,
            fps: 60,
            max_texture_size: 2048,
            body: BodyViewSpec::default(),
            avatar: AvatarViewSpec::default(),
        };
        let index = DdsIndex::build(&game_root, &[], &[mount]);
        assert_eq!(
            index.len(),
            3,
            "ddsImage000010 应索引出 1080/512/128 三张立绘"
        );
        let t0 = index
            .match_file_path("CHU_UI_Character_0001_00_00.dds")
            .expect("应匹配 1080 大立绘");
        assert_eq!((t0.width, t0.height, t0.size_index), (1080, 1080, 0));
        let t2 = index
            .match_file_path("CHU_UI_Character_0001_00_02.dds")
            .expect("应匹配 128 头像");
        assert_eq!((t2.width, t2.height, t2.size_index), (128, 128, 2));

        // 模拟 chusanApp.exe 原地改写 DDS 头中 dwMipMapCount(1 -> 9)，载荷哈希仍应精确命中
        let mut mutated = avatar_dds;
        mutated[0x1C..0x20].copy_from_slice(&9u32.to_le_bytes());
        let hit = index
            .match_memory(&mutated)
            .expect("改写 DDS 头 mip 字段后仍应通过像素载荷哈希命中");
        assert_eq!(hit.size_index, 2);

        let _ = fs::remove_dir_all(&game_root);
    }

    #[test]
    fn slots_filter_skips_disabled_avatar_slot() {
        let dir = std::env::temp_dir().join(format!("l2dchu-slots-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pack_dir = dir.join(".pack");
        let chara = crate::config::CharacterSpec {
            id: Some(500010),
            name: "玲".to_owned(),
            ..Default::default()
        };
        let dds_root =
            crate::virtual_pack::ensure_pack_files(&dir, &pack_dir, &chara, 500010, 9900, true)
                .expect("生成虚拟包");

        let mount = ModelMountConfig {
            name: "rei".to_owned(),
            model_dir: dir.clone(),
            model_json_path: PathBuf::new(),
            target: TargetSpec {
                dds_image_id: Some(500010),
                chara_id: None,
                variant: None,
            },
            character: Some(chara),
            slots: SlotsSpec {
                body_1080: true,
                card_512: true,
                avatar_128: false,
            },
            motion: None,
            motion_group: None,
            expression: None,
            fps: 60,
            max_texture_size: 2048,
            body: BodyViewSpec::default(),
            avatar: AvatarViewSpec::default(),
        };

        let index = DdsIndex::build(&dir, &[dds_root], &[mount]);
        assert_eq!(index.len(), 2, "关闭 avatar_128 后仅索引 1080 与 512");
        assert!(index
            .match_file_path("CHU_UI_Character_50001_00_00.dds")
            .is_some());
        assert!(index
            .match_file_path("CHU_UI_Character_50001_00_01.dds")
            .is_some());
        assert!(index
            .match_file_path("CHU_UI_Character_50001_00_02.dds")
            .is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
