//! 程序化呼吸、眨眼与轻微待机摆动（在模型缺少动作文件或动作未覆盖相应参数时提供生命感）

use std::collections::HashMap;
use std::f32::consts::TAU;

pub struct AutoAnim {
    eye_blink_indices: Vec<usize>,
    breath_index: Option<usize>,
    angle_x_index: Option<usize>,
    angle_y_index: Option<usize>,
    angle_z_index: Option<usize>,
    body_x_index: Option<usize>,
    blink_timer: f32,
    blink_period: f32,
}

impl AutoAnim {
    pub fn new(param_map: &HashMap<String, usize>, eye_blink_indices: Vec<usize>) -> Self {
        let mut eyes = eye_blink_indices;
        if eyes.is_empty() {
            for name in ["ParamEyeLOpen", "ParamEyeROpen"] {
                if let Some(&idx) = param_map.get(name) {
                    eyes.push(idx);
                }
            }
        }
        Self {
            eye_blink_indices: eyes,
            breath_index: param_map.get("ParamBreath").copied(),
            angle_x_index: param_map.get("ParamAngleX").copied(),
            angle_y_index: param_map.get("ParamAngleY").copied(),
            angle_z_index: param_map.get("ParamAngleZ").copied(),
            body_x_index: param_map.get("ParamBodyAngleX").copied(),
            blink_timer: 0.0,
            blink_period: 3.4,
        }
    }

    pub fn update(
        &mut self,
        elapsed: f32,
        dt: f32,
        has_motion: bool,
        params: &mut [f32],
        mins: &[f32],
        maxs: &[f32],
    ) {
        // 呼吸曲线始终叠加，保证静态模型也有胸口起伏
        if let Some(idx) = self.breath_index {
            let breath = 0.5 + 0.5 * (elapsed * TAU / 3.2345).sin();
            params[idx] = breath.clamp(mins[idx], maxs[idx]);
        }

        // 无动作驱动时施加自然轻微的头部与身体摆动，便于触发头发物理
        if !has_motion {
            if let Some(idx) = self.angle_x_index {
                let v = 12.0 * (elapsed * TAU / 6.5345).sin();
                params[idx] = (params[idx] + v).clamp(mins[idx], maxs[idx]);
            }
            if let Some(idx) = self.angle_y_index {
                let v = 6.0 * (elapsed * TAU / 3.5345).sin();
                params[idx] = (params[idx] + v).clamp(mins[idx], maxs[idx]);
            }
            if let Some(idx) = self.angle_z_index {
                let v = 6.0 * (elapsed * TAU / 5.5345).sin();
                params[idx] = (params[idx] + v).clamp(mins[idx], maxs[idx]);
            }
            if let Some(idx) = self.body_x_index {
                let v = 3.5 * (elapsed * TAU / 15.5345).sin();
                params[idx] = (params[idx] + v).clamp(mins[idx], maxs[idx]);
            }

            // 周期性眨眼（闭眼 0.08s + 保持 0.05s + 睁眼 0.12s）
            self.blink_timer += dt;
            if self.blink_timer >= self.blink_period {
                self.blink_timer -= self.blink_period;
                // 用简单确定性扰动让眨眼间隔更自然
                self.blink_period = 2.6 + ((elapsed * 1.73).sin().abs()) * 2.4;
            }
            let open = blink_curve(self.blink_timer);
            for &idx in &self.eye_blink_indices {
                params[idx] = (params[idx] * open).clamp(mins[idx], maxs[idx]);
            }
        }
    }
}

fn blink_curve(t: f32) -> f32 {
    const CLOSE: f32 = 0.08;
    const HOLD: f32 = 0.05;
    const OPEN: f32 = 0.12;
    if t < CLOSE {
        1.0 - (t / CLOSE)
    } else if t < CLOSE + HOLD {
        0.0
    } else if t < CLOSE + HOLD + OPEN {
        (t - CLOSE - HOLD) / OPEN
    } else {
        1.0
    }
}
