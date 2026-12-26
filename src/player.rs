//! Plays a shader stored in Shadertoy's own JSON layout: { info, renderpass: [...], media: { path: data URL } }

use base64::Engine;
use glow::HasContext;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// Shadertoy's fixed output ids for Buffer A-D.
pub const BUFFER_IDS: [&str; 4] = ["4dXGR8", "XsXGR8", "4sXGR8", "XdfGR8"];
const CUBE_SIZE: i32 = 1024;

pub const VERTEX: &str = "#version 300 es
void main() { gl_Position = vec4(vec2((gl_VertexID << 1) & 2, gl_VertexID & 2) * 2.0 - 1.0, 0.0, 1.0); }";

const IMAGE_MAIN: &str = "void main() { vec4 c = vec4(0, 0, 0, 1); mainImage(c, gl_FragCoord.xy); st_out = vec4(c.rgb, 1); }";
const BUFFER_MAIN: &str = "void main() { vec4 c = vec4(0, 0, 0, 1); mainImage(c, gl_FragCoord.xy); st_out = c; }";
const CUBE_MAIN: &str = "uniform int st_face;
void main() {
  vec2 p = gl_FragCoord.xy / iResolution.xy * 2.0 - 1.0;
  vec3 d = st_face == 0 ? vec3(1, -p.y, -p.x) : st_face == 1 ? vec3(-1, -p.y, p.x)
         : st_face == 2 ? vec3(p.x, 1, p.y)   : st_face == 3 ? vec3(p.x, -1, -p.y)
         : st_face == 4 ? vec3(p.x, -p.y, 1)  : vec3(-p.x, -p.y, -1);
  vec4 c = vec4(0, 0, 0, 1); mainCubemap(c, gl_FragCoord.xy, vec3(0), normalize(d)); st_out = c;
}";

const UNIFORMS: [&str; 15] = [
    "iResolution", "iTime", "iTimeDelta", "iFrameRate", "iSampleRate", "iFrame", "iChannelTime", "iChannelResolution",
    "iDate", "iChannel0", "iChannel1", "iChannel2", "iChannel3", "st_face", "iMouse",
];

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Kind { Buffer, Cubemap, Image }

#[derive(Clone, Copy)]
struct Tex { target: u32, id: glow::Texture, size: [f32; 3] }

enum Source { Fixed(Tex), Pass(usize) }

struct Pass {
    kind: Kind,
    program: glow::Program,
    uniforms: HashMap<&'static str, glow::UniformLocation>,
    size: (i32, i32),
    channels: Vec<(Source, glow::Sampler)>,
    /// [finished, being drawn]: two copies, so a pass can read its own previous frame while writing the next one.
    buffers: Option<[Tex; 2]>,
    mips: bool,
}

