#include "video_draw.h"

#include <epoxy/gl.h>

namespace video {
namespace {
constexpr char vertex[] = R"(
void main() {
  vec2 p = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0);
  gl_Position = vec4(p, 0.0, 1.0);
}
)";

// Upload 10-bit samples as two bytes, even on GLES without normalized
// 16-bit textures. For P010 the pair of chroma samples fills one RGBA texel.
constexpr char fragment[] = R"(
precision highp float;
uniform highp sampler2D luma, chroma, third;
uniform vec2 weights;
uniform vec2 chromaOrigin;
uniform vec3 black;
uniform mat3 matrix;
uniform bool planar;
out vec4 colour;
vec2 unpackChroma(ivec2 p) {
  vec4 uv = texelFetch(chroma, p, 0);
  vec2 v = planar ? texelFetch(third, p, 0).rg : uv.ba;
  return vec2(dot(uv.rg, weights), dot(v, weights));
}
vec2 upsample(ivec2 p) {
  ivec2 size = textureSize(chroma, 0);
  vec2 pos = (vec2(p) - chromaOrigin) * 0.5;
  if (weights.y == 0.0) {
    vec2 coord = (pos + 0.5) / vec2(size);
    vec2 uv = texture(chroma, coord).rg;
    if (planar) uv.y = texture(third, coord).r;
    return uv * weights.x;
  }
  // Reconstruct before interpolation. Filtering the split bytes at
  // texture precision loses low bits and creates errors at byte carries.
  pos = clamp(pos, vec2(0), vec2(size - 1));
  ivec2 a = ivec2(pos), b = min(a + 1, size - 1);
  vec2 f = fract(pos);
  return mix(mix(unpackChroma(a), unpackChroma(ivec2(b.x, a.y)), f.x),
             mix(unpackChroma(ivec2(a.x, b.y)), unpackChroma(b), f.x), f.y);
}
void main() {
  ivec2 p = ivec2(gl_FragCoord.xy);
  float y = dot(texelFetch(luma, p, 0).rg, weights);
  colour = vec4(matrix * (vec3(y, upsample(p)) - black), 1.0);
}
)";

GLuint link() {
  const GLuint program = glCreateProgram();
  if (!program) return 0;
  const auto compile = [program](GLenum type, const char* source) {
    const GLuint shader = glCreateShader(type);
    if (!shader) return false;
    const char* parts[] = {
        epoxy_is_desktop_gl() ? "#version 330 core\n" : "#version 300 es\n",
        source};
    glShaderSource(shader, 2, parts, nullptr);
    glCompileShader(shader);
    GLint ok = 0;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &ok);
    if (ok) glAttachShader(program, shader);
    glDeleteShader(shader);
    return ok != 0;
  };
  if (compile(GL_VERTEX_SHADER, vertex) &&
      compile(GL_FRAGMENT_SHADER, fragment)) {
    glLinkProgram(program);
    GLint ok = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &ok);
    if (ok) return program;
  }
  glDeleteProgram(program);
  return 0;
}

// GL can keep several error flags. Never spin on a broken context, or
// attempt a second upload (even the transparent clear) after context loss.
GLenum errors(bool& lost) {
  GLenum first = GL_NO_ERROR;
  for (int i = 0; i < 16; ++i) {
    const GLenum error = glGetError();
    if (error == GL_NO_ERROR) return first;
    if (error == GL_CONTEXT_LOST) break;
    if (!first) first = error;
  }
  lost = true;
  return GL_CONTEXT_LOST;
}

// Flutter shares this context with us and caches its state.
struct State {
  const bool& lost;
  const bool modern = epoxy_gl_version() >= (epoxy_is_desktop_gl() ? 33 : 30);
  GLint active, textures[3], samplers[3], alignment, row, skip_x, skip_y,
      unpack;
  GLint program, framebuffer, viewport[4], vao;
  GLboolean mask[4], enabled[7];
  static constexpr GLenum flags[] = {
      GL_BLEND,     GL_SCISSOR_TEST, GL_DEPTH_TEST,        GL_STENCIL_TEST,
      GL_CULL_FACE, GL_DITHER,       GL_RASTERIZER_DISCARD};

