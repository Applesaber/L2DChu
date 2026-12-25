//! `.motion3.json` 曲线解析与实时求值

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Motion3Json {
    meta: MotionMeta,
    #[serde(default)]
    curves: Vec<RawCurve>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionMeta {
    duration: f32,
    #[serde(default)]
    fps: f32,
    #[serde(default = "default_true")]
    r#loop: bool,
    #[serde(default = "default_true")]
    are_beziers_restricted: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawCurve {
    target: String,
    id: String,
    #[serde(default)]
    fade_in_time: Option<f32>,
    #[serde(default)]
    fade_out_time: Option<f32>,
    #[serde(default)]
    segments: Vec<f32>,
}

#[derive(Clone, Debug)]
enum Segment {
    Linear {
        t0: f32,
        v0: f32,
        t1: f32,
        v1: f32,
    },
    Bezier {
        t0: f32,
        v0: f32,
        c1t: f32,
        c1v: f32,
        c2t: f32,
        c2v: f32,
        t1: f32,
        v1: f32,
    },
    Stepped {
        v0: f32,
        t1: f32,
    },
    InverseStepped {
        t1: f32,
        v1: f32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CurveTarget {
    Parameter,
    PartOpacity,
    Model,
}

#[derive(Clone, Debug)]
struct CompiledCurve {
    target: CurveTarget,
    id: String,
    target_index: Option<usize>,
    initial_t: f32,
    initial_v: f32,
    end_t: f32,
    end_v: f32,
    segments: Vec<Segment>,
    fade_in: Option<f32>,
    fade_out: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct MotionClip {
    pub duration: f32,
    pub fps: f32,
    pub looping: bool,
    pub beziers_restricted: bool,
    curves: Vec<CompiledCurve>,
}

impl MotionClip {
    pub fn load_from_path(
        path: &Path,
        param_map: &HashMap<String, usize>,
        part_map: &HashMap<String, usize>,
    ) -> Result<Self, String> {
        let bytes =
            fs::read(path).map_err(|e| format!("读取动作文件失败 {}: {e}", path.display()))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("动作文件非 UTF-8 {}: {e}", path.display()))?;
        let trimmed = text.trim_start_matches('\u{feff}');
        let raw: Motion3Json = serde_json::from_str(trimmed)
            .map_err(|e| format!("解析动作 JSON 失败 {}: {e}", path.display()))?;

        let mut curves = Vec::with_capacity(raw.curves.len());
        for c in raw.curves {
            if let Some(compiled) = compile_curve(c, param_map, part_map) {
                curves.push(compiled);
            }
        }

        let duration = if raw.meta.duration > 0.001 {
            raw.meta.duration
        } else {
            curves
                .iter()
                .map(|c| c.end_t)
                .fold(1.0f32, f32::max)
                .max(0.1)
        };

        Ok(Self {
            duration,
            fps: if raw.meta.fps > 0.0 {
                raw.meta.fps
            } else {
                60.0
            },
            looping: raw.meta.r#loop,
            beziers_restricted: raw.meta.are_beziers_restricted,
            curves,
        })
    }

    pub fn drives_parameter(&self, index: usize) -> bool {
        self.curves
            .iter()
            .any(|c| c.target == CurveTarget::Parameter && c.target_index == Some(index))
    }

    /// 按时间求值并写入模型参数与部件透明度缓冲，返回 Model 级覆写值（如 EyeBlink）
    pub fn evaluate(
        &self,
        elapsed_secs: f32,
        params: &mut [f32],
        parts: &mut [f32],
        eye_blink_indices: &[usize],
        lip_sync_indices: &[usize],
    ) {
        let time = if self.duration > 0.0 {
            elapsed_secs.rem_euclid(self.duration)
        } else {
            0.0
        };

        let mut eye_blink_override: Option<f32> = None;
        let mut lip_sync_override: Option<f32> = None;

        for curve in &self.curves {
            let value = eval_curve(curve, time, self.beziers_restricted);
            let weight = curve_fade_weight(curve, time, self.duration, self.looping);
            match curve.target {
                CurveTarget::Parameter => {
                    if let Some(idx) = curve.target_index {
                        if let Some(slot) = params.get_mut(idx) {
                            *slot = *slot * (1.0 - weight) + value * weight;
                        }
                    }
                }
                CurveTarget::PartOpacity => {
                    if let Some(idx) = curve.target_index {
                        if let Some(slot) = parts.get_mut(idx) {
                            *slot = value;
                        }
                    }
                }
                CurveTarget::Model => {
                    if curve.id == "EyeBlink" {
                        eye_blink_override = Some(value);
                    } else if curve.id == "LipSync" {
                        lip_sync_override = Some(value);
                    }
                }
            }
        }

        if let Some(v) = eye_blink_override {
            for &idx in eye_blink_indices {
                if let Some(slot) = params.get_mut(idx) {
                    *slot *= v;
                }
            }
        }
        if let Some(v) = lip_sync_override {
            for &idx in lip_sync_indices {
                if let Some(slot) = params.get_mut(idx) {
                    *slot = (*slot + v).clamp(0.0, 1.0);
                }
            }
        }
    }
}

fn compile_curve(
    raw: RawCurve,
    param_map: &HashMap<String, usize>,
    part_map: &HashMap<String, usize>,
) -> Option<CompiledCurve> {
    if raw.segments.len() < 2 {
        return None;
    }
    let (target, target_index) = match raw.target.as_str() {
        "Parameter" => (CurveTarget::Parameter, param_map.get(&raw.id).copied()),
        "PartOpacity" => (CurveTarget::PartOpacity, part_map.get(&raw.id).copied()),
        "Model" => (CurveTarget::Model, None),
        _ => return None,
    };

    let mut segments = Vec::new();
    let initial_t = raw.segments[0];
    let initial_v = raw.segments[1];
    let mut cur_t = initial_t;
    let mut cur_v = initial_v;
    let mut i = 2;

    while i < raw.segments.len() {
        let kind = raw.segments[i] as i32;
        i += 1;
        match kind {
            0 => {
                if i + 1 >= raw.segments.len() {
                    break;
                }
                let t1 = raw.segments[i];
                let v1 = raw.segments[i + 1];
                i += 2;
                segments.push(Segment::Linear {
                    t0: cur_t,
                    v0: cur_v,
                    t1,
                    v1,
                });
                cur_t = t1;
                cur_v = v1;
            }
            1 => {
                if i + 5 >= raw.segments.len() {
                    break;
                }
                let c1t = raw.segments[i];
                let c1v = raw.segments[i + 1];
                let c2t = raw.segments[i + 2];
                let c2v = raw.segments[i + 3];
                let t1 = raw.segments[i + 4];
                let v1 = raw.segments[i + 5];
                i += 6;
                segments.push(Segment::Bezier {
                    t0: cur_t,
                    v0: cur_v,
                    c1t,
                    c1v,
                    c2t,
                    c2v,
                    t1,
                    v1,
                });
                cur_t = t1;
                cur_v = v1;
            }
            2 => {
                if i + 1 >= raw.segments.len() {
                    break;
                }
                let t1 = raw.segments[i];
                let v1 = raw.segments[i + 1];
                i += 2;
                segments.push(Segment::Stepped { v0: cur_v, t1 });
                cur_t = t1;
                cur_v = v1;
            }
            3 => {
                if i + 1 >= raw.segments.len() {
                    break;
                }
                let t1 = raw.segments[i];
                let v1 = raw.segments[i + 1];
                i += 2;
                segments.push(Segment::InverseStepped { t1, v1 });
                cur_t = t1;
                cur_v = v1;
            }
            _ => break,
        }
    }

    Some(CompiledCurve {
        target,
        id: raw.id,
        target_index,
        initial_t,
        initial_v,
        end_t: cur_t,
        end_v: cur_v,
        segments,
        fade_in: raw.fade_in_time,
        fade_out: raw.fade_out_time,
    })
}

fn eval_curve(curve: &CompiledCurve, time: f32, restricted: bool) -> f32 {
    if time <= curve.initial_t || curve.segments.is_empty() {
        return curve.initial_v;
    }
    if time >= curve.end_t {
        return curve.end_v;
    }
    for seg in &curve.segments {
        match *seg {
            Segment::Linear { t0, v0, t1, v1 } if time <= t1 => {
                let dt = t1 - t0;
                if dt <= 1e-6 {
                    return v1;
                }
                let u = ((time - t0) / dt).clamp(0.0, 1.0);
                return v0 + (v1 - v0) * u;
            }
            Segment::Bezier {
                t0,
                v0,
                c1t,
                c1v,
                c2t,
                c2v,
                t1,
                v1,
            } if time <= t1 => {
                let dt = t1 - t0;
                if dt <= 1e-6 {
                    return v1;
                }
                let u = if restricted {
                    solve_bezier_t(t0, c1t, c2t, t1, time)
                } else {
                    ((time - t0) / dt).clamp(0.0, 1.0)
                };
                return eval_cubic(v0, c1v, c2v, v1, u);
            }
            Segment::Stepped { v0, t1 } if time <= t1 => return v0,
            Segment::InverseStepped { t1, v1 } if time <= t1 => return v1,
            _ => {}
        }
    }
    curve.end_v
}

#[inline]
fn eval_cubic(p0: f32, p1: f32, p2: f32, p3: f32, u: f32) -> f32 {
    let inv = 1.0 - u;
    let inv2 = inv * inv;
    let u2 = u * u;
    inv2 * inv * p0 + 3.0 * inv2 * u * p1 + 3.0 * inv * u2 * p2 + u2 * u * p3
}

/// 受限贝塞尔在时间轴上单调递增，二分求 t(u) = target_t 既稳定又无发散风险
fn solve_bezier_t(t0: f32, c1t: f32, c2t: f32, t1: f32, target: f32) -> f32 {
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..14 {
        let mid = 0.5 * (lo + hi);
        let x = eval_cubic(t0, c1t, c2t, t1, mid);
        if x < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

fn curve_fade_weight(curve: &CompiledCurve, time: f32, duration: f32, looping: bool) -> f32 {
    if looping {
        return 1.0;
    }
    let mut w = 1.0f32;
    if let Some(fi) = curve.fade_in {
        if fi > 1e-4 && time < fi {
            w = w.min((time / fi).clamp(0.0, 1.0));
        }
    }
    if let Some(fo) = curve.fade_out {
        if fo > 1e-4 && duration - time < fo {
            w = w.min(((duration - time) / fo).clamp(0.0, 1.0));
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_linear_bezier_and_stepped_segments() {
        let mut param_map = HashMap::new();
        param_map.insert("ParamA".to_owned(), 0usize);
        let raw = RawCurve {
            target: "Parameter".to_owned(),
            id: "ParamA".to_owned(),
            fade_in_time: None,
            fade_out_time: None,
            segments: vec![
                0.0, 0.0, // t=0, v=0
                0.0, 1.0, 10.0, // Linear -> (1.0, 10.0)
                2.0, 2.0, 20.0, // Stepped -> hold 10.0 until t=2.0
                1.0, 2.333, 20.0, 2.667, 30.0, 3.0, 30.0, // Bezier -> (3.0, 30.0)
            ],
        };
        let curve = compile_curve(raw, &param_map, &HashMap::new()).expect("曲线应成功编译");
        assert!((eval_curve(&curve, 0.5, true) - 5.0).abs() < 1e-3);
        assert!((eval_curve(&curve, 1.5, true) - 10.0).abs() < 1e-3);
        assert!((eval_curve(&curve, 2.5, true) - 25.0).abs() < 0.5);
        assert!((eval_curve(&curve, 3.0, true) - 30.0).abs() < 1e-3);
    }
}
