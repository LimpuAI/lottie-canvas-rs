//! velato RenderSink → echodawn:canvas/draw 指令翻译。
//!
//! 每帧一个 FrameSink:velato Renderer::append 驱动,产出一层
//! `layer{kind:"data"}` 的 draw-cmd 序列。alpha 语义:lottie 图层透明度
//! 宿主词汇无组透明通道,经 alpha-bake 烘入颜色(实色/渐变 stop 同乘,
//! 多层 push 取乘积);非 Normal blend / clip / image / 非线性渐变按
//! world 注释的降级矩阵跳过并计数。

use velato::RenderSink;

use crate::echodawn::canvas::draw::{DrawCmd, GradientStop, Layer, LinearGradient, Paint};

/// 段前缀编码(与宿主 translate/decode.rs 逐项一致)
const MOVE: f64 = 0.0;
const LINE: f64 = 1.0;
const CUBIC: f64 = 2.0;
const QUAD: f64 = 3.0;
const CLOSE: f64 = 5.0;

/// path 展平容差(动画 intrinsic 坐标空间;0.25px 视觉无损)
const TOLERANCE: f64 = 0.25;

pub struct FrameSink {
    /// contain-fit 仿射(等比缩放 + 居中),compose 于 velato transform 前
    fit: kurbo::Affine,
    /// fit 等比缩放因子(描边宽/虚线节律换算)
    fit_scale: f64,
    /// push_layer alpha 栈(乘积 = 当前组透明度)
    alpha_stack: Vec<f64>,
    pub commands: Vec<DrawCmd>,
    /// 降级计数(诊断;v1 静默跳过)
    pub ignored_blend: u32,
    pub ignored_clip: u32,
    pub ignored_image: u32,
    pub degraded_gradient: u32,
}

impl FrameSink {
    pub fn new(src_w: f64, src_h: f64, box_w: f64, box_h: f64) -> Self {
        // contain fit:等比缩放至盒内并居中;盒无效时恒等
        let (scale, fit) = if src_w > 0.0 && src_h > 0.0 && box_w > 0.0 && box_h > 0.0 {
            let s = (box_w / src_w).min(box_h / src_h);
            let tx = (box_w - src_w * s) * 0.5;
            let ty = (box_h - src_h * s) * 0.5;
            (s, kurbo::Affine::translate((tx, ty)) * kurbo::Affine::scale(s))
        } else {
            (1.0, kurbo::Affine::IDENTITY)
        };
        Self {
            fit,
            fit_scale: scale,
            alpha_stack: Vec::new(),
            commands: Vec::new(),
            ignored_blend: 0,
            ignored_clip: 0,
            ignored_image: 0,
            degraded_gradient: 0,
        }
    }

    pub fn into_layer(self) -> Layer {
        Layer {
            kind: "data".to_string(),
            dirty: true,
            z_index: 0,
            // canvas@2.1.0 layer-opts（层不透明度/混合/裁剪）：lottie 渲染
            // 经 alpha-bake 烘入颜色，层级 opts 语义面外（None = 宿主缺省）。
            opts: None,
            commands: self.commands,
        }
    }

    fn current_alpha(&self) -> f64 {
        self.alpha_stack.iter().product::<f64>().clamp(0.0, 1.0)
    }
}

impl RenderSink for FrameSink {
    fn push_layer(
        &mut self,
        blend: impl Into<peniko::BlendMode>,
        alpha: f32,
        _transform: kurbo::Affine,
        _shape: &impl kurbo::Shape,
    ) {
        self.alpha_stack.push(f64::from(alpha));
        if blend.into().mix != peniko::Mix::Normal {
            self.ignored_blend += 1;
        }
    }

    fn push_clip_layer(&mut self, _transform: kurbo::Affine, _shape: &impl kurbo::Shape) {
        // 宿主词汇无 clip 通道 — 计数跳过(遮罩/轨道 matte 动画降级)
        self.ignored_clip += 1;
    }

    fn pop_layer(&mut self) {
        self.alpha_stack.pop();
    }

    fn draw(
        &mut self,
        stroke: Option<&kurbo::Stroke>,
        transform: kurbo::Affine,
        brush: &peniko::Brush,
        shape: &impl kurbo::Shape,
    ) {
        let alpha = self.current_alpha();
        if alpha <= 0.0 {
            return;
        }
        let params = encode_shape(shape, self.fit * transform);
        if params.is_empty() {
            return;
        }
        let (fill, stroke_paint, stroke_width, line_cap, dash) = match stroke {
            Some(st) => (
                None,
                encode_paint(brush, alpha, self.fit, &mut self.degraded_gradient),
                Some((st.width * self.fit_scale).max(0.0)),
                cap_str(st.end_cap).map(str::to_string),
                encode_dash(&st.dash_pattern, self.fit_scale),
            ),
            None => (
                encode_paint(brush, alpha, self.fit, &mut self.degraded_gradient),
                None,
                None,
                None,
                None,
            ),
        };
        self.commands.push(DrawCmd {
            cmd_type: "path".to_string(),
            params,
            fill,
            stroke: stroke_paint,
            stroke_width,
            corner_radius: None,
            corner_radii: None,
            dash,
            line_cap,
            shadow: None,
            text_content: None,
            font: None,
            group_depth: 0,
            id: None,
            anims: Vec::new(),
            // canvas@2.1.0 沿路径弧长渐变：lottie 翻译面不支持（渐变走
            // fill-stop 烘焙），None = 不发射该指令形态。
            fill_gradient_along: None,
        });
    }

