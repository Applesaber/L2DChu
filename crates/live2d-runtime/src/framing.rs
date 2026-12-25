//! 模型取景与投影矩阵构建（支持大立绘与小头像头部自动框选）

#[derive(Clone, Copy, Debug)]
pub struct Bounds2D {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl Bounds2D {
    pub fn empty() -> Self {
        Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        }
    }

    pub fn include(&mut self, x: f32, y: f32) {
        if x < self.min_x {
            self.min_x = x;
        }
        if x > self.max_x {
            self.max_x = x;
        }
        if y < self.min_y {
            self.min_y = y;
        }
        if y > self.max_y {
            self.max_y = y;
        }
    }

    pub fn is_valid(&self) -> bool {
        self.max_x > self.min_x + 1e-4 && self.max_y > self.min_y + 1e-4
    }

    pub fn width(&self) -> f32 {
        (self.max_x - self.min_x).max(1e-4)
    }

    pub fn height(&self) -> f32 {
        (self.max_y - self.min_y).max(1e-4)
    }

    pub fn center(&self) -> (f32, f32) {
        (
            0.5 * (self.min_x + self.max_x),
            0.5 * (self.min_y + self.max_y),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FramingParams {
    pub scale: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub avatar_mode: bool,
    pub auto_head: bool,
    pub head_zoom: f32,
    pub top_fade: f32,
}

impl Default for FramingParams {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            avatar_mode: false,
            auto_head: true,
            head_zoom: 1.0,
            top_fade: 0.08,
        }
    }
}

/// 根据模型包围盒、头部包围盒与目标尺寸生成行主序 4x4 正交投影矩阵（适配 HLSL `mul(float4(pos,0,1), projectMatrix)`）
pub fn build_projection_matrix(
    body_bounds: Bounds2D,
    head_bounds: Option<Bounds2D>,
    target_w: u32,
    target_h: u32,
    params: FramingParams,
) -> [f32; 16] {
    let pad = 0.02f32;
    let aspect = (target_w.max(1) as f32) / (target_h.max(1) as f32);

    let (mut cx, mut cy, mut fit_scale) = if params.avatar_mode && params.auto_head {
        if let Some(hb) = head_bounds.filter(|b| b.is_valid()) {
            let (hx, hy) = hb.center();
            let sx = (2.0 * (1.0 - pad)) / hb.width();
            let sy = (2.0 * (1.0 - pad)) / hb.height();
            let base = sx.min(sy) * params.head_zoom.max(0.1);
            (hx, hy, base)
        } else {
            // 无明显头部命名部件时，取模型上部中心区域作为头像取景兜底
            let (bx, _) = body_bounds.center();
            let top_y = body_bounds.min_y + body_bounds.height() * 0.78;
            let sy = (2.0 * (1.0 - pad)) / (body_bounds.height() * 0.36);
            (bx, top_y, sy * params.head_zoom.max(0.1))
        }
    } else {
        let (bx, by) = body_bounds.center();
        let sx = (2.0 * (1.0 - pad)) / body_bounds.width();
        let sy = (2.0 * (1.0 - pad)) / body_bounds.height();
        (bx, by, sx.min(sy))
    };

    fit_scale *= params.scale.max(0.05);
    cx -= params.offset_x * body_bounds.width();
    cy += params.offset_y * body_bounds.height();

    // 等比缩放到目标画布宽高比，同时补偿 D3D9 渲染目标半像素偏移避免模糊
    let sx = fit_scale / aspect;
    let sy = fit_scale;
    let half_px_x = -1.0 / (target_w.max(1) as f32);
    let half_px_y = 1.0 / (target_h.max(1) as f32);
    let tx = -cx * sx + half_px_x;
    let ty = -cy * sy + half_px_y;

    // 行主序矩阵：mul(float4(x, y, 0, 1), M) => (x*sx + tx, y*sy + ty, 0, 1)
    [
        sx, 0.0, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, tx, ty, 0.0, 1.0,
    ]
}

/// 根据 Drawable ID 或 Part ID 启发式识别头部相关网格（用于小头像自动框选）
pub fn is_head_related_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "head", "face", "eye", "brow", "mouth", "nose", "cheek", "ear", "hair", "bang", "lip",
        "头", "脸", "眼", "眉", "嘴", "鼻", "耳", "发", "刘海", "颜", "顔", "目", "口", "髪",
    ];
    KEYWORDS.iter().any(|k| lower.contains(k))
}