pub struct Player {
    gl: Arc<glow::Context>,
    passes: Vec<Pass>,
    textures: Vec<glow::Texture>,
    programs: Vec<glow::Program>,
    samplers: HashMap<(String, String), glow::Sampler>,
    vao: glow::VertexArray,
    fbo: glow::Framebuffer,
    frame: i32,
    time: f64,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str { v[key].as_str().unwrap_or("") }

/// Shadertoy stores the six cubemap faces as name.ext, name_1.ext ... name_5.ext
pub fn cube_faces(path: &str) -> Vec<String> {
    let (name, ext) = path.rsplit_once('.').unwrap_or((path, ""));
    std::iter::once(path.to_string()).chain((1..6).map(|n| format!("{name}_{n}.{ext}"))).collect()
}

fn fragment_source(kind: Kind, code: &str, common: &str, inputs: &[Option<&Value>; 4]) -> String {
    let samplers: String = inputs.iter().enumerate().map(|(n, input)| {
        let ty = match input.map(|i| text(i, "type")) { Some("cubemap") => "samplerCube", Some("volume") => "sampler3D", _ => "sampler2D" };
        format!("uniform {ty} iChannel{n};\n")
    }).collect();
    let main = match kind { Kind::Image => IMAGE_MAIN, Kind::Buffer => BUFFER_MAIN, Kind::Cubemap => CUBE_MAIN };
    format!("#version 300 es
#define HW_PERFORMANCE 1
precision highp float; precision highp int;
precision highp sampler2D; precision highp samplerCube; precision highp sampler3D;
uniform vec3 iResolution; uniform float iTime, iTimeDelta, iFrameRate, iSampleRate; uniform int iFrame;
uniform float iChannelTime[4]; uniform vec3 iChannelResolution[4]; uniform vec4 iMouse, iDate;
{samplers}out vec4 st_out;
{common}
#line 1
{code}
{main}")
}

pub fn build_program(gl: &glow::Context, fragment: &str, name: &str) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program()?;
        let mut error = None;
        for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, source);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) { error.get_or_insert(gl.get_shader_info_log(shader)); }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader); // stays alive until the program goes
        }
        if error.is_none() {
            gl.link_program(program);
            if !gl.get_program_link_status(program) { error = Some(gl.get_program_info_log(program)); }
        }
        match error {
            None => Ok(program),
            Some(log) => { gl.delete_program(program); Err(format!("{name}: {}", log.trim())) }
        }
    }
}

impl Player {
    pub fn new(gl: Arc<glow::Context>, shader: &Value, width: i32, height: i32) -> Result<Player, String> {
        let (vao, fbo) = unsafe {
            // Sampling across cube edges is always smooth in WebGL, but has to be switched on in desktop OpenGL.
            gl.enable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
            (gl.create_vertex_array()?, gl.create_framebuffer()?)
        };
        let mut player = Player {
            gl, passes: vec![], textures: vec![], programs: vec![], samplers: HashMap::new(), vao, fbo, frame: 0, time: 0.0,
        };
        player.load(shader, width, height)?; // on failure, dropping the player frees whatever was made so far
        Ok(player)
    }

    fn load(&mut self, shader: &Value, width: i32, height: i32) -> Result<(), String> {
        let empty = vec![];
        let all = shader["renderpass"].as_array().unwrap_or(&empty);
        let common: Vec<&str> = all.iter().filter(|p| text(p, "type") == "common").map(|p| text(p, "code")).collect();
        let out_id = |p: &Value| text(&p["outputs"][0], "id").to_string();
        let mut sources: Vec<(Kind, &Value)> = all.iter().filter_map(|p| Some((match text(p, "type") {
            "image" => Kind::Image, "buffer" => Kind::Buffer, "cubemap" => Kind::Cubemap, _ => return None,
        }, p))).collect();
        sources.sort_by_key(|(kind, p)| (*kind as u8, BUFFER_IDS.iter().position(|id| *id == out_id(p))));
        if sources.last().map(|s| s.0) != Some(Kind::Image) { return Err("This shader has no Image pass.".into()); }

        let ids: Vec<String> = sources.iter().map(|(_, p)| out_id(p)).collect();
        let inputs_of = |p: &'_ Value| p["inputs"].as_array().cloned().unwrap_or_default();
        let all_inputs: Vec<Value> = sources.iter().flat_map(|(_, p)| inputs_of(p)).collect();
        // Match by id only: Shadertoy labels buffer inputs "texture".
        let source_pass = |input: &Value| ids.iter().zip(&sources).position(|(id, s)| s.0 != Kind::Image && id == text(input, "id"));

        for (index, (kind, p)) in sources.iter().enumerate() {
            let inputs = inputs_of(p);
            let by_channel: [Option<&Value>; 4] = std::array::from_fn(|n| inputs.iter().find(|i| i["channel"].as_u64() == Some(n as u64)));
            let name = if text(p, "name").is_empty() { text(p, "type") } else { text(p, "name") };
            let program = build_program(&self.gl, &fragment_source(*kind, text(p, "code"), &common.join("\n"), &by_channel), name)?;
            self.programs.push(program);
            let uniforms = UNIFORMS.iter().filter_map(|u| Some((*u, unsafe { self.gl.get_uniform_location(program, u) }?))).collect();
            let mips = all_inputs.iter().any(|i| text(i, "id") == ids[index] && text(&i["sampler"], "filter") == "mipmap");
            let (size, buffers) = match kind {
                Kind::Image => ((width, height), None),
                Kind::Buffer => ((width, height), Some([self.buffer(width, height)?, self.buffer(width, height)?])),
                Kind::Cubemap => ((CUBE_SIZE, CUBE_SIZE), Some([self.cube_buffer()?, self.cube_buffer()?])),
            };
            if mips { for b in buffers.iter().flatten() { self.make_mips(b); } }

            let mut channels = vec![];
            for input in by_channel {
                let source = match input {
                    None => Source::Fixed(self.black(glow::TEXTURE_2D)?),
                    Some(i) => match source_pass(i) { Some(n) => Source::Pass(n), None => Source::Fixed(self.load_input(i, &shader["media"])?) },
                };
                let sampler = input.map(|i| &i["sampler"]).unwrap_or(&Value::Null);
                channels.push((source, self.sampler(text(sampler, "filter"), text(sampler, "wrap"))?));
            }
            self.passes.push(Pass { kind: *kind, program, uniforms, size, channels, buffers, mips });
        }
        Ok(())
    }