    fn draw_image(
        &mut self,
        _image: &velato::model::ImageAsset,
        _transform: kurbo::Affine,
        _alpha: f64,
    ) {
        self.ignored_image += 1;
    }
}

/// kurbo Shape → 段前缀编码 params(仿射先烘焙进坐标)
fn encode_shape(shape: &impl kurbo::Shape, affine: kurbo::Affine) -> Vec<f64> {
    let mut params = Vec::new();
    for el in shape.path_elements(TOLERANCE) {
        match el {
            kurbo::PathEl::MoveTo(p) => {
                let p = affine * p;
                params.extend_from_slice(&[MOVE, p.x, p.y]);
            }
            kurbo::PathEl::LineTo(p) => {
                let p = affine * p;
                params.extend_from_slice(&[LINE, p.x, p.y]);
            }
            kurbo::PathEl::CurveTo(c1, c2, p) => {
                let (c1, c2, p) = (affine * c1, affine * c2, affine * p);
                params.extend_from_slice(&[CUBIC, c1.x, c1.y, c2.x, c2.y, p.x, p.y]);
            }
            kurbo::PathEl::QuadTo(c, p) => {
                let (c, p) = (affine * c, affine * p);
                params.extend_from_slice(&[QUAD, c.x, c.y, p.x, p.y]);
            }
            kurbo::PathEl::ClosePath => params.push(CLOSE),
        }
    }
    params
}

/// peniko Brush → paint(alpha 烘入;radial/sweep 降级首停止纯色)
fn encode_paint(
    brush: &peniko::Brush,
    alpha: f64,
    fit: kurbo::Affine,
    degraded: &mut u32,
) -> Option<Paint> {
    match brush {
            peniko::Brush::Solid(c) => Some(Paint::Solid(color_to_hex(*c, alpha))),
            // 位图 brush 走 draw_image 通道(v1 跳过);此处计降级
            peniko::Brush::Image(_) => {
                *degraded += 1;
                None
            }
        peniko::Brush::Gradient(g) => match &g.kind {
            peniko::GradientKind::Linear(pos) => {
                let (start, end) = (fit * pos.start, fit * pos.end);
                let stops: Vec<GradientStop> = g
                    .stops
                    .iter()
                    .map(|s| GradientStop {
                        pos: f64::from(s.offset),
                        color: dynamic_to_hex(&s.color, alpha),
                    })
                    .collect();
                if stops.is_empty() {
                    return None;
                }
                Some(Paint::Gradient(LinearGradient {
                    x0: start.x,
                    y0: start.y,
                    x1: end.x,
                    y1: end.y,
                    stops,
                }))
            }
            _ => {
                // radial/sweep → 首停止纯色(宿主词汇仅线性渐变;降级可观测)
                *degraded += 1;
                g.stops
                    .first()
                    .map(|s| Paint::Solid(dynamic_to_hex(&s.color, alpha)))
            }
        },
    }
}

/// kurbo dash_pattern → 宿主 dash 节律(空 = None 实线;fit 等比缩放)
fn encode_dash(pattern: &[f64], fit_scale: f64) -> Option<Vec<f64>> {
    let dashes: Vec<f64> = pattern
        .iter()
        .map(|d| if *d > 0.0 { d * fit_scale } else { *d })
        .collect();
    if dashes.is_empty() {
        None
    } else {
        Some(dashes)
    }
}

fn cap_str(cap: kurbo::Cap) -> Option<&'static str> {
    match cap {
        kurbo::Cap::Butt => Some("butt"),
        kurbo::Cap::Round => Some("round"),
        kurbo::Cap::Square => Some("square"),
    }
}

/// sRGB f32 分量 → "#rrggbbaa"(宿主 parse_color 八位 hex 通道)
fn color_to_hex(c: peniko::Color, alpha: f64) -> String {
    let comps = c.components;
    to_hex(comps[0], comps[1], comps[2], comps[3] * alpha as f32)
}

fn dynamic_to_hex(c: &peniko::color::DynamicColor, alpha: f64) -> String {
    let comps = c.components;
    to_hex(comps[0], comps[1], comps[2], comps[3] * alpha as f32)
}

fn to_hex(r: f32, g: f32, b: f32, a: f32) -> String {
    let chan = |v: f32| {
        let scaled = (v.clamp(0.0, 1.0) * 255.0).round();
        if scaled >= 255.0 { 255 } else { scaled as u8 }
    };
    format!("#{:02x}{:02x}{:02x}{:02x}", chan(r), chan(g), chan(b), chan(a))
}
