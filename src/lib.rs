//! AppleChu Live2D 立绘 Mod 入口

#![allow(
    clippy::missing_safety_doc,
    clippy::missing_transmute_annotations,
    clippy::manual_c_str_literals
)]

pub mod abi;
pub mod config;
pub mod dds_gen;
pub mod dds_index;
pub mod hooks;
pub mod manager;
pub mod proxy_texture;
pub mod virtual_pack;

use std::ffi::{c_char, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

use crate::abi::{log_info, log_warn, set_host_api, ChuModAPI, ChuModInfo};
use crate::config::{discover_mounts, load_global_config};

static MOD_NAME: &[u8] = b"L2DChu\0";

#[no_mangle]
pub extern "C" fn chumod_name() -> *const c_char {
    MOD_NAME.as_ptr() as *const c_char
}

#[no_mangle]
pub unsafe extern "C" fn chumod_init(_info: *const ChuModInfo, api: *const ChuModAPI) -> i32 {
    if api.is_null() {
        return -1;
    }
    set_host_api(api);

    let Some((game_root, bin_dir)) = resolve_game_dirs() else {
        log_warn("无法解析游戏目录，跳过初始化");
        return 0;
    };
    let mods_dir = bin_dir.join("mods");
    let global = load_global_config(&mods_dir);
    if !global.enabled {
        log_info("L2DChu 已在配置中禁用");
        return 0;
    }

    let (res_root, mounts) = discover_mounts(&mods_dir, &global);
    // 提前创建独立资源目录骨架，便于用户直接放入模型文件夹
    let _ = std::fs::create_dir_all(res_root.join("models"));
    let _ = std::fs::create_dir_all(res_root.join("runtime"));

    let indexed = manager::init_manager(&game_root, &mods_dir, global, res_root, mounts);
    if indexed == 0 {
        log_info("未发现已挂载且匹配游戏 DDS 的 Live2D 模型，保持静默待机");
        return 0;
    }

    let api_ref = &*api;
    if let Some(reg_present) = api_ref.register_present_callback {
        if reg_present(Some(manager::on_present)) != 0 {
            log_warn("注册 AppleChu Present 回调失败");
        }
    }
    if let Some(reg_reset) = api_ref.register_reset_callback {
        if reg_reset(Some(manager::on_reset)) != 0 {
            log_warn("注册 AppleChu Reset 回调失败");
        }
    }

    hooks::try_install_d3dx_hooks();
    log_info("L2DChu 初始化完成");
    0
}

#[no_mangle]
pub unsafe extern "C" fn chumod_shutdown() {
    manager::shutdown_manager();
    log_info("L2DChu 已卸载");
}

/// 从当前进程 exe（<game_root>\bin\chusanApp.exe）反推 game_root 与 bin 目录
fn resolve_game_dirs() -> Option<(PathBuf, PathBuf)> {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    buf.truncate(len as usize);
    let exe_path = PathBuf::from(OsString::from_wide(&buf));
    let bin_dir = exe_path.parent()?.to_path_buf();
    let game_root = bin_dir.parent().unwrap_or(&bin_dir).to_path_buf();
    Some((game_root, bin_dir))
}
