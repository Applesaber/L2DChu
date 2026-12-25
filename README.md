# L2DChu

基于 AppleChu 的 CHUNITHM Live2D Mod

## 简介

- 让游戏内的角色立绘与头像支持 Live2D 动态显示
- 支持 **独立新建角色** 与 **覆盖既有角色** 两种方式
- 支持用自定义 PNG 作为静态头像

## 快速开始

### 1. 准备工作

- 安装并启用支持本 Mod 的 **AppleChu**。
- 获取 **x86（32 位）** 版 `Live2DCubismCore.dll`：
  - 使用 Release 发布包时已内置，直接解压即可。
  - 自行编译时请从 [Live2D 官网](https://www.live2d.com/sdk/download/native/) 下载 **Cubism SDK for Native**，取出 `Core/dll/windows/x86/Live2DCubismCore.dll`。

### 2. 放置文件

```text
<游戏目录>\bin\mods\
├── l2dchu.dll
├── config\
│   └── L2DChu.toml                 # 全局配置
└── L2DChu\
    ├── runtime\
    │   └── Live2DCubismCore.dll
    └── models\
        └── <你的角色目录>\
            ├── live2d.toml         # 角色配置
            ├── *.model3.json       # 模型文件
            ├── *.moc3 / 贴图 / 动作 ...
            └── avatar.png          # 可选：自定义静态头像
```

### 3. 编写角色配置 `live2d.toml`

**独立新建角色（推荐）**，进游戏后在选人界面对应分组中直接选择：

```toml
[character]
name = "角色名"
sort_name = "キャラクター"
works_name = "Live2D"
# id = 500010                       # 可选，省略时自动分配不冲突 ID
# custom_avatar_png = "avatar.png"  # 搭配下方 avatar_128 = false 使用静态头像

[slots]
body_1080 = true
card_512 = true
avatar_128 = true
```

**覆盖既有角色**，只需填目标角色编号：

```toml
[target]
dds_image_id = 10                   # 或改为 chara_id + variant
```

> 更多构图缩放、动作表情、顶部渐隐等参数见 [examples/model.example.toml](examples/model.example.toml) 与 [examples/L2DChu.example.toml](examples/L2DChu.example.toml)。首次启动后会在模型目录内生成 `.pack\`，手工修改其中的 XML 或 DDS 不会被覆盖

## 自行构建

需要 Rust 工具链及 `i686-pc-windows-msvc` 目标：

```powershell
rustup target add i686-pc-windows-msvc
cargo build --release --target i686-pc-windows-msvc
```

构建产物位于 `target\i686-pc-windows-msvc\release\l2dchu.dll`。

## 常见问题

- **选人界面看不到新建角色**：确认 AppleChu 为 `3.1.0` 版本及以上，可在 `bin\applechu.log` 查看挂载日志
- **角色没有动起来**：确认 `Live2DCubismCore.dll` 是 **x86（32 位）** 版本，或在 `L2DChu.toml` 开启 `verbose = true` 排查
- **头像位置偏高或偏低**：在对应角色的 `live2d.toml` 调整 `[avatar]` 的 `head_zoom` 与 `offset_y`，或改为静态 PNG 头像

## 致谢与许可

- 本项目源码以 **MIT License** 开源。
- 基于 [AppleChu](https://github.com/Applesaber/AppleChu) 运行。
- 感谢某位群友的 SpineMod 灵感
- Live2D Cubism SDK 版权归 **Live2D Inc.** 所有，使用或分发 `Live2DCubismCore.dll` 请遵守 [Live2D Proprietary Software License Agreement](https://www.live2d.com/eula/live2d-proprietary-software-license-agreement_en.html)。
