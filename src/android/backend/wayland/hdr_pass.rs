//! The HDR shader: in HDR mode every texture is drawn through it into the float buffers of
//! `HdrSwapchain`, decoded with the description the content is tagged with
//! (`crate::core::color::Decode`) and encoded for the frame (`HdrFrame`): linear Display P3
//! with 1.0 = SDR white for SDR frames, BT.2020 PQ for frames with HDR content.
//! See docs/color.md.

use crate::core::color::{Decode, HdrFrame};
use smithay::backend::renderer::gles::{
    GlesError, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType, UniformValue,
};

const SHADER: &str = r#"#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// 1.0: gamma 2.2 over lum.x..lum.y cd/m² (KWin); 0.0: the sRGB curve.
uniform float gamma22;
// Transfer function luminances: min, max, reference white (cd/m²).
uniform vec3 lum;
// Linear source RGB to the frame's linear target RGB (Display P3, or BT.2020 with HDR).
uniform mat3 to_target;
// > 0: PQ-encode the output, with SDR white at this many cd/m² (HDR frames); 0: linear.
uniform float pq_white;

vec3 pq_encode(vec3 nits) {
    vec3 y = pow(clamp(nits / 10000.0, 0.0, 1.0), vec3(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), vec3(78.84375));
}

vec3 srgb_to_linear(vec3 c) {
    vec3 low = c / 12.92;
    vec3 high = pow((c + 0.055) / 1.055, vec3(2.4));
    return mix(low, high, step(vec3(0.04045), c));
}

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color.a = 1.0;
#endif
    // Textures hold premultiplied alpha: decode the colour itself, then premultiply again. A
    // shader that treated every pixel as opaque painted transparent surfaces black over the
    // desktop (KWin adds one after a rotation: the whole screen went black).
    float a = clamp(color.a, 0.0, 1.0);
    // Premultiplied colour never exceeds its alpha: clamp, so a client that breaks that rule
    // (or 8-bit rounding) can't blow a nearly transparent pixel up to many times SDR white.
    vec3 rgb = a > 0.0 ? clamp(color.rgb / a, vec3(0.0), vec3(1.0)) : vec3(0.0);
    vec3 light;
    if (gamma22 > 0.5) {
        light = (lum.x + (lum.y - lum.x) * pow(rgb, vec3(2.2))) / lum.z;
    } else {
        light = srgb_to_linear(rgb);
    }
    vec3 target = to_target * light;
    if (pq_white > 0.0) {
        target = pq_encode(max(target, vec3(0.0)) * pq_white);
    }
    gl_FragColor = vec4(target * a, a) * alpha;
}
"#;

#[derive(Debug, Default)]
pub struct HdrPass {
    /// The shader, compiled on the current renderer. The renderer (and its GL context) is made
    /// anew when the app comes back from the background: `forget` must then be called, since a
    /// program from the old context draws nothing.
    program: Option<GlesTexProgram>,
}

impl HdrPass {
    /// Drop the shader of a renderer that is gone.
    pub fn forget(&mut self) {
        self.program = None;
    }

    pub fn program(&mut self, renderer: &mut GlesRenderer) -> Result<GlesTexProgram, GlesError> {
        if let Some(program) = &self.program {
            return Ok(program.clone());
        }
        let program = renderer.compile_custom_texture_shader(
            SHADER,
            &[
                UniformName::new("gamma22", UniformType::_1f),
                UniformName::new("lum", UniformType::_3f),
                UniformName::new("to_target", UniformType::Matrix3x3),
                UniformName::new("pq_white", UniformType::_1f),
            ],
        )?;
        self.program = Some(program.clone());
        Ok(program)
    }

    /// `frame`: how the output is encoded (`HdrFrame::pq_white`).
    pub fn uniforms(decode: &Decode, frame: &HdrFrame) -> Vec<Uniform<'static>> {
        let l = decode.luminances;
        let m = decode.to_target;
        // GLSL wants column-major.
        let column_major = [
            m[0][0], m[1][0], m[2][0], m[0][1], m[1][1], m[2][1], m[0][2], m[1][2], m[2][2],
        ]
        .map(|v| v as f32);
        vec![
            Uniform::new("gamma22", if decode.gamma22 { 1.0f32 } else { 0.0 }),
            Uniform::new("lum", (l.min as f32, l.max as f32, l.reference as f32)),
            Uniform::new("pq_white", frame.pq_white.unwrap_or(0.0) as f32),
            Uniform::new(
                "to_target",
                UniformValue::Matrix3x3 { matrices: vec![column_major], transpose: false },
            ),
        ]
    }
}
