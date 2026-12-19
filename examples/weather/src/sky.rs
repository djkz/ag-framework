use crate::{Sky, Weather};
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, WebGl2RenderingContext as Gl, WebGlUniformLocation as Uniform};

const VERTEX: &str = r#"#version 300 es
void main() {
    vec2 v = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(v * 2.0 - 1.0, 0., 1.);
}"#;

struct Frame {
    canvas: HtmlCanvasElement,
    gl: Gl,
    weather: Memo<Option<Weather>>,
    size: Uniform,
    time: Uniform,
    mode: Uniform,
    night: Uniform,
    motion: Option<web_sys::MediaQueryList>,
    last: f64,
    previous: Option<(i32, i32, i32, bool, bool)>,
}
pub fn mount(canvas: HtmlCanvasElement, weather: Memo<Option<Weather>>) {
    // A CSS sky stays visible if the device cannot start WebGL2.
    if let Some(frame) = Frame::new(canvas, weather) {
        frame.render()
    }
}
impl Frame {
    fn new(canvas: HtmlCanvasElement, weather: Memo<Option<Weather>>) -> Option<Self> {
        let gl: Gl = canvas.get_context("webgl2").ok()??.dyn_into().ok()?;
        let program = gl.create_program()?;
        for (kind, src) in [
            (Gl::VERTEX_SHADER, VERTEX),
            (Gl::FRAGMENT_SHADER, include_str!("sky.frag")),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(&shader, src);
            gl.compile_shader(&shader);
            if !gl
                .get_shader_parameter(&shader, Gl::COMPILE_STATUS)
                .as_bool()?
            {
                leptos::logging::warn!("Sky shader: {:?}", gl.get_shader_info_log(&shader));
                return None;
            }
            gl.attach_shader(&program, &shader);
            gl.delete_shader(Some(&shader));
        }
        gl.link_program(&program);
        if !gl
            .get_program_parameter(&program, Gl::LINK_STATUS)
            .as_bool()?
        {
            return None;
        }
        gl.use_program(Some(&program));
        let uniform = |name| gl.get_uniform_location(&program, name);
        Some(Self {
            size: uniform("size")?,
            time: uniform("time")?,
            mode: uniform("mode")?,
            night: uniform("night")?,
            canvas,
            gl,
            weather,
            motion: window()
                .match_media("(prefers-reduced-motion: reduce)")
                .ok()
                .flatten(),
            last: -100.,
            previous: None,
        })
    }
    fn render(mut self) {
        let Some(value) = self.weather.try_get_untracked() else {
            return;
        };
        if self.gl.is_context_lost() {
            self.canvas.set_class_name("");
            return;
        }
        let now = window().performance().unwrap().now();
        if now - self.last >= 40.0 {
            let (mode, night) = value.map_or((0, false), |w| {
                (
                    match w.sky {
                        Sky::Clear => 0,
                        Sky::Cloudy => 1,
                        Sky::Rain => 2,
                        Sky::Snow => 3,
                    },
                    w.night,
                )
            });
            let width = self.canvas.client_width().max(1);
            let height = self.canvas.client_height().max(1);
            let reduced = self.motion.as_ref().is_some_and(|m| m.matches());
            let state = (width, height, mode, night, reduced);
            if !reduced || self.previous != Some(state) {
                let ratio = window()
                    .device_pixel_ratio()
                    .min(1440. / width.max(height) as f64);
                let (w, h) = (
                    (width as f64 * ratio) as i32,
                    (height as f64 * ratio) as i32,
                );
                if self.canvas.width() != w as u32 || self.canvas.height() != h as u32 {
                    self.canvas.set_width(w as u32);
                    self.canvas.set_height(h as u32);
                    self.gl.viewport(0, 0, w, h);
                }
                self.gl.uniform2f(Some(&self.size), w as f32, h as f32);
                self.gl.uniform1f(
                    Some(&self.time),
                    if reduced { 0. } else { (now * 0.001) as f32 },
                );
                self.gl.uniform1i(Some(&self.mode), mode);
                self.gl
                    .uniform1f(Some(&self.night), if night { 1. } else { 0. });
                self.gl.draw_arrays(Gl::TRIANGLES, 0, 3);
                if self.previous.is_none() {
                    self.canvas.set_class_name("ready");
                }
                self.previous = Some(state);
            }
            self.last = now;
        }
        request_animation_frame(move || self.render());
    }
}
