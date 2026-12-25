//! Live2D D3D9 纯 GPU 渲染器 crate

#![allow(clippy::missing_safety_doc, clippy::missing_transmute_annotations)]

pub mod d3d9_ffi;
pub mod renderer;
pub mod rt_pool;
pub mod shaders;
pub mod texture_loader;

pub use renderer::{BatchGuard, Live2DRenderer};
pub use texture_loader::{load_model_texture, ModelTexture};
