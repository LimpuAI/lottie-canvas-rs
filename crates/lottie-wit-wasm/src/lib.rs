//! lottie-wit-wasm: WASI Component Model 导出层(v1)
//!
//! velato(纯 Rust Lottie 求值内核,RenderSink 解耦求值与渲染)驱动每帧
//! 求值,经 sink.rs 翻译为 `echodawn:canvas/draw@2.0.0` 无损绘制词汇输出。
//! 会话形状与错误边界对齐 deneb/mermaid/ratex:constructor 解析失败即 trap
//! (宿主 StickyFailure 终态化);update-source 失败返回 Err 且会话保持旧动画。
//!
//! wit-bindgen resource 方法为 `&self` 接收器:可变会话态经 RefCell 内部
//! 化(guest 单线程,无锁)。

wit_bindgen::generate!({
    world: "lottie:viz/lottie-viz@1.0.0",
    path: "wit",
    generate_all,
});

mod dotlottie;
mod sink;

use std::cell::RefCell;

use exports::lottie::viz::lottie_renderer::{Guest as RendererGuest, GuestLottie, RenderResult};
use sink::FrameSink;

/// 渲染盒上限(逻辑像素;防御 resize 异常输入,对齐宿主净化纪律)
const MAX_BOX: f64 = 1.0e5;

struct LottieVizComponent;

impl RendererGuest for LottieVizComponent {
    type Lottie = LottieSession;
}

struct SessionState {
    composition: velato::Composition,
    box_w: f64,
    box_h: f64,
}

struct LottieSession {
    state: RefCell<SessionState>,
    renderer: RefCell<velato::Renderer>,
}

/// 原始字节 → velato Composition(plain JSON 或 .lottie zip 容器)
fn parse(source: &[u8]) -> Result<velato::Composition, String> {
    let json = dotlottie::resolve_lottie_bytes(source)?;
    velato::Composition::from_slice(&json).map_err(|e| format!("lottie parse failed: {e}"))
}

impl GuestLottie for LottieSession {
    fn new(source: Vec<u8>) -> Self {
        // WIT resource constructor 无 Result 通道:解析失败 trap,
        // 宿主 StickyFailure 终态化(对齐三域错误边界,见 world 注释)
        let composition = parse(&source).expect("lottie constructor: parse failed");
        Self {
            state: RefCell::new(SessionState { composition, box_w: 0.0, box_h: 0.0 }),
            renderer: RefCell::new(velato::Renderer::new()),
        }
    }

    fn update_source(&self, source: Vec<u8>) -> Result<(), String> {
        // 失败保持旧动画:成功路径才替换(会话不因坏源进入不可用态)
        match parse(&source) {
            Ok(composition) => {
                self.state.borrow_mut().composition = composition;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn resize(&self, width: f64, height: f64) {
        let sane = |v: f64| v.is_finite() && v > 0.0 && v <= MAX_BOX;
        let mut st = self.state.borrow_mut();
        st.box_w = if sane(width) { width } else { 0.0 };
        st.box_h = if sane(height) { height } else { 0.0 };
    }

    fn duration(&self) -> f64 {
        let st = self.state.borrow();
        let c = &st.composition;
        let frames = (c.frames.end - c.frames.start).max(0.0);
        if c.frame_rate > 0.0 {
            frames / c.frame_rate
        } else {
            0.0
        }
    }

    fn render(&self, t: f64) -> Result<RenderResult, String> {
        let mut st = self.state.borrow_mut();
        let phase = t.clamp(0.0, 1.0);
        let start = st.composition.frames.start;
        let len = (st.composition.frames.end - st.composition.frames.start).max(0.0);
        let frame = start + len * phase;
        let mut sink =
            FrameSink::new(st.composition.width as f64, st.composition.height as f64, st.box_w, st.box_h);
        self.renderer.borrow_mut().append(
            &mut st.composition,
            frame,
            kurbo::Affine::IDENTITY,
            1.0,
            &mut sink,
        );
        let layer = sink.into_layer();
        Ok(RenderResult {
            layers: vec![layer],
            width: st.composition.width as f64,
            height: st.composition.height as f64,
        })
    }
}

export!(LottieVizComponent);