    // --- textures ---
    fn texture(&mut self, target: u32, size: [i32; 3], upload: impl FnOnce(&glow::Context)) -> Result<Tex, String> {
        unsafe {
            let id = self.gl.create_texture()?;
            self.textures.push(id);
            self.gl.bind_texture(target, Some(id));
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            upload(&self.gl);
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            Ok(Tex { target, id, size: size.map(|v| v as f32) })
        }
    }

    fn make_mips(&self, t: &Tex) {
        unsafe { self.gl.bind_texture(t.target, Some(t.id)); self.gl.generate_mipmap(t.target); }
    }

    fn buffer(&mut self, w: i32, h: i32) -> Result<Tex, String> {
        // OpenGL leaves new textures undefined, so start them at zero like WebGL does.
        let zeros = vec![0u8; (w * h * 16) as usize];
        self.texture(glow::TEXTURE_2D, [w, h, 1], |gl| unsafe {
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, w, h, 0, glow::RGBA, glow::FLOAT, glow::PixelUnpackData::Slice(Some(&zeros)));
        })
    }

    fn cube_buffer(&mut self) -> Result<Tex, String> {
        let zeros = vec![0u8; (CUBE_SIZE * CUBE_SIZE * 8) as usize];
        self.texture(glow::TEXTURE_CUBE_MAP, [CUBE_SIZE, CUBE_SIZE, 1], |gl| for f in 0..6 { unsafe {
            gl.tex_image_2d(glow::TEXTURE_CUBE_MAP_POSITIVE_X + f, 0, glow::RGBA16F as i32, CUBE_SIZE, CUBE_SIZE, 0, glow::RGBA, glow::HALF_FLOAT, glow::PixelUnpackData::Slice(Some(&zeros)));
        } })
    }

    fn pixels(&mut self, w: i32, h: i32, srgb: bool, faces: &[Vec<u8>]) -> Result<Tex, String> {
        let internal = if srgb { glow::SRGB8_ALPHA8 } else { glow::RGBA8 } as i32;
        let target = if faces.len() == 6 { glow::TEXTURE_CUBE_MAP } else { glow::TEXTURE_2D };
        let t = self.texture(target, [w, h, 1], |gl| for (f, data) in faces.iter().enumerate() { unsafe {
            let face = if faces.len() == 6 { glow::TEXTURE_CUBE_MAP_POSITIVE_X + f as u32 } else { target };
            gl.tex_image_2d(face, 0, internal, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        } })?;
        self.make_mips(&t);
        Ok(t)
    }

    fn volume(&mut self, size: [i32; 3], single: bool, data: &[u8]) -> Result<Tex, String> {
        let (internal, format, bytes) = if single { (glow::R8, glow::RED, 1) } else { (glow::RGBA8, glow::RGBA, 4) };
        let [x, y, z] = size;
        let needed = [x, y, z].iter().try_fold(bytes, |n: usize, v| n.checked_mul(usize::try_from(*v).ok()?));
        let data = needed.and_then(|n| data.get(..n)).ok_or("A 3D texture in this shader is damaged.")?;
        let t = self.texture(glow::TEXTURE_3D, size, |gl| unsafe {
            gl.tex_image_3d(glow::TEXTURE_3D, 0, internal as i32, x, y, z, 0, format, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        })?;
        self.make_mips(&t);
        Ok(t)
    }

    fn black(&mut self, target: u32) -> Result<Tex, String> {
        match target {
            glow::TEXTURE_CUBE_MAP => self.pixels(1, 1, false, &vec![vec![0; 4]; 6]),
            glow::TEXTURE_3D => self.volume([1, 1, 1], false, &[0; 4]),
            _ => self.pixels(1, 1, false, &[vec![0; 4]]),
        }
    }

    fn noise(&mut self) -> Result<Tex, String> {
        let mut seed = 0x9E37_79B9u32;
        let mut random = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed >> 24) as u8 };
        let base: Vec<[u8; 2]> = (0..65536).map(|_| [random(), random()]).collect();
        // Common "3D noise from a 2D texture" code relies on red being green shifted by (37, 239).
        let data = (0..65536usize).flat_map(|i| {
            let shifted = base[(((i >> 8) + 239) & 255) << 8 | ((i & 255) + 37) & 255];
            [shifted[0], base[i][0], shifted[1], base[i][1]]
        }).collect();
        self.pixels(256, 256, false, &[data])
    }

    fn load_input(&mut self, input: &Value, media: &Value) -> Result<Tex, String> {
        let path = text(input, "filepath");
        let sampler = &input["sampler"];
        let (flip, srgb) = (text(sampler, "vflip") == "true", text(sampler, "srgb") == "true");
        let bytes = |path: &str| decode_data_url(media[path].as_str()?);
        let picture = |path: &str| -> Result<Option<image::RgbaImage>, String> {
            let Some(data) = bytes(path) else { return Ok(None) };
            let mut img = image::load_from_memory(&data).map_err(|e| format!("A picture in this shader can't be read: {e}"))?.into_rgba8();
            if flip { image::imageops::flip_vertical_in_place(&mut img); }
            Ok(Some(img))
        };
        match text(input, "type") {
            "texture" if path == "noise" => self.noise(),
            "texture" => match picture(path)? {
                Some(img) => self.pixels(img.width() as i32, img.height() as i32, srgb, &[img.into_raw()]),
                None => self.black(glow::TEXTURE_2D),
            },
            "cubemap" => {
                let faces: Vec<_> = cube_faces(path).iter().map(|f| picture(f)).collect::<Result<Option<Vec<_>>, _>>()?.unwrap_or_default();
                if faces.len() != 6 || faces.iter().any(|f| f.dimensions() != faces[0].dimensions()) { return self.black(glow::TEXTURE_CUBE_MAP); }
                let (w, h) = faces[0].dimensions();
                self.pixels(w as i32, h as i32, srgb, &faces.into_iter().map(|f| f.into_raw()).collect::<Vec<_>>())
            }
            "volume" => match bytes(path) {
                Some(data) if data.len() > 20 => { // 20-byte header: magic, x, y, z, channels
                    let size = [4, 8, 12].map(|o| i32::from_le_bytes(data[o..o + 4].try_into().unwrap()));
                    self.volume(size, data[16] == 1, &data[20..])
                }
                _ => self.black(glow::TEXTURE_3D),
            },
            // shortcut: video, music, microphone, webcam and keyboard inputs read as black/silent; add when a shader needs them
            _ => self.black(glow::TEXTURE_2D),
        }
    }

    fn sampler(&mut self, filter: &str, wrap: &str) -> Result<glow::Sampler, String> {
        let key = (filter.to_string(), wrap.to_string());
        if let Some(s) = self.samplers.get(&key) { return Ok(*s); }
        unsafe {
            let s = self.gl.create_sampler()?;
            let wrap = if wrap == "repeat" { glow::REPEAT } else { glow::CLAMP_TO_EDGE };
            for axis in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T, glow::TEXTURE_WRAP_R] { self.gl.sampler_parameter_i32(s, axis, wrap as i32); }
            let (min, mag) = match filter { "nearest" => (glow::NEAREST, glow::NEAREST), "mipmap" => (glow::LINEAR_MIPMAP_LINEAR, glow::LINEAR), _ => (glow::LINEAR, glow::LINEAR) };
            self.gl.sampler_parameter_i32(s, glow::TEXTURE_MIN_FILTER, min as i32);
            self.gl.sampler_parameter_i32(s, glow::TEXTURE_MAG_FILTER, mag as i32);
            self.samplers.insert(key, s);
            Ok(s)
        }
    }

    // --- drawing ---
    /// Draws the next frame, `dt` seconds after the last, into `target` (None = the window).
    pub fn draw(&mut self, dt: f64, target: Option<glow::Framebuffer>) {
        self.time += dt;
        let time = self.time as f32;
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let seconds = now.wHour as f32 * 3600.0 + now.wMinute as f32 * 60.0 + now.wSecond as f32 + now.wMilliseconds as f32 / 1000.0;
        let gl = self.gl.clone();
        unsafe {
            for state in [glow::BLEND, glow::SCISSOR_TEST, glow::DEPTH_TEST, glow::CULL_FACE, glow::STENCIL_TEST, glow::FRAMEBUFFER_SRGB] { gl.disable(state); }
            gl.color_mask(true, true, true, true);
            gl.bind_vertex_array(Some(self.vao));
            for i in 0..self.passes.len() {
                let reads: Vec<Tex> = self.passes[i].channels.iter().map(|(source, _)| match source {
                    Source::Fixed(t) => *t,
                    Source::Pass(n) => self.passes[*n].buffers.unwrap()[0],
                }).collect();
                let p = &mut self.passes[i];
                let u = |name: &str| p.uniforms.get(name);
                gl.use_program(Some(p.program));
                gl.viewport(0, 0, p.size.0, p.size.1);
                gl.uniform_3_f32(u("iResolution"), p.size.0 as f32, p.size.1 as f32, 1.0);
                gl.uniform_1_f32(u("iTime"), time);
                gl.uniform_1_f32(u("iTimeDelta"), dt as f32);
                gl.uniform_1_f32(u("iFrameRate"), if dt > 0.0 { 1.0 / dt as f32 } else { 60.0 });
                gl.uniform_1_f32(u("iSampleRate"), 44100.0);
                gl.uniform_1_i32(u("iFrame"), self.frame);
                gl.uniform_4_f32(u("iMouse"), 0.0, 0.0, 0.0, 0.0);
                gl.uniform_4_f32(u("iDate"), now.wYear as f32, now.wMonth as f32 - 1.0, now.wDay as f32, seconds);
                gl.uniform_1_f32_slice(u("iChannelTime"), &[time; 4]);
                gl.uniform_3_f32_slice(u("iChannelResolution"), &reads.iter().flat_map(|t| t.size).collect::<Vec<_>>());
                for (n, t) in reads.iter().enumerate() {
                    gl.active_texture(glow::TEXTURE0 + n as u32);
                    gl.bind_texture(t.target, Some(t.id));
                    gl.bind_sampler(n as u32, Some(p.channels[n].1));
                    gl.uniform_1_i32(u(["iChannel0", "iChannel1", "iChannel2", "iChannel3"][n]), n as i32);
                }
                let Some(buffers) = &mut p.buffers else {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, target);
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                    continue;
                };
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
                let faces = if p.kind == Kind::Cubemap { 6 } else { 1 };
                for f in 0..faces {
                    let face = if faces == 6 { glow::TEXTURE_CUBE_MAP_POSITIVE_X + f } else { glow::TEXTURE_2D };
                    gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, face, Some(buffers[1].id), 0);
                    gl.uniform_1_i32(p.uniforms.get("st_face"), f as i32);
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
                buffers.swap(0, 1);
                if p.mips {
                    gl.active_texture(glow::TEXTURE0);
                    gl.bind_texture(buffers[0].target, Some(buffers[0].id));
                    gl.generate_mipmap(buffers[0].target);
                }
            }
            // Leave nothing behind that would affect whoever draws next.
            for n in 0..4 { gl.bind_sampler(n, None); }
            gl.active_texture(glow::TEXTURE0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_vertex_array(None);
        }
        self.frame += 1;
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            for t in &self.textures { self.gl.delete_texture(*t); }
            for p in &self.programs { self.gl.delete_program(*p); }
            for s in self.samplers.values() { self.gl.delete_sampler(*s); }
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_framebuffer(self.fbo);
        }
    }
}