  explicit State(const bool& lost) : lost(lost) {
    glGetIntegerv(GL_ACTIVE_TEXTURE, &active);
    glGetIntegerv(GL_UNPACK_ALIGNMENT, &alignment);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    for (int i = 0; i < (modern ? 3 : 1); ++i) {
      glActiveTexture(GL_TEXTURE0 + i);
      glGetIntegerv(GL_TEXTURE_BINDING_2D, &textures[i]);
      if (modern) {
        glGetIntegerv(GL_SAMPLER_BINDING, &samplers[i]);
        glBindSampler(i, 0);
      }
    }
    glActiveTexture(GL_TEXTURE0);
    if (!modern) return;
    glGetIntegerv(GL_PIXEL_UNPACK_BUFFER_BINDING, &unpack);
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    glGetIntegerv(GL_UNPACK_ROW_LENGTH, &row);
    glGetIntegerv(GL_UNPACK_SKIP_PIXELS, &skip_x);
    glGetIntegerv(GL_UNPACK_SKIP_ROWS, &skip_y);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    glPixelStorei(GL_UNPACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_UNPACK_SKIP_ROWS, 0);
    glGetIntegerv(GL_CURRENT_PROGRAM, &program);
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &framebuffer);
    glGetIntegerv(GL_VERTEX_ARRAY_BINDING, &vao);
    glGetIntegerv(GL_VIEWPORT, viewport);
    glGetBooleanv(GL_COLOR_WRITEMASK, mask);
    glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
    for (size_t i = 0; i < G_N_ELEMENTS(flags); ++i) {
      enabled[i] = glIsEnabled(flags[i]);
      glDisable(flags[i]);
    }
  }

  ~State() {
    if (lost) return;
    for (int i = 0; i < (modern ? 3 : 1); ++i) {
      glActiveTexture(GL_TEXTURE0 + i);
      glBindTexture(GL_TEXTURE_2D, textures[i]);
      if (modern) glBindSampler(i, samplers[i]);
    }
    glActiveTexture(active);
    glPixelStorei(GL_UNPACK_ALIGNMENT, alignment);
    if (!modern) return;
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, unpack);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, row);
    glPixelStorei(GL_UNPACK_SKIP_PIXELS, skip_x);
    glPixelStorei(GL_UNPACK_SKIP_ROWS, skip_y);
    glUseProgram(program);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, framebuffer);
    glBindVertexArray(vao);
    glViewport(viewport[0], viewport[1], viewport[2], viewport[3]);
    glColorMask(mask[0], mask[1], mask[2], mask[3]);
    for (size_t i = 0; i < G_N_ELEMENTS(flags); ++i)
      if (enabled[i]) glEnable(flags[i]);
  }
};

void bind(GLuint& texture, GLint filter) {
  if (!texture) glGenTextures(1, &texture);
  glBindTexture(GL_TEXTURE_2D, texture);
  glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
  glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter);
  glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
  glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
}
}  // namespace

