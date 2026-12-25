//! `.physics3.json` 摆锤物理系统求解器
//!
//! 复现 Cubism 3/4/5 物理规范：输入归一化 → 固定步长更新多质点摆链 → 输出加权回写参数

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Physics3Json {
    #[serde(default)]
    meta: PhysicsMeta,
    #[serde(default)]
    physics_settings: Vec<RawPhysicsSetting>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PhysicsMeta {
    #[serde(default)]
    fps: f32,
    #[serde(default)]
    effective_forces: EffectiveForces,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EffectiveForces {
    #[serde(default = "default_gravity")]
    gravity: Vec2Json,
    #[serde(default)]
    wind: Vec2Json,
}

impl Default for EffectiveForces {
    fn default() -> Self {
        Self {
            gravity: default_gravity(),
            wind: Vec2Json { x: 0.0, y: 0.0 },
        }
    }
}

fn default_gravity() -> Vec2Json {
    Vec2Json { x: 0.0, y: -1.0 }
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Vec2Json {
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPhysicsSetting {
    #[serde(default)]
    input: Vec<RawInput>,
    #[serde(default)]
    output: Vec<RawOutput>,
    #[serde(default)]
    vertices: Vec<RawVertex>,
    #[serde(default)]
    normalization: RawNormalization,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTargetRef {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawInput {
    source: RawTargetRef,
    weight: f32,
    #[serde(rename = "Type")]
    kind: String,
    #[serde(default)]
    reflect: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawOutput {
    destination: RawTargetRef,
    vertex_index: usize,
    scale: f32,
    weight: f32,
    #[serde(rename = "Type")]
    kind: String,
    #[serde(default)]
    reflect: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawVertex {
    position: Vec2Json,
    mobility: f32,
    delay: f32,
    acceleration: f32,
    radius: f32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawNormalization {
    position: NormRange,
    angle: NormRange,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct NormRange {
    minimum: f32,
    default: f32,
    maximum: f32,
}

impl Default for NormRange {
    fn default() -> Self {
        Self {
            minimum: -10.0,
            default: 0.0,
            maximum: 10.0,
        }
    }
}

#[derive(Clone, Copy)]
enum AxisKind {
    X,
    Y,
    Angle,
}

struct PhysicsInput {
    param_index: usize,
    weight: f32,
    kind: AxisKind,
    reflect: bool,
}

struct PhysicsOutput {
    param_index: usize,
    vertex_index: usize,
    scale: f32,
    weight: f32,
    kind: AxisKind,
    reflect: bool,
}

struct Particle {
    initial_x: f32,
    initial_y: f32,
    pos_x: f32,
    pos_y: f32,
    last_x: f32,
    last_y: f32,
    vel_x: f32,
    vel_y: f32,
    force_x: f32,
    force_y: f32,
    mobility: f32,
    delay: f32,
    acceleration: f32,
    radius: f32,
}

struct SubRig {
    inputs: Vec<PhysicsInput>,
    outputs: Vec<PhysicsOutput>,
    particles: Vec<Particle>,
    norm_pos: NormRange,
    norm_angle: NormRange,
}

pub struct PhysicsRig {
    gravity: (f32, f32),
    wind: (f32, f32),
    step_dt: f32,
    accumulator: f32,
    rigs: Vec<SubRig>,
}

impl PhysicsRig {
    pub fn load_from_path(path: &Path, param_map: &HashMap<String, usize>) -> Result<Self, String> {
        let bytes =
            fs::read(path).map_err(|e| format!("读取物理配置失败 {}: {e}", path.display()))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("物理配置非 UTF-8 {}: {e}", path.display()))?;
        let raw: Physics3Json = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("解析物理 JSON 失败 {}: {e}", path.display()))?;

        let fps = if raw.meta.fps > 1.0 {
            raw.meta.fps
        } else {
            60.0
        };
        let mut rigs = Vec::with_capacity(raw.physics_settings.len());

        for setting in raw.physics_settings {
            let inputs = setting
                .input
                .into_iter()
                .filter_map(|inp| {
                    let &param_index = param_map.get(&inp.source.id)?;
                    let kind = parse_axis(&inp.kind);
                    Some(PhysicsInput {
                        param_index,
                        weight: inp.weight,
                        kind,
                        reflect: inp.reflect,
                    })
                })
                .collect();

            let outputs = setting
                .output
                .into_iter()
                .filter_map(|out| {
                    let &param_index = param_map.get(&out.destination.id)?;
                    let kind = parse_axis(&out.kind);
                    Some(PhysicsOutput {
                        param_index,
                        vertex_index: out.vertex_index,
                        scale: out.scale,
                        weight: out.weight,
                        kind,
                        reflect: out.reflect,
                    })
                })
                .collect();

            let particles = setting
                .vertices
                .into_iter()
                .map(|v| Particle {
                    initial_x: v.position.x,
                    initial_y: v.position.y,
                    pos_x: v.position.x,
                    pos_y: v.position.y,
                    last_x: v.position.x,
                    last_y: v.position.y,
                    vel_x: 0.0,
                    vel_y: 0.0,
                    force_x: 0.0,
                    force_y: 0.0,
                    mobility: v.mobility,
                    delay: v.delay,
                    acceleration: v.acceleration,
                    radius: v.radius,
                })
                .collect();

            rigs.push(SubRig {
                inputs,
                outputs,
                particles,
                norm_pos: setting.normalization.position,
                norm_angle: setting.normalization.angle,
            });
        }

        Ok(Self {
            gravity: (
                raw.meta.effective_forces.gravity.x,
                raw.meta.effective_forces.gravity.y,
            ),
            wind: (
                raw.meta.effective_forces.wind.x,
                raw.meta.effective_forces.wind.y,
            ),
            step_dt: 1.0 / fps,
            accumulator: 0.0,
            rigs,
        })
    }

    pub fn update(
        &mut self,
        dt: f32,
        params: &mut [f32],
        mins: &[f32],
        maxs: &[f32],
        defaults: &[f32],
    ) {
        if dt <= 0.0 {
            return;
        }
        // 限制最大累计时间步，防止切屏恢复后物理发散甩飞
        self.accumulator = (self.accumulator + dt.min(0.1)).min(self.step_dt * 4.0);
        if self.accumulator < self.step_dt {
            return;
        }

        while self.accumulator >= self.step_dt {
            self.accumulator -= self.step_dt;
            let step = self.step_dt;
            let gravity = self.gravity;
            let wind = self.wind;

            for rig in &mut self.rigs {
                if rig.particles.len() < 2 {
                    continue;
                }

                let mut total_tx = 0.0f32;
                let mut total_ty = 0.0f32;
                let mut total_angle = 0.0f32;

                for inp in &rig.inputs {
                    let idx = inp.param_index;
                    let val = params[idx];
                    let norm_range = match inp.kind {
                        AxisKind::Angle => rig.norm_angle,
                        AxisKind::X | AxisKind::Y => rig.norm_pos,
                    };
                    let normalized = normalize_param(
                        val,
                        mins[idx],
                        maxs[idx],
                        defaults[idx],
                        norm_range,
                        inp.reflect,
                    );
                    let weighted = normalized * (inp.weight / 100.0);
                    match inp.kind {
                        AxisKind::X => total_tx += weighted,
                        AxisKind::Y => total_ty += weighted,
                        AxisKind::Angle => total_angle += weighted,
                    }
                }

                let rad = total_angle.to_radians();
                let cos_a = rad.cos();
                let sin_a = rad.sin();
                let rot_tx = total_tx * cos_a - total_ty * sin_a;
                let rot_ty = total_tx * sin_a + total_ty * cos_a;

                update_particles(
                    &mut rig.particles,
                    rot_tx,
                    rot_ty,
                    total_angle,
                    gravity,
                    wind,
                    step,
                );

                for out in &rig.outputs {
                    if out.vertex_index == 0 || out.vertex_index >= rig.particles.len() {
                        continue;
                    }
                    let prev = &rig.particles[out.vertex_index - 1];
                    let curr = &rig.particles[out.vertex_index];
                    let parent_dir = if out.vertex_index >= 2 {
                        let pp = &rig.particles[out.vertex_index - 2];
                        (prev.pos_x - pp.pos_x, prev.pos_y - pp.pos_y)
                    } else {
                        (0.0, 1.0)
                    };
                    let cur_dir = (curr.pos_x - prev.pos_x, curr.pos_y - prev.pos_y);

                    let raw_val = match out.kind {
                        AxisKind::X => curr.pos_x - curr.initial_x,
                        AxisKind::Y => curr.pos_y - curr.initial_y,
                        AxisKind::Angle => signed_angle_rad(parent_dir, cur_dir),
                    };

                    let scaled = raw_val * out.scale * if out.reflect { -1.0 } else { 1.0 };
                    let idx = out.param_index;
                    let w = (out.weight / 100.0).clamp(0.0, 1.0);
                    let blended = params[idx] * (1.0 - w) + scaled * w;
                    params[idx] = blended.clamp(mins[idx], maxs[idx]);
                }
            }
        }
    }
}

fn parse_axis(kind: &str) -> AxisKind {
    match kind {
        "Y" => AxisKind::Y,
        "Angle" => AxisKind::Angle,
        _ => AxisKind::X,
    }
}

fn normalize_param(
    val: f32,
    min: f32,
    max: f32,
    default: f32,
    norm: NormRange,
    reflect: bool,
) -> f32 {
    let clamped = val.clamp(min, max);
    let mut result = norm.default;
    let delta = clamped - default;
    if delta > 0.0 && (max - default).abs() > 1e-5 {
        result = norm.default + (delta / (max - default)) * (norm.maximum - norm.default);
    } else if delta < 0.0 && (default - min).abs() > 1e-5 {
        result = norm.default + (delta / (default - min)) * (norm.default - norm.minimum);
    }
    if reflect {
        -result
    } else {
        result
    }
}

fn update_particles(
    particles: &mut [Particle],
    tx: f32,
    ty: f32,
    angle_deg: f32,
    gravity: (f32, f32),
    wind: (f32, f32),
    dt: f32,
) {
    const AIR_RESISTANCE: f32 = 5.0;
    // Live2D 物理坐标系 Y 轴朝下，需翻转有效重力 Y 方向
    let total_gx = gravity.0 + wind.0;
    let total_gy = -gravity.1 + wind.1;
    let rad = (-angle_deg).to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let fx = total_gx * cos_a - total_gy * sin_a;
    let fy = total_gx * sin_a + total_gy * cos_a;

    particles[0].pos_x = tx;
    particles[0].pos_y = ty;

    for i in 1..particles.len() {
        let (parent_x, parent_y) = (particles[i - 1].pos_x, particles[i - 1].pos_y);
        let p = &mut particles[i];
        p.force_x = fx * p.acceleration;
        p.force_y = fy * p.acceleration;
        p.last_x = p.pos_x;
        p.last_y = p.pos_y;

        let delay = p.delay.max(0.01) * dt * 30.0;
        let dx = p.pos_x - parent_x;
        let dy = p.pos_y - parent_y;
        let cur_len = (dx * dx + dy * dy).sqrt().max(1e-5);
        let dir_x = dx / cur_len;
        let dir_y = dy / cur_len;

        // 施加惯性速度与重力牵引后再投影回定长半径约束
        let next_x = p.pos_x + p.vel_x * delay + p.force_x * delay * delay;
        let next_y = p.pos_y + p.vel_y * delay + p.force_y * delay * delay;
        let ndx = next_x - parent_x;
        let ndy = next_y - parent_y;
        let nlen = (ndx * ndx + ndy * ndy).sqrt();
        let (udx, udy) = if nlen > 1e-5 {
            (ndx / nlen, ndy / nlen)
        } else {
            (dir_x, dir_y)
        };

        p.pos_x = parent_x + udx * p.radius;
        p.pos_y = parent_y + udy * p.radius;

        let raw_vx = (p.pos_x - p.last_x) / delay.max(1e-4);
        let raw_vy = (p.pos_y - p.last_y) / delay.max(1e-4);
        let damp =
            (1.0 - (AIR_RESISTANCE * dt * (1.0 - p.mobility.clamp(0.0, 0.99)))).clamp(0.1, 0.99);
        p.vel_x = raw_vx * p.mobility.clamp(0.0, 1.0) * damp;
        p.vel_y = raw_vy * p.mobility.clamp(0.0, 1.0) * damp;
    }
}

fn signed_angle_rad(a: (f32, f32), b: (f32, f32)) -> f32 {
    let cross = a.0 * b.1 - a.1 * b.0;
    let dot = a.0 * b.0 + a.1 * b.1;
    cross.atan2(dot)
}