pub fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(url.split_once(";base64,")?.1).ok()
}

/// A picture to draw into instead of the window.
pub struct Target { pub texture: glow::Texture, pub fbo: glow::Framebuffer, pub width: i32, pub height: i32 }

impl Target {
    pub fn new(gl: &glow::Context, width: i32, height: i32) -> Result<Target, String> {
        unsafe {
            let (texture, fbo) = (gl.create_texture()?, gl.create_framebuffer()?);
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            // The catalogue window expects sRGB textures; with any other kind it would brighten the colours a second time.
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::SRGB8_ALPHA8 as i32, width, height, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            for (key, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            Ok(Target { texture, fbo, width, height })
        }
    }

    /// RGBA rows, bottom row first.
    pub fn read(&self, gl: &glow::Context) -> Vec<u8> {
        let mut data = vec![0; (self.width * self.height * 4) as usize];
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.read_pixels(0, 0, self.width, self.height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut data)));
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(gl: &Arc<glow::Context>, renderpass: Value, frames: usize) -> [u8; 3] {
        let mut p = Player::new(gl.clone(), &json!({ "renderpass": renderpass }), 8, 8).unwrap();
        let target = Target::new(gl, 8, 8).unwrap();
        for _ in 0..frames { p.draw(0.5, Some(target.fbo)); }
        let px = target.read(gl);
        assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
        px[(4 * 8 + 4) * 4..][..3].try_into().unwrap()
    }
    fn check(name: &str, got: [u8; 3], want: [f64; 3]) {
        assert!(got.iter().zip(want).all(|(g, w)| (*g as f64 - w).abs() <= 1.0), "{name}: got {got:?}, want {want:?}");
    }
    fn buf(n: usize, channel: u32, filter: &str) -> Value { // laid out the way Shadertoy sends it
        json!({ "id": BUFFER_IDS[n], "type": "texture", "filepath": "/media/previz/buffer00.png", "channel": channel, "sampler": { "filter": filter, "wrap": "clamp" } })
    }
    fn pass(ty: &str, id: &str, code: &str, inputs: Vec<Value>) -> Value {
        json!({ "type": ty, "name": ty, "code": code, "inputs": inputs, "outputs": [{ "id": id, "channel": 0 }] })
    }
    fn image(code: &str, inputs: Vec<Value>) -> Value { pass("image", "4dfGRr", code, inputs) }