// Return the failed stage, without logging driver text or media details.
const char* Draw::convert(const GstVideoFrame& pixels, const Conversion& colour) {
  if (!program) program = link();
  if (!program || errors(lost)) return "link";
  if (!framebuffer) glGenFramebuffers(1, &framebuffer);
  if (!framebuffer) return "framebuffer";
  glBindFramebuffer(GL_DRAW_FRAMEBUFFER, framebuffer);
  glFramebufferTexture2D(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                         GL_TEXTURE_2D, output, 0);
  if (glCheckFramebufferStatus(GL_DRAW_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE ||
      errors(lost))
    return "framebuffer";
  glUseProgram(program);
  const auto location = [this](const char* name) {
    return glGetUniformLocation(program, name);
  };
  glUniform2fv(location("weights"), 1, colour.unpack);
  // As in GstVideoChromaResample, axes without a cositing flag are centred.
  const auto site = pixels.info.chroma_site;
  glUniform2f(location("chromaOrigin"),
              site & GST_VIDEO_CHROMA_SITE_H_COSITED ? 0.f : .5f,
              site & GST_VIDEO_CHROMA_SITE_V_COSITED ? 0.f : .5f);
  glUniform3fv(location("black"), 1, colour.black);
  glUniformMatrix3fv(location("matrix"), 1, GL_FALSE, colour.matrix);
  glUniform1i(location("planar"), colour.planes == 3);
  glUniform1i(location("luma"), 0);
  glUniform1i(location("chroma"), 1);
  glUniform1i(location("third"), colour.planes == 3 ? 2 : 1);
  const bool resize = input_width != width || input_height != height ||
                      input_format != GST_VIDEO_FRAME_FORMAT(&pixels);
  for (int i = 0; i < colour.planes; ++i) {
    glActiveTexture(GL_TEXTURE0 + i);
    bind(inputs[i], i && colour.bytes == 1 ? GL_LINEAR : GL_NEAREST);
    const int bytes = colour.bytes * (i && colour.planes == 2 ? 2 : 1);
    if (pixels.info.stride[i] % bytes) return "upload stride";
    const GLenum format = bytes == 1 ? GL_RED : bytes == 2 ? GL_RG : GL_RGBA;
    const GLint storage = bytes == 1 ? GL_R8 : bytes == 2 ? GL_RG8 : GL_RGBA8;
    glPixelStorei(GL_UNPACK_ROW_LENGTH, pixels.info.stride[i] / bytes);
    const int w = i ? (width + 1) / 2 : width;
    const int h = i ? (height + 1) / 2 : height;
    if (resize)
      glTexImage2D(GL_TEXTURE_2D, 0, storage, w, h, 0, format, GL_UNSIGNED_BYTE,
                   pixels.data[i]);
    else
      glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, format, GL_UNSIGNED_BYTE,
                      pixels.data[i]);
  }
#ifdef LALIA_PLAYER_CHECK
  if (inject_upload_error) glPixelStorei(GL_UNPACK_ALIGNMENT, 3);
#endif
  if (errors(lost)) return "upload";
  input_format = GST_VIDEO_FRAME_FORMAT(&pixels);
  input_width = width;
  input_height = height;
  if (!vao) glGenVertexArrays(1, &vao);
  glBindVertexArray(vao);
  glViewport(0, 0, width, height);
  glDrawArrays(GL_TRIANGLES, 0, 3);
  return errors(lost) ? "draw" : nullptr;
}

bool Draw::upload(const Frame* frame) {
  used_planes = false;
  // Only errors after this boundary belong to this upload.
  if (lost || errors(lost) == GL_CONTEXT_LOST) return false;
  const State state(lost);
  if (errors(lost)) return false;
  const int w = frame ? frame->pixels.info.width : 1;
  const int h = frame ? frame->pixels.info.height : 1;
  bind(output, GL_LINEAR);
  Conversion colour;
  if (frame && state.modern && !refused &&
      conversion(frame->pixels.info, colour)) {
    if (width != w || height != h)
      glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, w, h, 0, GL_RGBA,
                   GL_UNSIGNED_BYTE, nullptr);
    width = w;
    height = h;
    const char* failed =
        errors(lost) ? "output allocation" : convert(frame->pixels, colour);
    if (!failed) {
      used_planes = true;
      return true;
    }
    if (lost || errors(lost) == GL_CONTEXT_LOST) return false;
    refused = true;
    g_message("Video plane %s failed (%s %dx%d); using RGBA for this source",
              failed, GST_VIDEO_INFO_NAME(&frame->pixels.info), w, h);
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, output);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
  }
  const uint8_t transparent[4]{};
  // Returning to RGBA or clearing a slot no longer needs the plane storage.
  if (inputs[0]) {
    glDeleteTextures(3, inputs);
    inputs[0] = inputs[1] = inputs[2] = 0;
    input_format = GST_VIDEO_FORMAT_UNKNOWN;
  }
  const void* data = transparent;
  std::unique_ptr<Frame> converted;
  if (frame) {
    if (GST_VIDEO_FRAME_FORMAT(&frame->pixels) != GST_VIDEO_FORMAT_RGBA ||
        frame->pixels.info.stride[0] != w * 4) {
      // Show even the first refused picture (it may be a paused preroll).
      // Have the streaming thread convert subsequent film pictures.
      if (frame->film) frame->film->software.store(true);
      converted = frame->rgba();
      if (!converted) return false;
      frame = converted.get();
    }
    data = frame->pixels.data[0];
  }
  glTexImage2D(GL_TEXTURE_2D, 0, state.modern ? GL_RGBA8 : GL_RGBA, w, h, 0,
               GL_RGBA, GL_UNSIGNED_BYTE, data);
  if (errors(lost)) return false;
  width = w;
  height = h;
  return true;
}
}  // namespace video