    #[test]
    fn plays_like_shadertoy() {
        let window = crate::play::GlWindow::new(0, 0, 8, 8, false).unwrap();
        let gl = &window.gl;
        let near = "nearest";
        const READ: &str = "void mainImage(out vec4 c, in vec2 p) { c = texelFetch(iChannel0, ivec2(p), 0); }";

        // Listed out of order on purpose. A counts frames through its own history, B adds to this frame's A.
        check("buffers", run(gl, json!([
            image("void mainImage(out vec4 c, in vec2 p) { c = vec4(texelFetch(iChannel0, ivec2(p), 0).x, texelFetch(iChannel1, ivec2(p), 0).x, 0, 1) * STEP; }", vec![buf(0, 0, near), buf(1, 1, near)]),
            pass("buffer", BUFFER_IDS[1], "void mainImage(out vec4 c, in vec2 p) { c = texelFetch(iChannel0, ivec2(p), 0) + 10.0; }", vec![buf(0, 0, near)]),
            pass("common", "", "#define STEP (10.0 / 255.0)", vec![]),
            pass("buffer", BUFFER_IDS[0], "void mainImage(out vec4 c, in vec2 p) { c = texelFetch(iChannel0, ivec2(p), 0) + 1.0; }", vec![buf(0, 0, near)]),
        ]), 3), [30.0, 130.0, 0.0]);

        // A reads D, which runs after it, so A must see last frame's D.
        check("previous frame", run(gl, json!([
            pass("buffer", BUFFER_IDS[0], READ, vec![buf(3, 0, near)]),
            pass("buffer", BUFFER_IDS[3], "void mainImage(out vec4 c, in vec2 p) { c = vec4(float(iFrame) * 20.0 / 255.0); }", vec![]),
            image(READ, vec![buf(0, 0, near)]),
        ]), 3), [20.0; 3]);

        check("mipmapped buffer", run(gl, json!([
            pass("buffer", BUFFER_IDS[0], "void mainImage(out vec4 c, in vec2 p) { c = vec4(p.x < 4.0 ? 1.0 : 0.0); }", vec![]),
            image("void mainImage(out vec4 c, in vec2 p) { c = textureLod(iChannel0, vec2(0.5), 3.0); }", vec![buf(0, 0, "mipmap")]),
        ]), 3), [127.5; 3]);

        // The direction a cube face is drawn with must be the direction it is read back with.
        for d in [[0.9, 0.3, -0.5], [-0.9, 0.3, -0.5], [0.3, 0.9, -0.5], [0.3, -0.9, -0.5], [0.3, -0.5, 0.9], [0.3, -0.5, -0.9f64]] {
            let len = d.iter().map(|v| v * v).sum::<f64>().sqrt();
            check("cubemap", run(gl, json!([
                pass("cubemap", "4dX3Rr", "void mainCubemap(out vec4 c, in vec2 p, in vec3 ro, in vec3 rd) { c = vec4(rd * 0.5 + 0.5, 1); }", vec![]),
                image(&format!("void mainImage(out vec4 c, in vec2 p) {{ c = texture(iChannel0, vec3({}, {}, {})); }}", d[0], d[1], d[2]),
                    vec![json!({ "id": "4dX3Rr", "type": "cubemap", "channel": 0, "sampler": { "filter": near, "wrap": "clamp" } })]),
            ]), 1), d.map(|v| (v / len * 0.5 + 0.5) * 255.0));
        }

        check("time", run(gl, json!([image("void mainImage(out vec4 c, in vec2 p) { c = vec4(iTime / 10.0, iResolution.x / 255.0, 0, 1); }", vec![])]), 3), [38.0, 8.0, 0.0]);

        assert!(Player::new(gl.clone(), &json!({ "renderpass": [image("nonsense", vec![])] }), 8, 8).is_err());
        assert!(Player::new(gl.clone(), &json!({ "renderpass": [] }), 8, 8).is_err());
    }
}
