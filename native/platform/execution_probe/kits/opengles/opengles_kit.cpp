#include "opengles_kit.h"
#include "../audio/audio_kit.h"
#include "harmony_surface_state.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <dlfcn.h>
#include <mutex>
#if defined(__OHOS__)
#include <native_window/external_window.h>
#elif defined(__ANDROID__)
#include <android/native_window.h>
#endif
#include <sys/mman.h>
#include <unistd.h>
#include <unordered_map>
#include <vector>

#if defined(__aarch64__) && defined(HM_HAS_AOT_TARGET)
namespace hm::probe::kits {
namespace {

#if defined(__OHOS__)
using HostNativeWindow = OHNativeWindow;
inline void HostDestroyNativeWindow(HostNativeWindow *win, bool cleanCache)
{
    if (!win) return;
    if (cleanCache) OH_NativeWindow_CleanCache(win);
    OH_NativeWindow_DestroyNativeWindow(win);
}
#elif defined(__ANDROID__)
using HostNativeWindow = ANativeWindow;
inline void HostDestroyNativeWindow(HostNativeWindow *win, bool /*cleanCache*/)
{
    if (win) ANativeWindow_release(win);
}
#else
using HostNativeWindow = void;
inline void HostDestroyNativeWindow(HostNativeWindow *, bool) {}
#endif

// Minimal EGL / GLES2/3 types & constants (avoids NDK header include path issues).
using EGLDisplay = void *;
using EGLConfig = void *;
using EGLContext = void *;
using EGLSurface = void *;
using EGLint = int32_t;
using EGLBoolean = uint32_t;
using GLenum = uint32_t;
using GLboolean = uint8_t;
using GLbitfield = uint32_t;
using GLint = int32_t;
using GLsizei = int32_t;
using GLuint = uint32_t;
using GLfloat = float;
using GLclampf = float;
using GLintptr = intptr_t;
using GLsizeiptr = intptr_t;
using GLubyte = uint8_t;
using GLubytePtr = const GLubyte *;
using GLchar = char;

constexpr EGLint EGL_NONE = 0x3038;
constexpr EGLint EGL_RED_SIZE = 0x3024;
constexpr EGLint EGL_GREEN_SIZE = 0x3023;
constexpr EGLint EGL_BLUE_SIZE = 0x3022;
constexpr EGLint EGL_ALPHA_SIZE = 0x3021;
constexpr EGLint EGL_DEPTH_SIZE = 0x3025;
constexpr EGLint EGL_STENCIL_SIZE = 0x3026;
constexpr EGLint EGL_SURFACE_TYPE = 0x3033;
constexpr EGLint EGL_PBUFFER_BIT = 0x0001;
constexpr EGLint EGL_WINDOW_BIT = 0x0004;
constexpr EGLint EGL_RENDERABLE_TYPE = 0x3040;
constexpr EGLint EGL_OPENGL_ES2_BIT = 0x0004;
constexpr EGLint EGL_WIDTH = 0x3057;
constexpr EGLint EGL_HEIGHT = 0x3056;
constexpr EGLint EGL_CONTEXT_CLIENT_VERSION = 0x3098;
constexpr EGLint EGL_OPENGL_ES_API = 0x30A0;

constexpr GLenum GL_RGBA = 0x1908;
constexpr GLenum GL_UNSIGNED_BYTE = 0x1401;
constexpr GLenum GL_VENDOR = 0x1F00;
constexpr GLenum GL_RENDERER = 0x1F01;
constexpr GLenum GL_VERSION = 0x1F02;
constexpr GLenum GL_FRAMEBUFFER = 0x8D40;
constexpr GLenum GL_READ_FRAMEBUFFER = 0x8CA8;
constexpr GLenum GL_DRAW_FRAMEBUFFER = 0x8CA9;
constexpr GLenum GL_SCISSOR_TEST = 0x0C11;
constexpr GLbitfield GL_COLOR_BUFFER_BIT = 0x00004000;
constexpr GLenum GL_LINEAR = 0x2601;
constexpr GLenum GL_RENDERBUFFER = 0x8D41;
constexpr GLenum GL_COLOR_ATTACHMENT0 = 0x8CE0;
constexpr GLenum GL_DEPTH_ATTACHMENT = 0x8D00;
constexpr GLenum GL_STENCIL_ATTACHMENT = 0x8D20;
constexpr GLenum GL_RGBA8 = 0x8058;
constexpr GLenum GL_DEPTH24_STENCIL8 = 0x88F0;
constexpr GLenum GL_FRAMEBUFFER_BINDING = 0x8CA6;
constexpr GLenum GL_FRAMEBUFFER_COMPLETE = 0x8CD5;
constexpr GLenum GL_PACK_ALIGNMENT = 0x0D05;

struct EGLApi {
    void *lib = nullptr;
    EGLDisplay (*getDisplay)(void *) = nullptr;
    EGLBoolean (*initialize)(EGLDisplay, EGLint *, EGLint *) = nullptr;
    EGLBoolean (*bindAPI)(uint32_t) = nullptr;
    EGLBoolean (*chooseConfig)(EGLDisplay, const EGLint *, EGLConfig *, EGLint, EGLint *) = nullptr;
    EGLSurface (*createPbufferSurface)(EGLDisplay, EGLConfig, const EGLint *) = nullptr;
    EGLSurface (*createWindowSurface)(EGLDisplay, EGLConfig, void *, const EGLint *) = nullptr;
    EGLContext (*createContext)(EGLDisplay, EGLConfig, EGLContext, const EGLint *) = nullptr;
    EGLBoolean (*makeCurrent)(EGLDisplay, EGLSurface, EGLSurface, EGLContext) = nullptr;
    EGLBoolean (*swapBuffers)(EGLDisplay, EGLSurface) = nullptr;
    EGLBoolean (*swapInterval)(EGLDisplay, EGLint) = nullptr;
    EGLBoolean (*destroyContext)(EGLDisplay, EGLContext) = nullptr;
    EGLBoolean (*destroySurface)(EGLDisplay, EGLSurface) = nullptr;
    EGLint (*getError)() = nullptr;
    EGLDisplay display = nullptr;
    EGLConfig config = nullptr;
    EGLSurface dummySurface = nullptr;
    EGLSurface windowSurface = nullptr;
    EGLSurface currentSurface = nullptr;
    EGLContext currentContext = nullptr;
    HostNativeWindow *boundWindow = nullptr;
    int32_t winWidth = 0;
    int32_t winHeight = 0;
    bool swapIntervalApplied = false;
    bool ready = false;
};

std::mutex gSurfaceMutex;
HostNativeWindow *gPendingGlesWindow = nullptr;
uint64_t gPendingSurfaceId = 0;
int32_t gPendingWinW = 0;
int32_t gPendingWinH = 0;
bool gSurfaceDirty = false;
std::atomic<bool> gGlesActive {false};
std::atomic<bool> gGlesDirectPresenting {false};
std::atomic<uint64_t> gEglOwnerGuestBegin {0};
std::atomic<uint64_t> gEglOwnerHandle {0};
GLuint gLegacyGlkFbo = 0;
uint64_t gFpsWindowStartNs = 0;
uint64_t gFpsWindowFrames = 0;
uint64_t gFpsDrawNsAcc = 0;
uint64_t gFpsSwapNsAcc = 0;

struct EaglContextState {
    uint64_t api = 2;
    EGLContext eglCtx = nullptr;
    EGLSurface pbufferSurface = nullptr;
    void *drawableLayer = nullptr;
    int32_t drawableW = 0;
    int32_t drawableH = 0;
};

struct GlkViewState {
    void *context = nullptr;
    GLuint fbo = 0;
    GLuint colorRb = 0;
    GLuint depthStencilRb = 0;
    int32_t width = 0;
    int32_t height = 0;
    uint64_t frameCount = 0;
};

struct MachHeader64 {
    uint32_t magic;
    int32_t cputype;
    int32_t cpusubtype;
    uint32_t filetype;
    uint32_t ncmds;
    uint32_t sizeofcmds;
    uint32_t flags;
    uint32_t reserved;
};
struct LoadCommand {
    uint32_t cmd;
    uint32_t cmdsize;
};
struct SegmentCommand64 {
    uint32_t cmd;
    uint32_t cmdsize;
    char segname[16];
    uint64_t vmaddr;
    uint64_t vmsize;
    uint64_t fileoff;
    uint64_t filesize;
    int32_t maxprot;
    int32_t initprot;
    uint32_t nsects;
    uint32_t flags;
};
struct Section64 {
    char sectname[16];
    char segname[16];
    uint64_t addr;
    uint64_t size;
    uint32_t offset;
    uint32_t align;
    uint32_t reloff;
    uint32_t nreloc;
    uint32_t flags;
    uint32_t reserved1;
    uint32_t reserved2;
    uint32_t reserved3;
};

struct CGPoint2 { double x, y; };
struct CGSize2 { double width, height; };
struct CGRect2 { CGPoint2 origin; CGSize2 size; };

PerGuestState<bool> gGlesInstalledByGuest;
void *gGlesLib = nullptr;
EGLApi gEgl {};
std::mutex gEaglMutex;
std::unordered_map<void *, EaglContextState> gEaglContexts;
std::unordered_map<void *, GlkViewState> gGlkViews;
thread_local void *gCurrentEaglContext = nullptr;
thread_local EGLContext gThreadEglContext = nullptr;
thread_local EGLSurface gThreadEglSurface = nullptr;
thread_local GLuint gActiveScreenFbo = 0;
void *gCachedEaglSharegroup = nullptr;
EGLContext gSharedEglContext = nullptr;

// Reusable pixel buffers on the render thread to avoid per-frame allocations.
thread_local std::vector<uint8_t> gReadbackRaw;
thread_local std::vector<uint8_t> gReadbackFlip;

// Cached CoreGraphics / CoreFoundation guest symbols for layer presentation.
struct CgPresentSyms {
    bool resolved = false;
    void *(*cfDataCreate)(void *, const uint8_t *, long) = nullptr;
    void (*cfRelease)(const void *) = nullptr;
    void *(*cgColorSpaceCreateRGB)() = nullptr;
    void *(*cgDataProviderCreateWithCFData)(void *) = nullptr;
    void *(*cgImageCreate)(size_t, size_t, size_t, size_t, size_t, void *, uint32_t, void *, const double *, bool, uint32_t) = nullptr;
    void *rgbColorSpace = nullptr;
};
PerGuestState<CgPresentSyms> gCgSymsByGuest;

CgPresentSyms &ResolveCgSyms()
{
    CgPresentSyms &syms = gCgSymsByGuest.current();
    if (syms.resolved) return syms;
    syms.resolved = true;
    using DlsymFn = void *(*)(void *, const char *);
    const auto dlsymFn = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"));
    if (!dlsymFn) return syms;
    void *const rtld = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
    auto sym = [&](const char *name) -> void * {
        void *p = dlsymFn(rtld, name);
        return p ? reinterpret_cast<void *>(hm_pac_strip_instruction(reinterpret_cast<uint64_t>(p))) : nullptr;
    };
    syms.cfDataCreate = reinterpret_cast<decltype(syms.cfDataCreate)>(sym("CFDataCreate"));
    syms.cfRelease = reinterpret_cast<decltype(syms.cfRelease)>(sym("CFRelease"));
    syms.cgColorSpaceCreateRGB = reinterpret_cast<decltype(syms.cgColorSpaceCreateRGB)>(sym("CGColorSpaceCreateDeviceRGB"));
    syms.cgDataProviderCreateWithCFData = reinterpret_cast<decltype(syms.cgDataProviderCreateWithCFData)>(sym("CGDataProviderCreateWithCFData"));
    syms.cgImageCreate = reinterpret_cast<decltype(syms.cgImageCreate)>(sym("CGImageCreate"));
    if (syms.cgColorSpaceCreateRGB) {
        syms.rgbColorSpace = syms.cgColorSpaceCreateRGB();
    }
    return syms;
}

// Host GL function pointers resolved from HarmonyOS libGLESv3.so.
struct HostGlEntry {
    const char *name;
    void **hostSlot;
    void *thunk;
};

#define HM_GL_DECL(name, ret, params, args) \
    using Fn_##name = ret (*) params; \
    Fn_##name gHost_##name = nullptr; \
    ret Thunk_##name params { \
        GuestX18Guard guard; \
        if (!gHost_##name) return ret(); \
        return gHost_##name args; \
    }

#define HM_GL_DECL_VOID(name, params, args) \
    using Fn_##name = void (*) params; \
    Fn_##name gHost_##name = nullptr; \
    void Thunk_##name params { \
        GuestX18Guard guard; \
        if (gHost_##name) gHost_##name args; \
    }

// Special thunks that redirect FBO 0 -> active GLKView screen FBO.
using Fn_glBindFramebuffer = void (*)(GLenum, GLuint);
Fn_glBindFramebuffer gHost_glBindFramebuffer = nullptr;
void Thunk_glBindFramebuffer(GLenum target, GLuint framebuffer)
{
    GuestX18Guard guard;
    if (target == GL_FRAMEBUFFER || target == GL_DRAW_FRAMEBUFFER || target == GL_READ_FRAMEBUFFER) {
        if (framebuffer == 0 && gActiveScreenFbo != 0) {
            framebuffer = gActiveScreenFbo;
        } else if (gEgl.windowSurface != nullptr && gLegacyGlkFbo != 0 && framebuffer == gLegacyGlkFbo) {
            framebuffer = 0;
        }
    }
    if (gHost_glBindFramebuffer) gHost_glBindFramebuffer(target, framebuffer);
}

// Standard GLES 2.0 / 3.0 thunks with exact ARM64 C ABI.
HM_GL_DECL_VOID(glActiveTexture, (GLenum t), (t))
HM_GL_DECL_VOID(glAttachShader, (GLuint p, GLuint s), (p, s))
HM_GL_DECL_VOID(glBindAttribLocation, (GLuint p, GLuint idx, const GLchar *n), (p, idx, n))
HM_GL_DECL_VOID(glBindBuffer, (GLenum t, GLuint b), (t, b))
HM_GL_DECL_VOID(glBindRenderbuffer, (GLenum t, GLuint r), (t, r))
HM_GL_DECL_VOID(glBindTexture, (GLenum t, GLuint tx), (t, tx))
HM_GL_DECL_VOID(glBlendColor, (GLclampf r, GLclampf g, GLclampf b, GLclampf a), (r, g, b, a))
HM_GL_DECL_VOID(glBlendEquation, (GLenum m), (m))
HM_GL_DECL_VOID(glBlendEquationSeparate, (GLenum rgb, GLenum a), (rgb, a))
HM_GL_DECL_VOID(glBlendFunc, (GLenum s, GLenum d), (s, d))
HM_GL_DECL_VOID(glBlendFuncSeparate, (GLenum sr, GLenum dr, GLenum sa, GLenum da), (sr, dr, sa, da))
HM_GL_DECL_VOID(glBufferData, (GLenum t, GLsizeiptr s, const void *d, GLenum u), (t, s, d, u))
HM_GL_DECL_VOID(glBufferSubData, (GLenum t, GLintptr o, GLsizeiptr s, const void *d), (t, o, s, d))
HM_GL_DECL(glCheckFramebufferStatus, GLenum, (GLenum t), (t))
HM_GL_DECL_VOID(glClear, (GLbitfield m), (m))
HM_GL_DECL_VOID(glClearColor, (GLclampf r, GLclampf g, GLclampf b, GLclampf a), (r, g, b, a))
HM_GL_DECL_VOID(glClearDepthf, (GLclampf d), (d))
HM_GL_DECL_VOID(glClearStencil, (GLint s), (s))
HM_GL_DECL_VOID(glColorMask, (GLboolean r, GLboolean g, GLboolean b, GLboolean a), (r, g, b, a))
HM_GL_DECL_VOID(glCompileShader, (GLuint s), (s))
HM_GL_DECL_VOID(glCompressedTexImage2D, (GLenum t, GLint l, GLenum i, GLsizei w, GLsizei h, GLint b, GLsizei is, const void *d), (t, l, i, w, h, b, is, d))
HM_GL_DECL_VOID(glCompressedTexSubImage2D, (GLenum t, GLint l, GLint x, GLint y, GLsizei w, GLsizei h, GLenum f, GLsizei is, const void *d), (t, l, x, y, w, h, f, is, d))
HM_GL_DECL_VOID(glCopyTexImage2D, (GLenum t, GLint l, GLenum i, GLint x, GLint y, GLsizei w, GLsizei h, GLint b), (t, l, i, x, y, w, h, b))
HM_GL_DECL_VOID(glCopyTexSubImage2D, (GLenum t, GLint l, GLint xo, GLint yo, GLint x, GLint y, GLsizei w, GLsizei h), (t, l, xo, yo, x, y, w, h))
HM_GL_DECL(glCreateProgram, GLuint, (), ())
HM_GL_DECL(glCreateShader, GLuint, (GLenum t), (t))
HM_GL_DECL_VOID(glCullFace, (GLenum m), (m))
HM_GL_DECL_VOID(glDeleteBuffers, (GLsizei n, const GLuint *b), (n, b))
HM_GL_DECL_VOID(glDeleteFramebuffers, (GLsizei n, const GLuint *f), (n, f))
HM_GL_DECL_VOID(glDeleteProgram, (GLuint p), (p))
HM_GL_DECL_VOID(glDeleteRenderbuffers, (GLsizei n, const GLuint *r), (n, r))
HM_GL_DECL_VOID(glDeleteShader, (GLuint s), (s))
HM_GL_DECL_VOID(glDeleteTextures, (GLsizei n, const GLuint *t), (n, t))
HM_GL_DECL_VOID(glDepthFunc, (GLenum f), (f))
HM_GL_DECL_VOID(glDepthMask, (GLboolean f), (f))
HM_GL_DECL_VOID(glDepthRangef, (GLclampf n, GLclampf f), (n, f))
HM_GL_DECL_VOID(glDetachShader, (GLuint p, GLuint s), (p, s))
HM_GL_DECL_VOID(glDisable, (GLenum c), (c))
HM_GL_DECL_VOID(glBlitFramebuffer, (GLint sx0, GLint sy0, GLint sx1, GLint sy1, GLint dx0, GLint dy0, GLint dx1, GLint dy1, GLbitfield mask, GLenum filter), (sx0, sy0, sx1, sy1, dx0, dy0, dx1, dy1, mask, filter))
HM_GL_DECL_VOID(glDisableVertexAttribArray, (GLuint i), (i))
HM_GL_DECL_VOID(glDrawArrays, (GLenum m, GLint f, GLsizei c), (m, f, c))
HM_GL_DECL_VOID(glDrawElements, (GLenum m, GLsizei c, GLenum t, const void *i), (m, c, t, i))
HM_GL_DECL_VOID(glEnable, (GLenum c), (c))
HM_GL_DECL_VOID(glEnableVertexAttribArray, (GLuint i), (i))
HM_GL_DECL_VOID(glFinish, (), ())
HM_GL_DECL_VOID(glFlush, (), ())
HM_GL_DECL_VOID(glFramebufferRenderbuffer, (GLenum t, GLenum a, GLenum rt, GLuint r), (t, a, rt, r))
HM_GL_DECL_VOID(glFramebufferTexture2D, (GLenum t, GLenum a, GLenum tt, GLuint tx, GLint l), (t, a, tt, tx, l))
HM_GL_DECL_VOID(glFrontFace, (GLenum m), (m))
HM_GL_DECL_VOID(glGenBuffers, (GLsizei n, GLuint *b), (n, b))
HM_GL_DECL_VOID(glGenFramebuffers, (GLsizei n, GLuint *f), (n, f))
HM_GL_DECL_VOID(glGenRenderbuffers, (GLsizei n, GLuint *r), (n, r))
HM_GL_DECL_VOID(glGenTextures, (GLsizei n, GLuint *t), (n, t))
HM_GL_DECL_VOID(glGenerateMipmap, (GLenum t), (t))
HM_GL_DECL_VOID(glGetActiveAttrib, (GLuint p, GLuint i, GLsizei bs, GLsizei *l, GLint *s, GLenum *t, GLchar *n), (p, i, bs, l, s, t, n))
HM_GL_DECL_VOID(glGetActiveUniform, (GLuint p, GLuint i, GLsizei bs, GLsizei *l, GLint *s, GLenum *t, GLchar *n), (p, i, bs, l, s, t, n))
HM_GL_DECL_VOID(glGetAttachedShaders, (GLuint p, GLsizei m, GLsizei *c, GLuint *s), (p, m, c, s))
HM_GL_DECL(glGetAttribLocation, GLint, (GLuint p, const GLchar *n), (p, n))
HM_GL_DECL_VOID(glGetBooleanv, (GLenum p, GLboolean *v), (p, v))
HM_GL_DECL_VOID(glGetBufferParameteriv, (GLenum t, GLenum p, GLint *v), (t, p, v))
HM_GL_DECL(glGetError, GLenum, (), ())
HM_GL_DECL_VOID(glGetFloatv, (GLenum p, GLfloat *v), (p, v))
HM_GL_DECL_VOID(glGetFramebufferAttachmentParameteriv, (GLenum t, GLenum a, GLenum p, GLint *v), (t, a, p, v))
HM_GL_DECL_VOID(glGetIntegerv, (GLenum p, GLint *v), (p, v))
HM_GL_DECL_VOID(glGetProgramInfoLog, (GLuint p, GLsizei bs, GLsizei *l, GLchar *i), (p, bs, l, i))
HM_GL_DECL_VOID(glGetProgramiv, (GLuint p, GLenum pn, GLint *v), (p, pn, v))
HM_GL_DECL_VOID(glGetRenderbufferParameteriv, (GLenum t, GLenum p, GLint *v), (t, p, v))
HM_GL_DECL_VOID(glGetShaderInfoLog, (GLuint s, GLsizei bs, GLsizei *l, GLchar *i), (s, bs, l, i))
HM_GL_DECL_VOID(glGetShaderPrecisionFormat, (GLenum st, GLenum pt, GLint *r, GLint *p), (st, pt, r, p))
HM_GL_DECL_VOID(glGetShaderSource, (GLuint s, GLsizei bs, GLsizei *l, GLchar *src), (s, bs, l, src))
HM_GL_DECL_VOID(glGetShaderiv, (GLuint s, GLenum pn, GLint *v), (s, pn, v))
HM_GL_DECL(glGetString, GLubytePtr, (GLenum n), (n))
using Fn_glGetStringi = GLubytePtr (*)(GLenum, GLuint);
Fn_glGetStringi gHost_glGetStringi = nullptr;
GLubytePtr Thunk_glGetStringi(GLenum n, GLuint idx)
{
    GuestX18Guard guard;
    if (gHost_glGetStringi) {
        if (GLubytePtr s = gHost_glGetStringi(n, idx)) return s;
    }
    return reinterpret_cast<GLubytePtr>("");
}
HM_GL_DECL_VOID(glGetTexParameterfv, (GLenum t, GLenum p, GLfloat *v), (t, p, v))
HM_GL_DECL_VOID(glGetTexParameteriv, (GLenum t, GLenum p, GLint *v), (t, p, v))
HM_GL_DECL_VOID(glGetUniformfv, (GLuint p, GLint l, GLfloat *v), (p, l, v))
HM_GL_DECL_VOID(glGetUniformiv, (GLuint p, GLint l, GLint *v), (p, l, v))
HM_GL_DECL(glGetUniformLocation, GLint, (GLuint p, const GLchar *n), (p, n))
HM_GL_DECL_VOID(glGetVertexAttribfv, (GLuint i, GLenum p, GLfloat *v), (i, p, v))
HM_GL_DECL_VOID(glGetVertexAttribiv, (GLuint i, GLenum p, GLint *v), (i, p, v))
HM_GL_DECL_VOID(glGetVertexAttribPointerv, (GLuint i, GLenum p, void **ptr), (i, p, ptr))
HM_GL_DECL_VOID(glHint, (GLenum t, GLenum m), (t, m))
HM_GL_DECL(glIsBuffer, GLboolean, (GLuint b), (b))
HM_GL_DECL(glIsEnabled, GLboolean, (GLenum c), (c))
HM_GL_DECL(glIsFramebuffer, GLboolean, (GLuint f), (f))
HM_GL_DECL(glIsProgram, GLboolean, (GLuint p), (p))
HM_GL_DECL(glIsRenderbuffer, GLboolean, (GLuint r), (r))
HM_GL_DECL(glIsShader, GLboolean, (GLuint s), (s))
HM_GL_DECL(glIsTexture, GLboolean, (GLuint t), (t))
HM_GL_DECL_VOID(glLineWidth, (GLfloat w), (w))
HM_GL_DECL_VOID(glLinkProgram, (GLuint p), (p))
HM_GL_DECL_VOID(glPixelStorei, (GLenum p, GLint v), (p, v))
HM_GL_DECL_VOID(glPolygonOffset, (GLfloat f, GLfloat u), (f, u))
HM_GL_DECL_VOID(glReadPixels, (GLint x, GLint y, GLsizei w, GLsizei h, GLenum f, GLenum t, void *p), (x, y, w, h, f, t, p))
HM_GL_DECL_VOID(glReleaseShaderCompiler, (), ())
HM_GL_DECL_VOID(glRenderbufferStorage, (GLenum t, GLenum i, GLsizei w, GLsizei h), (t, i, w, h))
HM_GL_DECL_VOID(glSampleCoverage, (GLclampf v, GLboolean inv), (v, inv))
HM_GL_DECL_VOID(glScissor, (GLint x, GLint y, GLsizei w, GLsizei h), (x, y, w, h))
HM_GL_DECL_VOID(glShaderSource, (GLuint s, GLsizei c, const GLchar *const *str, const GLint *l), (s, c, str, l))
HM_GL_DECL_VOID(glStencilFunc, (GLenum f, GLint r, GLuint m), (f, r, m))
HM_GL_DECL_VOID(glStencilFuncSeparate, (GLenum face, GLenum f, GLint r, GLuint m), (face, f, r, m))
HM_GL_DECL_VOID(glStencilMask, (GLuint m), (m))
HM_GL_DECL_VOID(glStencilMaskSeparate, (GLenum face, GLuint m), (face, m))
HM_GL_DECL_VOID(glStencilOp, (GLenum f, GLenum zf, GLenum zp), (f, zf, zp))
HM_GL_DECL_VOID(glStencilOpSeparate, (GLenum face, GLenum f, GLenum zf, GLenum zp), (face, f, zf, zp))
HM_GL_DECL_VOID(glTexImage2D, (GLenum t, GLint l, GLint i, GLsizei w, GLsizei h, GLint b, GLenum f, GLenum ty, const void *p), (t, l, i, w, h, b, f, ty, p))
HM_GL_DECL_VOID(glTexParameterf, (GLenum t, GLenum p, GLfloat v), (t, p, v))
HM_GL_DECL_VOID(glTexParameterfv, (GLenum t, GLenum p, const GLfloat *v), (t, p, v))
HM_GL_DECL_VOID(glTexParameteri, (GLenum t, GLenum p, GLint v), (t, p, v))
HM_GL_DECL_VOID(glTexParameteriv, (GLenum t, GLenum p, const GLint *v), (t, p, v))
HM_GL_DECL_VOID(glTexSubImage2D, (GLenum t, GLint l, GLint x, GLint y, GLsizei w, GLsizei h, GLenum f, GLenum ty, const void *p), (t, l, x, y, w, h, f, ty, p))
HM_GL_DECL_VOID(glUniform1f, (GLint l, GLfloat x), (l, x))
HM_GL_DECL_VOID(glUniform1fv, (GLint l, GLsizei c, const GLfloat *v), (l, c, v))
HM_GL_DECL_VOID(glUniform1i, (GLint l, GLint x), (l, x))
HM_GL_DECL_VOID(glUniform1iv, (GLint l, GLsizei c, const GLint *v), (l, c, v))
HM_GL_DECL_VOID(glUniform2f, (GLint l, GLfloat x, GLfloat y), (l, x, y))
HM_GL_DECL_VOID(glUniform2fv, (GLint l, GLsizei c, const GLfloat *v), (l, c, v))
HM_GL_DECL_VOID(glUniform2i, (GLint l, GLint x, GLint y), (l, x, y))
HM_GL_DECL_VOID(glUniform2iv, (GLint l, GLsizei c, const GLint *v), (l, c, v))
HM_GL_DECL_VOID(glUniform3f, (GLint l, GLfloat x, GLfloat y, GLfloat z), (l, x, y, z))
HM_GL_DECL_VOID(glUniform3fv, (GLint l, GLsizei c, const GLfloat *v), (l, c, v))
HM_GL_DECL_VOID(glUniform3i, (GLint l, GLint x, GLint y, GLint z), (l, x, y, z))
HM_GL_DECL_VOID(glUniform3iv, (GLint l, GLsizei c, const GLint *v), (l, c, v))
HM_GL_DECL_VOID(glUniform4f, (GLint l, GLfloat x, GLfloat y, GLfloat z, GLfloat w), (l, x, y, z, w))
HM_GL_DECL_VOID(glUniform4fv, (GLint l, GLsizei c, const GLfloat *v), (l, c, v))
HM_GL_DECL_VOID(glUniform4i, (GLint l, GLint x, GLint y, GLint z, GLint w), (l, x, y, z, w))
HM_GL_DECL_VOID(glUniform4iv, (GLint l, GLsizei c, const GLint *v), (l, c, v))
HM_GL_DECL_VOID(glUniformMatrix2fv, (GLint l, GLsizei c, GLboolean tr, const GLfloat *v), (l, c, tr, v))
HM_GL_DECL_VOID(glUniformMatrix3fv, (GLint l, GLsizei c, GLboolean tr, const GLfloat *v), (l, c, tr, v))
HM_GL_DECL_VOID(glUniformMatrix4fv, (GLint l, GLsizei c, GLboolean tr, const GLfloat *v), (l, c, tr, v))
HM_GL_DECL_VOID(glUseProgram, (GLuint p), (p))
HM_GL_DECL_VOID(glValidateProgram, (GLuint p), (p))
HM_GL_DECL_VOID(glVertexAttrib1f, (GLuint i, GLfloat x), (i, x))
HM_GL_DECL_VOID(glVertexAttrib1fv, (GLuint i, const GLfloat *v), (i, v))
HM_GL_DECL_VOID(glVertexAttrib2f, (GLuint i, GLfloat x, GLfloat y), (i, x, y))
HM_GL_DECL_VOID(glVertexAttrib2fv, (GLuint i, const GLfloat *v), (i, v))
HM_GL_DECL_VOID(glVertexAttrib3f, (GLuint i, GLfloat x, GLfloat y, GLfloat z), (i, x, y, z))
HM_GL_DECL_VOID(glVertexAttrib3fv, (GLuint i, const GLfloat *v), (i, v))
HM_GL_DECL_VOID(glVertexAttrib4f, (GLuint i, GLfloat x, GLfloat y, GLfloat z, GLfloat w), (i, x, y, z, w))
HM_GL_DECL_VOID(glVertexAttrib4fv, (GLuint i, const GLfloat *v), (i, v))
HM_GL_DECL_VOID(glVertexAttribPointer, (GLuint i, GLint s, GLenum t, GLboolean n, GLsizei st, const void *p), (i, s, t, n, st, p))
using Fn_glViewport = void (*)(GLint, GLint, GLsizei, GLsizei);
Fn_glViewport gHost_glViewport = nullptr;
void Thunk_glViewport(GLint x, GLint y, GLsizei w, GLsizei h)
{
    GuestX18Guard guard;
    if (!gHost_glViewport) return;
    // If an OpenGLES game cached the pre-rotation portrait dimensions (e.g.
    // Cocos2d-x CCEGLView::setFrameSize before the host window rotated to
    // landscape), remap (0, 0, drawableH, drawableW) -> (0, 0, drawableW, drawableH).
    if (x == 0 && y == 0 && gCurrentEaglContext) {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gEaglContexts.find(gCurrentEaglContext);
        if (it != gEaglContexts.end() && it->second.drawableW > 0 && it->second.drawableH > 0) {
            const int32_t dw = it->second.drawableW;
            const int32_t dh = it->second.drawableH;
            if (w == dh && h == dw && dw != dh) {
                w = dw;
                h = dh;
            }
        }
    }
    gHost_glViewport(x, y, w, h);
}
HM_GL_DECL_VOID(glGenVertexArrays, (GLsizei n, GLuint *a), (n, a))
HM_GL_DECL_VOID(glBindVertexArray, (GLuint a), (a))
HM_GL_DECL_VOID(glDeleteVertexArrays, (GLsizei n, const GLuint *a), (n, a))
using GLvoidPtr = void *;
HM_GL_DECL(glMapBufferRange, GLvoidPtr, (GLenum t, GLintptr o, GLsizeiptr l, GLbitfield a), (t, o, l, a))
HM_GL_DECL(glUnmapBuffer, GLboolean, (GLenum t), (t))
HM_GL_DECL_VOID(glInvalidateFramebuffer, (GLenum t, GLsizei n, const GLenum *a), (t, n, a))
HM_GL_DECL_VOID(glRenderbufferStorageMultisample, (GLenum t, GLsizei s, GLenum f, GLsizei w, GLsizei h), (t, s, f, w, h))
HM_GL_DECL_VOID(glGetInternalformativ, (GLenum t, GLenum i, GLenum p, GLsizei bs, GLint *v), (t, i, p, bs, v))
HM_GL_DECL(glFenceSync, GLvoidPtr, (GLenum c, GLbitfield f), (c, f))
HM_GL_DECL_VOID(glWaitSync, (GLvoidPtr s, GLbitfield f, uint64_t t), (s, f, t))
HM_GL_DECL_VOID(glDeleteSync, (GLvoidPtr s), (s))

// iOS OpenGLES 2.0 OES/EXT/APPLE extension thunks backed by host GLES 3.0 core.
void *Thunk_glMapBufferOES(GLenum target, GLenum /*access*/)
{
    GuestX18Guard guard;
    if (!gHost_glMapBufferRange || !gHost_glGetBufferParameteriv) return nullptr;
    GLint size = 0;
    gHost_glGetBufferParameteriv(target, 0x8764 /* GL_BUFFER_SIZE */, &size);
    if (size <= 0) return nullptr;
    return gHost_glMapBufferRange(target, 0, static_cast<GLsizeiptr>(size),
        0x0002 /* GL_MAP_WRITE_BIT */ | 0x0008 /* GL_MAP_INVALIDATE_BUFFER_BIT */);
}

GLboolean Thunk_glUnmapBufferOES(GLenum target)
{
    GuestX18Guard guard;
    return gHost_glUnmapBuffer ? gHost_glUnmapBuffer(target) : 1;
}

void Thunk_glDiscardFramebufferEXT(GLenum target, GLsizei numAttachments, const GLenum *attachments)
{
    GuestX18Guard guard;
    if (gHost_glInvalidateFramebuffer && numAttachments > 0 && attachments) {
        gHost_glInvalidateFramebuffer(target, numAttachments, attachments);
    }
}

void Thunk_glResolveMultisampleFramebufferAPPLE()
{
    GuestX18Guard guard;
}

#define HM_GL_ENTRY(name) { #name, reinterpret_cast<void **>(&gHost_##name), reinterpret_cast<void *>(&Thunk_##name) }

const HostGlEntry kGlEntries[] = {
    HM_GL_ENTRY(glActiveTexture),
    HM_GL_ENTRY(glAttachShader),
    HM_GL_ENTRY(glBindAttribLocation),
    HM_GL_ENTRY(glBindBuffer),
    HM_GL_ENTRY(glBindFramebuffer),
    HM_GL_ENTRY(glBindRenderbuffer),
    HM_GL_ENTRY(glBindTexture),
    HM_GL_ENTRY(glBlendColor),
    HM_GL_ENTRY(glBlendEquation),
    HM_GL_ENTRY(glBlendEquationSeparate),
    HM_GL_ENTRY(glBlendFunc),
    HM_GL_ENTRY(glBlendFuncSeparate),
    HM_GL_ENTRY(glBufferData),
    HM_GL_ENTRY(glBufferSubData),
    HM_GL_ENTRY(glCheckFramebufferStatus),
    HM_GL_ENTRY(glClear),
    HM_GL_ENTRY(glClearColor),
    HM_GL_ENTRY(glClearDepthf),
    HM_GL_ENTRY(glClearStencil),
    HM_GL_ENTRY(glColorMask),
    HM_GL_ENTRY(glCompileShader),
    HM_GL_ENTRY(glCompressedTexImage2D),
    HM_GL_ENTRY(glCompressedTexSubImage2D),
    HM_GL_ENTRY(glCopyTexImage2D),
    HM_GL_ENTRY(glCopyTexSubImage2D),
    HM_GL_ENTRY(glCreateProgram),
    HM_GL_ENTRY(glCreateShader),
    HM_GL_ENTRY(glCullFace),
    HM_GL_ENTRY(glDeleteBuffers),
    HM_GL_ENTRY(glDeleteFramebuffers),
    HM_GL_ENTRY(glDeleteProgram),
    HM_GL_ENTRY(glDeleteRenderbuffers),
    HM_GL_ENTRY(glDeleteShader),
    HM_GL_ENTRY(glDeleteTextures),
    HM_GL_ENTRY(glDepthFunc),
    HM_GL_ENTRY(glDepthMask),
    HM_GL_ENTRY(glDepthRangef),
    HM_GL_ENTRY(glDetachShader),
    HM_GL_ENTRY(glDisable),
    HM_GL_ENTRY(glBlitFramebuffer),
    HM_GL_ENTRY(glDisableVertexAttribArray),
    HM_GL_ENTRY(glDrawArrays),
    HM_GL_ENTRY(glDrawElements),
    HM_GL_ENTRY(glEnable),
    HM_GL_ENTRY(glEnableVertexAttribArray),
    HM_GL_ENTRY(glFinish),
    HM_GL_ENTRY(glFlush),
    HM_GL_ENTRY(glFramebufferRenderbuffer),
    HM_GL_ENTRY(glFramebufferTexture2D),
    HM_GL_ENTRY(glFrontFace),
    HM_GL_ENTRY(glGenBuffers),
    HM_GL_ENTRY(glGenFramebuffers),
    HM_GL_ENTRY(glGenRenderbuffers),
    HM_GL_ENTRY(glGenTextures),
    HM_GL_ENTRY(glGenerateMipmap),
    HM_GL_ENTRY(glGetActiveAttrib),
    HM_GL_ENTRY(glGetActiveUniform),
    HM_GL_ENTRY(glGetAttachedShaders),
    HM_GL_ENTRY(glGetAttribLocation),
    HM_GL_ENTRY(glGetBooleanv),
    HM_GL_ENTRY(glGetBufferParameteriv),
    HM_GL_ENTRY(glGetError),
    HM_GL_ENTRY(glGetFloatv),
    HM_GL_ENTRY(glGetFramebufferAttachmentParameteriv),
    HM_GL_ENTRY(glGetIntegerv),
    HM_GL_ENTRY(glGetProgramInfoLog),
    HM_GL_ENTRY(glGetProgramiv),
    HM_GL_ENTRY(glGetRenderbufferParameteriv),
    HM_GL_ENTRY(glGetShaderInfoLog),
    HM_GL_ENTRY(glGetShaderPrecisionFormat),
    HM_GL_ENTRY(glGetShaderSource),
    HM_GL_ENTRY(glGetShaderiv),
    HM_GL_ENTRY(glGetString),
    HM_GL_ENTRY(glGetStringi),
    HM_GL_ENTRY(glGetInternalformativ),
    HM_GL_ENTRY(glFenceSync),
    HM_GL_ENTRY(glWaitSync),
    HM_GL_ENTRY(glDeleteSync),
    HM_GL_ENTRY(glGetTexParameterfv),
    HM_GL_ENTRY(glGetTexParameteriv),
    HM_GL_ENTRY(glGetUniformfv),
    HM_GL_ENTRY(glGetUniformiv),
    HM_GL_ENTRY(glGetUniformLocation),
    HM_GL_ENTRY(glGetVertexAttribfv),
    HM_GL_ENTRY(glGetVertexAttribiv),
    HM_GL_ENTRY(glGetVertexAttribPointerv),
    HM_GL_ENTRY(glHint),
    HM_GL_ENTRY(glIsBuffer),
    HM_GL_ENTRY(glIsEnabled),
    HM_GL_ENTRY(glIsFramebuffer),
    HM_GL_ENTRY(glIsProgram),
    HM_GL_ENTRY(glIsRenderbuffer),
    HM_GL_ENTRY(glIsShader),
    HM_GL_ENTRY(glIsTexture),
    HM_GL_ENTRY(glLineWidth),
    HM_GL_ENTRY(glLinkProgram),
    HM_GL_ENTRY(glPixelStorei),
    HM_GL_ENTRY(glPolygonOffset),
    HM_GL_ENTRY(glReadPixels),
    HM_GL_ENTRY(glReleaseShaderCompiler),
    HM_GL_ENTRY(glRenderbufferStorage),
    HM_GL_ENTRY(glSampleCoverage),
    HM_GL_ENTRY(glScissor),
    HM_GL_ENTRY(glShaderSource),
    HM_GL_ENTRY(glStencilFunc),
    HM_GL_ENTRY(glStencilFuncSeparate),
    HM_GL_ENTRY(glStencilMask),
    HM_GL_ENTRY(glStencilMaskSeparate),
    HM_GL_ENTRY(glStencilOp),
    HM_GL_ENTRY(glStencilOpSeparate),
    HM_GL_ENTRY(glTexImage2D),
    HM_GL_ENTRY(glTexParameterf),
    HM_GL_ENTRY(glTexParameterfv),
    HM_GL_ENTRY(glTexParameteri),
    HM_GL_ENTRY(glTexParameteriv),
    HM_GL_ENTRY(glTexSubImage2D),
    HM_GL_ENTRY(glUniform1f),
    HM_GL_ENTRY(glUniform1fv),
    HM_GL_ENTRY(glUniform1i),
    HM_GL_ENTRY(glUniform1iv),
    HM_GL_ENTRY(glUniform2f),
    HM_GL_ENTRY(glUniform2fv),
    HM_GL_ENTRY(glUniform2i),
    HM_GL_ENTRY(glUniform2iv),
    HM_GL_ENTRY(glUniform3f),
    HM_GL_ENTRY(glUniform3fv),
    HM_GL_ENTRY(glUniform3i),
    HM_GL_ENTRY(glUniform3iv),
    HM_GL_ENTRY(glUniform4f),
    HM_GL_ENTRY(glUniform4fv),
    HM_GL_ENTRY(glUniform4i),
    HM_GL_ENTRY(glUniform4iv),
    HM_GL_ENTRY(glUniformMatrix2fv),
    HM_GL_ENTRY(glUniformMatrix3fv),
    HM_GL_ENTRY(glUniformMatrix4fv),
    HM_GL_ENTRY(glUseProgram),
    HM_GL_ENTRY(glValidateProgram),
    HM_GL_ENTRY(glVertexAttrib1f),
    HM_GL_ENTRY(glVertexAttrib1fv),
    HM_GL_ENTRY(glVertexAttrib2f),
    HM_GL_ENTRY(glVertexAttrib2fv),
    HM_GL_ENTRY(glVertexAttrib3f),
    HM_GL_ENTRY(glVertexAttrib3fv),
    HM_GL_ENTRY(glVertexAttrib4f),
    HM_GL_ENTRY(glVertexAttrib4fv),
    HM_GL_ENTRY(glVertexAttribPointer),
    HM_GL_ENTRY(glViewport),
    HM_GL_ENTRY(glGenVertexArrays),
    HM_GL_ENTRY(glBindVertexArray),
    HM_GL_ENTRY(glDeleteVertexArrays),
    HM_GL_ENTRY(glMapBufferRange),
    HM_GL_ENTRY(glUnmapBuffer),
    HM_GL_ENTRY(glInvalidateFramebuffer),
    HM_GL_ENTRY(glRenderbufferStorageMultisample),
};

bool InitHostEglAndGles()
{
    if (gEgl.ready) return true;
    gEgl.lib = dlopen("libEGL.so", RTLD_NOW | RTLD_LOCAL);
    gGlesLib = dlopen("libGLESv3.so", RTLD_NOW | RTLD_LOCAL);
    if (!gGlesLib) gGlesLib = dlopen("libGLESv2.so", RTLD_NOW | RTLD_LOCAL);
    if (!gEgl.lib || !gGlesLib) {
        OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosGLES",
            "Failed to dlopen host EGL/GLES: egl=%{public}p gles=%{public}p", gEgl.lib, gGlesLib);
        return false;
    }
    gEgl.getDisplay = reinterpret_cast<decltype(gEgl.getDisplay)>(dlsym(gEgl.lib, "eglGetDisplay"));
    gEgl.initialize = reinterpret_cast<decltype(gEgl.initialize)>(dlsym(gEgl.lib, "eglInitialize"));
    gEgl.bindAPI = reinterpret_cast<decltype(gEgl.bindAPI)>(dlsym(gEgl.lib, "eglBindAPI"));
    gEgl.chooseConfig = reinterpret_cast<decltype(gEgl.chooseConfig)>(dlsym(gEgl.lib, "eglChooseConfig"));
    gEgl.createPbufferSurface = reinterpret_cast<decltype(gEgl.createPbufferSurface)>(dlsym(gEgl.lib, "eglCreatePbufferSurface"));
    gEgl.createWindowSurface = reinterpret_cast<decltype(gEgl.createWindowSurface)>(dlsym(gEgl.lib, "eglCreateWindowSurface"));
    gEgl.createContext = reinterpret_cast<decltype(gEgl.createContext)>(dlsym(gEgl.lib, "eglCreateContext"));
    gEgl.makeCurrent = reinterpret_cast<decltype(gEgl.makeCurrent)>(dlsym(gEgl.lib, "eglMakeCurrent"));
    gEgl.swapBuffers = reinterpret_cast<decltype(gEgl.swapBuffers)>(dlsym(gEgl.lib, "eglSwapBuffers"));
    gEgl.swapInterval = reinterpret_cast<decltype(gEgl.swapInterval)>(dlsym(gEgl.lib, "eglSwapInterval"));
    gEgl.destroyContext = reinterpret_cast<decltype(gEgl.destroyContext)>(dlsym(gEgl.lib, "eglDestroyContext"));
    gEgl.destroySurface = reinterpret_cast<decltype(gEgl.destroySurface)>(dlsym(gEgl.lib, "eglDestroySurface"));
    gEgl.getError = reinterpret_cast<decltype(gEgl.getError)>(dlsym(gEgl.lib, "eglGetError"));
    if (!gEgl.getDisplay || !gEgl.initialize || !gEgl.chooseConfig ||
        !gEgl.createPbufferSurface || !gEgl.createContext || !gEgl.makeCurrent) {
        return false;
    }
    gEgl.display = gEgl.getDisplay(nullptr);
    EGLint major = 0, minor = 0;
    if (!gEgl.display || !gEgl.initialize(gEgl.display, &major, &minor)) {
        OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosGLES",
            "eglInitialize failed dpy=%{public}p err=0x%{public}x", gEgl.display, gEgl.getError ? gEgl.getError() : 0);
        return false;
    }
    if (gEgl.bindAPI) gEgl.bindAPI(EGL_OPENGL_ES_API);
    const EGLint cfgAttribs[] = {
        EGL_SURFACE_TYPE, EGL_WINDOW_BIT | EGL_PBUFFER_BIT,
        EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
        EGL_RED_SIZE, 8,
        EGL_GREEN_SIZE, 8,
        EGL_BLUE_SIZE, 8,
        EGL_ALPHA_SIZE, 8,
        EGL_DEPTH_SIZE, 24,
        EGL_STENCIL_SIZE, 8,
        EGL_NONE
    };
    EGLint numCfg = 0;
    if (!gEgl.chooseConfig(gEgl.display, cfgAttribs, &gEgl.config, 1, &numCfg) || numCfg < 1) {
        const EGLint fallbackAttribs[] = {
            EGL_SURFACE_TYPE, EGL_WINDOW_BIT | EGL_PBUFFER_BIT,
            EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
            EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8,
            EGL_NONE
        };
        if (!gEgl.chooseConfig(gEgl.display, fallbackAttribs, &gEgl.config, 1, &numCfg) || numCfg < 1) {
            return false;
        }
    }
    const EGLint pbAttribs[] = { EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE };
    gEgl.dummySurface = gEgl.createPbufferSurface(gEgl.display, gEgl.config, pbAttribs);
    if (!gEgl.dummySurface) return false;

    int resolved = 0;
    for (const auto &e : kGlEntries) {
        void *fn = dlsym(gGlesLib, e.name);
        if (fn) {
            *e.hostSlot = fn;
            ++resolved;
        }
    }
    gEgl.ready = true;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
        "Host EGL %{public}d.%{public}d initialized; resolved %{public}d/%{public}zu GLES symbols",
        major, minor, resolved, sizeof(kGlEntries) / sizeof(kGlEntries[0]));
    return true;
}

int PatchGlGotInImage(const MachHeader64 *hdr, intptr_t slide,
                      const std::unordered_map<uint64_t, void *> &patchMap)
{
    if (!hdr || hdr->magic != 0xfeedfacfU || patchMap.empty()) return 0;
    int patched = 0;
    const size_t pageSize = static_cast<size_t>(sysconf(_SC_PAGESIZE));
    const uint8_t *cursor = reinterpret_cast<const uint8_t *>(hdr) + sizeof(MachHeader64);
    for (uint32_t i = 0; i < hdr->ncmds; ++i) {
        const auto *lc = reinterpret_cast<const LoadCommand *>(cursor);
        if (lc->cmd == 0x19 /* LC_SEGMENT_64 */) {
            const auto *seg = reinterpret_cast<const SegmentCommand64 *>(cursor);
            if (std::strncmp(seg->segname, "__DATA", 6) == 0 ||
                std::strncmp(seg->segname, "__AUTH", 6) == 0) {
                const auto *sects = reinterpret_cast<const Section64 *>(cursor + sizeof(SegmentCommand64));
                for (uint32_t s = 0; s < seg->nsects; ++s) {
                    const auto &sec = sects[s];
                    if (std::strncmp(sec.sectname, "__got", 5) != 0 &&
                        std::strncmp(sec.sectname, "__la_symbol_ptr", 15) != 0 &&
                        std::strncmp(sec.sectname, "__auth_got", 10) != 0) {
                        continue;
                    }
                    auto *slots = reinterpret_cast<uint64_t *>(static_cast<uintptr_t>(sec.addr) + slide);
                    const size_t count = sec.size / sizeof(uint64_t);
                    for (size_t k = 0; k < count; ++k) {
                        const uint64_t stripped = hm_pac_strip_instruction(slots[k]);
                        auto it = patchMap.find(stripped);
                        if (it == patchMap.end()) continue;
                        const uintptr_t pageAddr = reinterpret_cast<uintptr_t>(&slots[k]) & ~(pageSize - 1);
                        mprotect(reinterpret_cast<void *>(pageAddr), pageSize, PROT_READ | PROT_WRITE);
                        slots[k] = reinterpret_cast<uint64_t>(it->second);
                        ++patched;
                    }
                }
            }
        }
        cursor += lc->cmdsize;
    }
    return patched;
}

void PatchAllGuestGlGots()
{
    using DlsymFn = void *(*)(void *, const char *);
    using ImageCountFn = uint32_t (*)();
    using ImageHeaderFn = const MachHeader64 *(*)(uint32_t);
    using ImageSlideFn = intptr_t (*)(uint32_t);
    using ImageNameFn = const char *(*)(uint32_t);

    const auto dlsymFn = reinterpret_cast<DlsymFn>(GuestObjcRuntimeSymbol("_dlsym"));
    if (!dlsymFn) return;
    void *const rtld = reinterpret_cast<void *>(static_cast<intptr_t>(-2));
    const auto imgCountFn = reinterpret_cast<ImageCountFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtld, "_dyld_image_count"))));
    const auto imgHdrFn = reinterpret_cast<ImageHeaderFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtld, "_dyld_get_image_header"))));
    const auto imgSlideFn = reinterpret_cast<ImageSlideFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtld, "_dyld_get_image_vmaddr_slide"))));
    const auto imgNameFn = reinterpret_cast<ImageNameFn>(
        hm_pac_strip_instruction(reinterpret_cast<uint64_t>(dlsymFn(rtld, "_dyld_get_image_name"))));
    if (!imgCountFn || !imgHdrFn || !imgSlideFn || !imgNameFn) return;

    std::unordered_map<uint64_t, void *> patchMap;
    patchMap.reserve(sizeof(kGlEntries) / sizeof(kGlEntries[0]));
    for (const auto &e : kGlEntries) {
        if (!*e.hostSlot) continue;
        if (void *guestFn = dlsymFn(rtld, e.name)) {
            patchMap[hm_pac_strip_instruction(reinterpret_cast<uint64_t>(guestFn))] = e.thunk;
        }
    }
    // Map iOS OpenGLES 2.0 OES/EXT/APPLE extension symbols onto our host GLES 3.0 thunks.
    struct ExtAlias { const char *guestName; void *thunk; bool available; };
    const ExtAlias kExtAliases[] = {
        { "glGenVertexArraysOES", reinterpret_cast<void *>(&Thunk_glGenVertexArrays), gHost_glGenVertexArrays != nullptr },
        { "glBindVertexArrayOES", reinterpret_cast<void *>(&Thunk_glBindVertexArray), gHost_glBindVertexArray != nullptr },
        { "glDeleteVertexArraysOES", reinterpret_cast<void *>(&Thunk_glDeleteVertexArrays), gHost_glDeleteVertexArrays != nullptr },
        { "glGenVertexArraysAPPLE", reinterpret_cast<void *>(&Thunk_glGenVertexArrays), gHost_glGenVertexArrays != nullptr },
        { "glBindVertexArrayAPPLE", reinterpret_cast<void *>(&Thunk_glBindVertexArray), gHost_glBindVertexArray != nullptr },
        { "glDeleteVertexArraysAPPLE", reinterpret_cast<void *>(&Thunk_glDeleteVertexArrays), gHost_glDeleteVertexArrays != nullptr },
        { "glMapBufferOES", reinterpret_cast<void *>(&Thunk_glMapBufferOES), gHost_glMapBufferRange != nullptr },
        { "glUnmapBufferOES", reinterpret_cast<void *>(&Thunk_glUnmapBufferOES), gHost_glUnmapBuffer != nullptr },
        { "glDiscardFramebufferEXT", reinterpret_cast<void *>(&Thunk_glDiscardFramebufferEXT), true },
        { "glRenderbufferStorageMultisampleAPPLE", reinterpret_cast<void *>(&Thunk_glRenderbufferStorageMultisample), gHost_glRenderbufferStorageMultisample != nullptr },
        { "glResolveMultisampleFramebufferAPPLE", reinterpret_cast<void *>(&Thunk_glResolveMultisampleFramebufferAPPLE), true },
    };
    for (const auto &a : kExtAliases) {
        if (!a.available) continue;
        if (void *guestFn = dlsymFn(rtld, a.guestName)) {
            patchMap[hm_pac_strip_instruction(reinterpret_cast<uint64_t>(guestFn))] = a.thunk;
        }
    }
    using DlsymFn = void *(*)(void *, const char *);
    static DlsymFn gGuestDlsym = nullptr;
    static std::unordered_map<std::string, void *> gGlThunkByName;
    if (!gGuestDlsym) {
        gGuestDlsym = dlsymFn;
    }
    if (gGlThunkByName.empty()) {
        for (const auto &e : kGlEntries) {
            if (*e.hostSlot) {
                gGlThunkByName[e.name] = e.thunk;
            }
        }
        for (const auto &a : kExtAliases) {
            if (a.available) {
                gGlThunkByName[a.guestName] = a.thunk;
            }
        }
        gGlThunkByName["glGetStringi"] = reinterpret_cast<void *>(&Thunk_glGetStringi);
    }
    if (void *guestDlsym = dlsymFn(rtld, "dlsym")) {
        auto thunkDlsym = +[](void *handle, const char *symbol) -> void * {
            GuestX18Guard guard;
            if (symbol && symbol[0] == 'g' && symbol[1] == 'l') {
                auto it = gGlThunkByName.find(symbol);
                if (it != gGlThunkByName.end()) {
                    return it->second;
                }
            }
            return gGuestDlsym ? gGuestDlsym(handle, symbol) : nullptr;
        };
        patchMap[hm_pac_strip_instruction(reinterpret_cast<uint64_t>(guestDlsym))] =
            reinterpret_cast<void *>(thunkDlsym);
    }
    const uint32_t count = imgCountFn();
    for (uint32_t i = 0; i < count; ++i) {
        const char *name = imgNameFn(i);
        if (!name || std::strstr(name, ".app/") == nullptr) continue;
        const int n = PatchGlGotInImage(imgHdrFn(i), imgSlideFn(i), patchMap);
        if (n > 0) {
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
                "Patched %{public}d OpenGLES GOT entries in %{public}s", n, name);
        }
    }
}

void PresentFboToLayer(GuestSceneCalls &calls, void *layer, GLuint fbo, int32_t w, int32_t h, bool flipY = false)
{
    if (!layer || w <= 0 || h <= 0 || !gHost_glReadPixels || !gHost_glBindFramebuffer) return;
    CgPresentSyms &syms = ResolveCgSyms();
    if (!syms.cfDataCreate || !syms.cfRelease || !syms.cgDataProviderCreateWithCFData ||
        !syms.cgImageCreate || !syms.rgbColorSpace) {
        return;
    }
    const size_t rowBytes = static_cast<size_t>(w) * 4;
    const size_t totalBytes = rowBytes * static_cast<size_t>(h);
    thread_local std::vector<uint8_t> tReadbackRaw;
    thread_local std::vector<uint8_t> tReadbackFlip;
    tReadbackRaw.resize(totalBytes);

    if (gHost_glPixelStorei) gHost_glPixelStorei(GL_PACK_ALIGNMENT, 4);
    gHost_glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    gHost_glReadPixels(0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, tReadbackRaw.data());

    const uint8_t *pixels = tReadbackRaw.data();
    if (flipY) {
        tReadbackFlip.resize(totalBytes);
        for (int32_t row = 0; row < h; ++row) {
            std::memcpy(
                tReadbackFlip.data() + static_cast<size_t>(row) * rowBytes,
                tReadbackRaw.data() + static_cast<size_t>(h - 1 - row) * rowBytes,
                rowBytes);
        }
        pixels = tReadbackFlip.data();
    }
    void *cfData = syms.cfDataCreate(nullptr, pixels, static_cast<long>(totalBytes));
    if (!cfData) return;
    void *provider = syms.cgDataProviderCreateWithCFData(cfData);
    syms.cfRelease(cfData);
    if (!provider) return;
    // kCGBitmapByteOrder32Big (0 << 12) | kCGImageAlphaNoneSkipLast (5) = 5:
    // treats GL_RGBA buffer as opaque RGBX so GLES2 games that leave alpha=0
    // still present crisply without becoming transparent.
    void *cgImage = syms.cgImageCreate(
        static_cast<size_t>(w), static_cast<size_t>(h), 8, 32, rowBytes,
        syms.rgbColorSpace, 5u, provider, nullptr, false, 0u);
    syms.cfRelease(provider);
    if (!cgImage) return;

    void *txCls = calls.getClass("CATransaction");
    if (txCls) {
        calls.callObject(txCls, "begin");
        calls.callObjects(txCls, "setDisableActions:", reinterpret_cast<void *>(1));
    }
    calls.callObjects(layer, "setContents:", cgImage);
    if (txCls) {
        calls.callObject(txCls, "commit");
    }
    syms.cfRelease(cgImage);
    CurrentSession().sceneNeedsFrame.store(true, std::memory_order_release);
}

void EnsureGlkViewFbo(GlkViewState &st, int32_t wantW, int32_t wantH)
{
    if (wantW <= 0 || wantH <= 0) return;
    if (st.fbo && st.width == wantW && st.height == wantH) return;
    if (!gHost_glGenFramebuffers || !gHost_glGenRenderbuffers ||
        !gHost_glBindFramebuffer || !gHost_glBindRenderbuffer ||
        !gHost_glRenderbufferStorage || !gHost_glFramebufferRenderbuffer) {
        return;
    }
    if (!st.fbo) gHost_glGenFramebuffers(1, &st.fbo);
    gLegacyGlkFbo = st.fbo;
    if (!st.colorRb) gHost_glGenRenderbuffers(1, &st.colorRb);
    if (!st.depthStencilRb) gHost_glGenRenderbuffers(1, &st.depthStencilRb);

    gHost_glBindFramebuffer(GL_FRAMEBUFFER, st.fbo);
    gHost_glBindRenderbuffer(GL_RENDERBUFFER, st.colorRb);
    gHost_glRenderbufferStorage(GL_RENDERBUFFER, GL_RGBA8, wantW, wantH);
    gHost_glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, st.colorRb);

    gHost_glBindRenderbuffer(GL_RENDERBUFFER, st.depthStencilRb);
    gHost_glRenderbufferStorage(GL_RENDERBUFFER, GL_DEPTH24_STENCIL8, wantW, wantH);
    gHost_glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, st.depthStencilRb);
    gHost_glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_STENCIL_ATTACHMENT, GL_RENDERBUFFER, st.depthStencilRb);

    st.width = wantW;
    st.height = wantH;
    const GLenum status = gHost_glCheckFramebufferStatus ? gHost_glCheckFramebufferStatus(GL_FRAMEBUFFER) : GL_FRAMEBUFFER_COMPLETE;
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
        "GLKView FBO ready fbo=%{public}u size=%{public}dx%{public}d status=0x%{public}x",
        st.fbo, wantW, wantH, status);
}

void SyncDirectEglSurfaceIfNeeded()
{
    if (!gEgl.ready || !gEgl.createWindowSurface) return;
    HostNativeWindow *newWin = nullptr;
    int32_t newW = 0, newH = 0;
    {
        std::lock_guard<std::mutex> lock(gSurfaceMutex);
        if (!gSurfaceDirty) return;
        newWin = gPendingGlesWindow;
        gPendingGlesWindow = nullptr;
        newW = gPendingWinW;
        newH = gPendingWinH;
        gSurfaceDirty = false;
    }
    if (gEgl.windowSurface) {
        gEgl.makeCurrent(gEgl.display, nullptr, nullptr, nullptr);
        gEgl.currentSurface = nullptr;
        gEgl.currentContext = nullptr;
        if (gEgl.destroySurface) gEgl.destroySurface(gEgl.display, gEgl.windowSurface);
        gEgl.windowSurface = nullptr;
        gEgl.swapIntervalApplied = false;
    }
    if (gEgl.boundWindow) {
        HostDestroyNativeWindow(gEgl.boundWindow, true);
        gEgl.boundWindow = nullptr;
    }
    gEgl.winWidth = 0;
    gEgl.winHeight = 0;
    if (newWin) {
        EGLSurface surf = gEgl.createWindowSurface(gEgl.display, gEgl.config, newWin, nullptr);
        if (surf) {
            gEgl.windowSurface = surf;
            gEgl.boundWindow = newWin;
            gEgl.winWidth = newW;
            gEgl.winHeight = newH;
            gEgl.swapIntervalApplied = false;
            gGlesDirectPresenting.store(true, std::memory_order_release);
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
                "Direct EGLWindowSurface ready surf=%{public}p size=%{public}dx%{public}d",
                surf, newW, newH);
        } else {
            OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosGLES",
                "eglCreateWindowSurface failed err=0x%{public}x", gEgl.getError ? gEgl.getError() : 0);
            HostDestroyNativeWindow(newWin, false);
            gGlesDirectPresenting.store(false, std::memory_order_release);
    gLegacyGlkFbo = 0;
        }
    } else {
        gGlesDirectPresenting.store(false, std::memory_order_release);
    gLegacyGlkFbo = 0;
    }
}

bool MakeEaglCurrentInternal(void *ctx)
{
    if (!gEgl.ready) return true;
    if (!ctx) {
        if (gThreadEglContext != nullptr || gThreadEglSurface != nullptr) {
            gEgl.makeCurrent(gEgl.display, nullptr, nullptr, nullptr);
            gThreadEglSurface = nullptr;
            gThreadEglContext = nullptr;
        }
        gCurrentEaglContext = nullptr;
        return true;
    }
    EGLContext eglCtx = nullptr;
    EGLSurface pbSurf = nullptr;
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gEaglContexts.find(ctx);
        if (it != gEaglContexts.end()) {
            eglCtx = it->second.eglCtx;
            pbSurf = it->second.pbufferSurface;
        }
    }
    if (!eglCtx) return false;
    EGLSurface surf = gEgl.windowSurface ? gEgl.windowSurface : (pbSurf ? pbSurf : gEgl.dummySurface);
    if (gThreadEglContext == eglCtx && gThreadEglSurface == surf) {
        gCurrentEaglContext = ctx;
        return true;
    }
    const EGLBoolean ok = gEgl.makeCurrent(gEgl.display, surf, surf, eglCtx);
    if (ok) {
        gThreadEglSurface = surf;
        gThreadEglContext = eglCtx;
        gCurrentEaglContext = ctx;
        if (gEgl.windowSurface && !gEgl.swapIntervalApplied && gEgl.swapInterval) {
            gEgl.swapInterval(gEgl.display, 0);
            gEgl.swapIntervalApplied = true;
        }
    } else {
        static std::atomic<unsigned> errLogs {0};
        if (errLogs.fetch_add(1, std::memory_order_relaxed) < 8) {
            OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosGLES",
                "eglMakeCurrent failed ctx=%{public}p surf=%{public}p err=0x%{public}x",
                eglCtx, surf, gEgl.getError ? gEgl.getError() : 0);
        }
    }
    return ok != 0;
}

void *HookEaglInitWithApi(void *self, void *, uint64_t api)
{
    GuestX18Guard guard;
    if (!self) return nullptr;
    InitHostEglAndGles();
    static PerGuestState<bool> gGlesGotPatchedByGuest;
    if (!gGlesGotPatchedByGuest.current()) {
        gGlesGotPatchedByGuest.current() = true;
        PatchAllGuestGlGots();
    }
    EGLContext eglCtx = nullptr;
    if (gEgl.ready) {
        // Always prefer an OpenGL ES 3.0 host context (backwards-compatible with
        // ES 2.0) so OES/APPLE extension thunks (VAOs, glMapBufferOES -> glMapBufferRange)
        // work seamlessly even when the guest requested kEAGLRenderingAPIOpenGLES2.
        const EGLint ctxAttribs[] = { EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE };
        std::lock_guard<std::mutex> lock(gEaglMutex);
        eglCtx = gEgl.createContext(gEgl.display, gEgl.config, gSharedEglContext, ctxAttribs);
        if (!eglCtx) {
            const EGLint ctx2[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
            eglCtx = gEgl.createContext(gEgl.display, gEgl.config, gSharedEglContext, ctx2);
        }
        if (eglCtx && !gSharedEglContext) gSharedEglContext = eglCtx;
        EGLSurface pbSurf = nullptr;
        if (gEgl.createPbufferSurface) {
            const EGLint pbAttribs[] = { EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE };
            pbSurf = gEgl.createPbufferSurface(gEgl.display, gEgl.config, pbAttribs);
        }
        gEaglContexts[self] = EaglContextState { api ? api : 2, eglCtx, pbSurf, nullptr, 0, 0 };
    } else {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        gEaglContexts[self] = EaglContextState { api ? api : 2, nullptr, nullptr, nullptr, 0, 0 };
    }
    static std::atomic<unsigned> logs {0};
    if (logs.fetch_add(1, std::memory_order_relaxed) < 8) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosKits",
            "EAGLContext initWithAPI:%{public}llu bridged self=%{public}p eglCtx=%{public}p",
            (unsigned long long)api, self, eglCtx);
    }
    if (eglCtx && gEgl.makeCurrent && gHost_glGetString) {
        static std::atomic<bool> loggedDriver {false};
        if (!loggedDriver.exchange(true)) {
            gEgl.makeCurrent(gEgl.display, gEgl.dummySurface, gEgl.dummySurface, eglCtx);
            const char *vendor = reinterpret_cast<const char *>(gHost_glGetString(GL_VENDOR));
            const char *renderer = reinterpret_cast<const char *>(gHost_glGetString(GL_RENDERER));
            const char *version = reinterpret_cast<const char *>(gHost_glGetString(GL_VERSION));
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
                "GLES driver: vendor=%{public}s renderer=%{public}s version=%{public}s",
                vendor ? vendor : "?", renderer ? renderer : "?", version ? version : "?");
            // Release from creator thread so a dedicated render thread can bind it.
            gEgl.makeCurrent(gEgl.display, nullptr, nullptr, nullptr);
            gThreadEglContext = nullptr;
            gThreadEglSurface = nullptr;
        }
    }
    return self;
}

void *HookEaglInitWithApiSharegroup(void *self, void *, uint64_t api, void *)
{
    return HookEaglInitWithApi(self, nullptr, api);
}

void *HookEaglInitWithApiProperties(void *self, void *, uint64_t api, void *)
{
    return HookEaglInitWithApi(self, nullptr, api);
}

uint64_t HookEaglApi(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gEaglMutex);
    auto it = gEaglContexts.find(self);
    return it != gEaglContexts.end() ? it->second.api : 2;
}

void *HookEaglSharegroup(void *, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gEaglMutex);
    if (!gCachedEaglSharegroup) {
        GuestSceneCalls calls;
        if (void *sgCls = calls.getClass("EAGLSharegroup")) {
            gCachedEaglSharegroup = calls.callObject(sgCls, "alloc");
        } else if (void *objCls = calls.getClass("NSObject")) {
            gCachedEaglSharegroup = calls.callObject(calls.callObject(objCls, "alloc"), "init");
        }
    }
    return gCachedEaglSharegroup;
}

bool HookEaglSetCurrentContext(void *, void *, void *ctx)
{
    GuestX18Guard guard;
    return MakeEaglCurrentInternal(ctx);
}

void *HookEaglCurrentContext(void *, void *)
{
    GuestX18Guard guard;
    return gCurrentEaglContext;
}

bool HookEaglRenderbufferStorageFromDrawable(void *self, void *, uint64_t target, void *drawable)
{
    GuestX18Guard guard;
    if (!self) return false;
    MakeEaglCurrentInternal(self);
    int32_t w = 720, h = 1600;
    if (drawable) {
        GuestSceneCalls calls;
        using GetRect = CGRect2 (*)(void *, void *);
        using GetDouble = double (*)(void *, void *);
        double scale = 2.0;
        if (const auto getS = reinterpret_cast<GetDouble>(calls.lookup(drawable, "contentsScale"))) {
            const double s = getS(drawable, calls.selector("contentsScale"));
            if (std::isfinite(s) && s >= 1.0 && s <= 6.0) scale = s;
        }
        if (const auto getB = reinterpret_cast<GetRect>(calls.lookup(drawable, "bounds"))) {
            const CGRect2 b = getB(drawable, calls.selector("bounds"));
            if (b.size.width > 1.0 && b.size.height > 1.0) {
                w = std::clamp<int32_t>(static_cast<int32_t>(std::lround(b.size.width * scale)), 64, 4096);
                h = std::clamp<int32_t>(static_cast<int32_t>(std::lround(b.size.height * scale)), 64, 4096);
            }
        }
    }
    if (gHost_glRenderbufferStorage) {
        gHost_glRenderbufferStorage(static_cast<GLenum>(target ? target : GL_RENDERBUFFER), GL_RGBA8, w, h);
    }
    if (gHost_glViewport) {
        gHost_glViewport(0, 0, w, h);
    }
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto &st = gEaglContexts[self];
        st.drawableLayer = drawable;
        st.drawableW = w;
        st.drawableH = h;
    }
    return true;
}

bool HookEaglPresentRenderbuffer(void *self, void *, uint64_t)
{
    GuestX18Guard guard;
    if (!self) return false;
    if (CurrentSession().surface) {
        std::lock_guard<std::mutex> lock(CurrentSession().surface->mutex);
        if (!CurrentSession().surface->visible) return true;
    }
    const uint64_t guestBase = CurrentSession().g_guestBegin;
    gGlesActive.store(true, std::memory_order_release);
    CurrentSession().glesActive.store(true, std::memory_order_release);
    if (gEglOwnerGuestBegin.load(std::memory_order_acquire) == 0) {
        gEglOwnerGuestBegin.store(guestBase, std::memory_order_release);
        gEglOwnerHandle.store(CurrentSession().logicalPid, std::memory_order_release);
    }

    void *layer = nullptr;
    int32_t w = 0, h = 0;
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gEaglContexts.find(self);
        if (it != gEaglContexts.end()) {
            layer = it->second.drawableLayer;
            w = it->second.drawableW;
            h = it->second.drawableH;
        }
    }

    const bool inFullSim = CurrentSession().fullSimulatorProcess.load(std::memory_order_acquire);
    if (!inFullSim) {
        SyncDirectEglSurfaceIfNeeded();
    }
    if (!inFullSim && MakeEaglCurrentInternal(self) &&
        gEgl.windowSurface != nullptr && gEgl.swapBuffers != nullptr &&
        gEgl.winWidth > 0 && gEgl.winHeight > 0 &&
        w > 0 && h > 0 &&
        gHost_glBlitFramebuffer && gHost_glBindFramebuffer && gHost_glGetIntegerv) {
        timespec t0 {}, t1 {};
        clock_gettime(CLOCK_MONOTONIC, &t0);

        GLint guestFbo = 0;
        gHost_glGetIntegerv(GL_FRAMEBUFFER_BINDING, &guestFbo);
        if (guestFbo != 0) {
            const GLboolean scissorOn = gHost_glIsEnabled ? gHost_glIsEnabled(GL_SCISSOR_TEST) : 0;
            if (scissorOn && gHost_glDisable) gHost_glDisable(GL_SCISSOR_TEST);
            gHost_glBindFramebuffer(GL_READ_FRAMEBUFFER, static_cast<GLuint>(guestFbo));
            gHost_glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
            gHost_glBlitFramebuffer(0, 0, w, h, 0, 0, gEgl.winWidth, gEgl.winHeight,
                GL_COLOR_BUFFER_BIT, GL_LINEAR);
            gHost_glBindFramebuffer(GL_FRAMEBUFFER, static_cast<GLuint>(guestFbo));
            if (scissorOn && gHost_glEnable) gHost_glEnable(GL_SCISSOR_TEST);
        }
        gEgl.swapBuffers(gEgl.display, gEgl.windowSurface);
        PumpAudioUnits();

        clock_gettime(CLOCK_MONOTONIC, &t1);
        const uint64_t t0Ns = uint64_t(t0.tv_sec) * 1000000000ULL + t0.tv_nsec;
        const uint64_t t1Ns = uint64_t(t1.tv_sec) * 1000000000ULL + t1.tv_nsec;
        if (gFpsWindowStartNs == 0) {
            gFpsWindowStartNs = t1Ns;
            gFpsWindowFrames = 0;
            gFpsSwapNsAcc = 0;
        }
        ++gFpsWindowFrames;
        if (t1Ns >= t0Ns) gFpsSwapNsAcc += (t1Ns - t0Ns);
        if (t1Ns - gFpsWindowStartNs >= 2000000000ULL) {
            const double fps = double(gFpsWindowFrames) * 1e9 / double(t1Ns - gFpsWindowStartNs);
            const double avgSwapMs = double(gFpsSwapNsAcc) / (1e6 * double(gFpsWindowFrames));
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
                "EAGL direct-EGL size=%{public}dx%{public}d->%{public}dx%{public}d fps=%{public}.1f blit+swap=%{public}.2fms",
                w, h, gEgl.winWidth, gEgl.winHeight, fps, avgSwapMs);
            gFpsWindowStartNs = t1Ns;
            gFpsWindowFrames = 0;
            gFpsSwapNsAcc = 0;
        }
        return true;
    }

    if (layer && w > 0 && h > 0 && gHost_glGetIntegerv && MakeEaglCurrentInternal(self)) {
        GLint fbo = 0;
        gHost_glGetIntegerv(GL_FRAMEBUFFER_BINDING, &fbo);
        GuestSceneCalls calls;
        PresentFboToLayer(calls, layer, static_cast<GLuint>(fbo), w, h, /*flipY=*/inFullSim);
        static std::atomic<unsigned> presentLogs {0};
        const unsigned n = presentLogs.fetch_add(1, std::memory_order_relaxed);
        if (n < 5 || (n % 300) == 0) {
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
                "EAGL presentRenderbuffer->layer n=%{public}u size=%{public}dx%{public}d fbo=%{public}d layer=%{public}p",
                n, w, h, fbo, layer);
        }
    }
    PumpAudioUnits();
    return true;
}

bool HookEaglPresentRenderbufferWithDouble(void *self, void *sel, uint64_t target, double)
{
    return HookEaglPresentRenderbuffer(self, sel, target);
}

bool HookEaglReturnNo(void *, void *)
{
    GuestX18Guard guard;
    return false;
}

void HookEaglSetBoolNoop(void *, void *, bool)
{
    GuestX18Guard guard;
}

void HookEaglDealloc(void *self, void *)
{
    GuestX18Guard guard;
    EGLContext eglCtx = nullptr;
    if (self) {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gEaglContexts.find(self);
        if (it != gEaglContexts.end()) {
            eglCtx = it->second.eglCtx;
            gEaglContexts.erase(it);
        }
        if (gCurrentEaglContext == self) gCurrentEaglContext = nullptr;
    }
    if (eglCtx && eglCtx != gSharedEglContext && gEgl.ready && gEgl.destroyContext) {
        gEgl.destroyContext(gEgl.display, eglCtx);
    }
    using FreeFn = void (*)(void *);
    if (const auto dispose = reinterpret_cast<FreeFn>(HmGuestObjcRuntimeSymbol("_object_dispose"))) {
        dispose(self);
    }
}

void HookGlkViewSetContext(void *self, void *, void *ctx)
{
    GuestX18Guard guard;
    if (!self) return;
    GuestSceneCalls calls;
    void *prev = nullptr;
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto &st = gGlkViews[self];
        prev = st.context;
        if (ctx) {
            calls.callObject(ctx, "retain");
            st.context = ctx;
        } else {
            st.context = nullptr;
        }
    }
    if (prev) calls.callObject(prev, "release");
}

void *HookGlkViewContext(void *self, void *)
{
    GuestX18Guard guard;
    std::lock_guard<std::mutex> lock(gEaglMutex);
    auto it = gGlkViews.find(self);
    return it != gGlkViews.end() ? it->second.context : nullptr;
}

void ComputeGlkViewSize(GuestSceneCalls &calls, void *self, CGRect2 &outBounds, int32_t &outW, int32_t &outH)
{
    using GetRect = CGRect2 (*)(void *, void *);
    using GetDouble = double (*)(void *, void *);
    outBounds = CGRect2{{0, 0}, {363.0, 817.0}};
    if (const auto getB = reinterpret_cast<GetRect>(calls.lookup(self, "bounds"))) {
        const CGRect2 b = getB(self, calls.selector("bounds"));
        if (b.size.width > 1.0 && b.size.height > 1.0) outBounds = b;
    }
    double scale = 0.0;
    if (const auto getS = reinterpret_cast<GetDouble>(calls.lookup(self, "contentScaleFactor"))) {
        const double s = getS(self, calls.selector("contentScaleFactor"));
        if (std::isfinite(s) && s >= 1.0 && s <= 6.0) scale = s;
    }
    if (scale <= 1.0) {
        if (void *screenCls = calls.getClass("UIScreen")) {
            if (void *mainScreen = calls.callObject(screenCls, "mainScreen")) {
                if (const auto getS = reinterpret_cast<GetDouble>(calls.lookup(mainScreen, "scale"))) {
                    const double s = getS(mainScreen, calls.selector("scale"));
                    if (std::isfinite(s) && s >= 1.0 && s <= 6.0) scale = s;
                }
            }
        }
    }
    if (scale < 1.0) scale = 2.0;
    outW = std::clamp<int32_t>(static_cast<int32_t>(std::lround(outBounds.size.width * scale)), 64, 4096);
    outH = std::clamp<int32_t>(static_cast<int32_t>(std::lround(outBounds.size.height * scale)), 64, 4096);
}

long HookGlkViewDrawableWidth(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return 0;
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gGlkViews.find(self);
        if (it != gGlkViews.end() && it->second.width > 0) return it->second.width;
    }
    GuestSceneCalls calls;
    CGRect2 b {};
    int32_t w = 0, h = 0;
    ComputeGlkViewSize(calls, self, b, w, h);
    return w;
}

long HookGlkViewDrawableHeight(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return 0;
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gGlkViews.find(self);
        if (it != gGlkViews.end() && it->second.height > 0) return it->second.height;
    }
    GuestSceneCalls calls;
    CGRect2 b {};
    int32_t w = 0, h = 0;
    ComputeGlkViewSize(calls, self, b, w, h);
    return h;
}

void HookGlkViewBindDrawable(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return;
    GuestSceneCalls calls;
    CGRect2 b {};
    int32_t w = 0, h = 0;
    ComputeGlkViewSize(calls, self, b, w, h);
    void *ctx = nullptr;
    GlkViewState st {};
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto &ref = gGlkViews[self];
        ctx = ref.context;
        st = ref;
    }
    if (!ctx) ctx = gCurrentEaglContext;
    SyncDirectEglSurfaceIfNeeded();
    if (!ctx || !MakeEaglCurrentInternal(ctx)) return;
    if (gEgl.windowSurface && gEgl.winWidth > 0 && gEgl.winHeight > 0) {
        gActiveScreenFbo = 0;
        if (gHost_glBindFramebuffer) gHost_glBindFramebuffer(GL_FRAMEBUFFER, 0);
        if (gHost_glViewport) gHost_glViewport(0, 0, gEgl.winWidth, gEgl.winHeight);
        return;
    }
    EnsureGlkViewFbo(st, w, h);
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto &ref = gGlkViews[self];
        ref.fbo = st.fbo;
        ref.colorRb = st.colorRb;
        ref.depthStencilRb = st.depthStencilRb;
        ref.width = st.width;
        ref.height = st.height;
    }
    gActiveScreenFbo = st.fbo;
    if (gHost_glBindFramebuffer) gHost_glBindFramebuffer(GL_FRAMEBUFFER, st.fbo);
    if (gHost_glViewport) gHost_glViewport(0, 0, st.width, st.height);
}

void HookGlkViewDeleteDrawable(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return;
    GlkViewState st {};
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto it = gGlkViews.find(self);
        if (it == gGlkViews.end()) return;
        st = it->second;
        it->second.fbo = 0;
        it->second.colorRb = 0;
        it->second.depthStencilRb = 0;
        it->second.width = 0;
        it->second.height = 0;
    }
    if (st.context && MakeEaglCurrentInternal(st.context)) {
        if (st.fbo && gHost_glDeleteFramebuffers) gHost_glDeleteFramebuffers(1, &st.fbo);
        if (st.colorRb && gHost_glDeleteRenderbuffers) gHost_glDeleteRenderbuffers(1, &st.colorRb);
        if (st.depthStencilRb && gHost_glDeleteRenderbuffers) gHost_glDeleteRenderbuffers(1, &st.depthStencilRb);
    }
}

void HookGlkViewDisplay(void *self, void *)
{
    GuestX18Guard guard;
    if (!self) return;
    if (CurrentSession().surface) {
        std::lock_guard<std::mutex> lock(CurrentSession().surface->mutex);
        if (!CurrentSession().surface->visible) return;
    }
    const uint64_t guestBase = CurrentSession().g_guestBegin;
    gGlesActive.store(true, std::memory_order_release);
    CurrentSession().glesActive.store(true, std::memory_order_release);
    if (gEglOwnerGuestBegin.load(std::memory_order_acquire) == 0) {
        gEglOwnerGuestBegin.store(guestBase, std::memory_order_release);
        gEglOwnerHandle.store(CurrentSession().logicalPid, std::memory_order_release);
    }
    GuestSceneCalls calls;
    CGRect2 bounds {};
    int32_t w = 0, h = 0;
    ComputeGlkViewSize(calls, self, bounds, w, h);

    void *ctx = nullptr;
    GlkViewState st {};
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto &ref = gGlkViews[self];
        ctx = ref.context;
        st = ref;
    }
    if (!ctx) ctx = gCurrentEaglContext;
    SyncDirectEglSurfaceIfNeeded();
    if (!ctx || !MakeEaglCurrentInternal(ctx)) return;

    const bool directEgl = (gEgl.windowSurface != nullptr && gEgl.swapBuffers != nullptr &&
                            gEgl.winWidth > 0 && gEgl.winHeight > 0);
    if (directEgl) {
        st.width = gEgl.winWidth;
        st.height = gEgl.winHeight;
        st.frameCount++;
        {
            std::lock_guard<std::mutex> lock(gEaglMutex);
            auto &ref = gGlkViews[self];
            ref.width = st.width;
            ref.height = st.height;
            ref.frameCount = st.frameCount;
        }
        const GLuint prevFbo = gActiveScreenFbo;
        gActiveScreenFbo = 0;
        if (gHost_glBindFramebuffer) gHost_glBindFramebuffer(GL_FRAMEBUFFER, 0);
        if (gHost_glViewport) gHost_glViewport(0, 0, st.width, st.height);

        timespec t0 {}, t1 {}, t2 {};
        clock_gettime(CLOCK_MONOTONIC, &t0);
        void *delegate = calls.lookup(self, "delegate") ? calls.callObject(self, "delegate") : nullptr;
        if (delegate && calls.lookup(delegate, "glkView:drawInRect:")) {
            using DrawDelegateFn = void (*)(void *, void *, void *, CGRect2);
            const auto fn = reinterpret_cast<DrawDelegateFn>(calls.lookup(delegate, "glkView:drawInRect:"));
            fn(delegate, calls.selector("glkView:drawInRect:"), self, bounds);
        } else if (void *drawImp = calls.lookup(self, "drawRect:")) {
            using DrawRectFn = void (*)(void *, void *, CGRect2);
            reinterpret_cast<DrawRectFn>(drawImp)(self, calls.selector("drawRect:"), bounds);
        }
        clock_gettime(CLOCK_MONOTONIC, &t1);

        gEgl.swapBuffers(gEgl.display, gEgl.windowSurface);
        PumpAudioUnits();

        clock_gettime(CLOCK_MONOTONIC, &t2);
        const uint64_t t0Ns = uint64_t(t0.tv_sec) * 1000000000ULL + t0.tv_nsec;
        const uint64_t t1Ns = uint64_t(t1.tv_sec) * 1000000000ULL + t1.tv_nsec;
        const uint64_t t2Ns = uint64_t(t2.tv_sec) * 1000000000ULL + t2.tv_nsec;
        if (gFpsWindowStartNs == 0) {
            gFpsWindowStartNs = t2Ns;
            gFpsWindowFrames = 0;
            gFpsDrawNsAcc = 0;
            gFpsSwapNsAcc = 0;
        }
        ++gFpsWindowFrames;
        if (t1Ns >= t0Ns) gFpsDrawNsAcc += (t1Ns - t0Ns);
        if (t2Ns >= t1Ns) gFpsSwapNsAcc += (t2Ns - t1Ns);
        if (t2Ns - gFpsWindowStartNs >= 2000000000ULL) {
            const double fps = double(gFpsWindowFrames) * 1e9 / double(t2Ns - gFpsWindowStartNs);
            const double avgDrawMs = double(gFpsDrawNsAcc) / (1e6 * double(gFpsWindowFrames));
            const double avgSwapMs = double(gFpsSwapNsAcc) / (1e6 * double(gFpsWindowFrames));
            OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
                "GLKView direct-EGL frame=%{public}llu size=%{public}dx%{public}d fps=%{public}.1f draw=%{public}.2fms swap=%{public}.2fms",
                (unsigned long long)st.frameCount, st.width, st.height, fps, avgDrawMs, avgSwapMs);
            gFpsWindowStartNs = t2Ns;
            gFpsWindowFrames = 0;
            gFpsDrawNsAcc = 0;
            gFpsSwapNsAcc = 0;
        }
        gActiveScreenFbo = prevFbo;
        return;
    }

    EnsureGlkViewFbo(st, w, h);
    st.frameCount++;
    {
        std::lock_guard<std::mutex> lock(gEaglMutex);
        auto &ref = gGlkViews[self];
        ref.fbo = st.fbo;
        ref.colorRb = st.colorRb;
        ref.depthStencilRb = st.depthStencilRb;
        ref.width = st.width;
        ref.height = st.height;
        ref.frameCount = st.frameCount;
    }
    if (!st.fbo) return;

    const GLuint prevFbo = gActiveScreenFbo;
    gActiveScreenFbo = st.fbo;
    if (gHost_glBindFramebuffer) gHost_glBindFramebuffer(GL_FRAMEBUFFER, st.fbo);
    if (gHost_glViewport) gHost_glViewport(0, 0, st.width, st.height);

    // Invoke GLKViewDelegate glkView:drawInRect: or subclass drawRect:.
    void *delegate = calls.lookup(self, "delegate") ? calls.callObject(self, "delegate") : nullptr;
    if (delegate && calls.lookup(delegate, "glkView:drawInRect:")) {
        using DrawDelegateFn = void (*)(void *, void *, void *, CGRect2);
        const auto fn = reinterpret_cast<DrawDelegateFn>(calls.lookup(delegate, "glkView:drawInRect:"));
        fn(delegate, calls.selector("glkView:drawInRect:"), self, bounds);
    } else if (void *drawImp = calls.lookup(self, "drawRect:")) {
        using DrawRectFn = void (*)(void *, void *, CGRect2);
        reinterpret_cast<DrawRectFn>(drawImp)(self, calls.selector("drawRect:"), bounds);
    }

    void *layer = calls.callObject(self, "layer");
    if (layer) {
        PresentFboToLayer(calls, layer, st.fbo, st.width, st.height,
            /*flipY=*/CurrentSession().fullSimulatorProcess.load(std::memory_order_acquire));
    }
    PumpAudioUnits();
    if (st.frameCount <= 3 || (st.frameCount % 300) == 0) {
        OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
            "GLKView display frame=%{public}llu size=%{public}dx%{public}d delegate=%{public}p",
            (unsigned long long)st.frameCount, st.width, st.height, delegate);
    }
    gActiveScreenFbo = prevFbo;
}

} // namespace

void ResetOpenGLESKit()
{
    gGlesInstalledByGuest.eraseCurrent();
    const uint64_t base = CurrentSession().g_guestBegin;
    CurrentSession().glesActive.store(false, std::memory_order_release);
    const uint64_t owner = gEglOwnerGuestBegin.load(std::memory_order_acquire);
    if (owner != 0 && owner != base) {
        // Another live guest owns the EGL direct surface; do not wipe its GLES state.
        return;
    }
    gEglOwnerGuestBegin.store(0, std::memory_order_release);
    gEglOwnerHandle.store(0, std::memory_order_release);
    gGlesActive.store(false, std::memory_order_release);
    gGlesDirectPresenting.store(false, std::memory_order_release);
    gLegacyGlkFbo = 0;
    gFpsWindowStartNs = 0;
    gFpsWindowFrames = 0;
    {
        std::lock_guard<std::mutex> lock(gSurfaceMutex);
        if (gPendingGlesWindow) {
            HostDestroyNativeWindow(gPendingGlesWindow, false);
            gPendingGlesWindow = nullptr;
        }
        gPendingSurfaceId = 0;
        gPendingWinW = 0;
        gPendingWinH = 0;
        gSurfaceDirty = true;
    }
    std::lock_guard<std::mutex> lock(gEaglMutex);
    gEaglContexts.clear();
    gGlkViews.clear();
    gCachedEaglSharegroup = nullptr;
    gSharedEglContext = nullptr;
    gCgSymsByGuest.current() = {};
}

bool IsOpenGLESActive()
{
    return CurrentSession().glesActive.load(std::memory_order_acquire);
}

bool IsOpenGLESDirectPresenting()
{
    const uint64_t base = CurrentSession().g_guestBegin;
    const uint64_t owner = gEglOwnerGuestBegin.load(std::memory_order_acquire);
    return base != 0 && owner == base && gGlesDirectPresenting.load(std::memory_order_acquire);
}

bool InstallOpenGLESKit(GuestSceneCalls &calls)
{
    if (gGlesInstalledByGuest.current()) return false;
    void *eaglCls = calls.getClass("EAGLContext");
    if (!eaglCls) return false;

    SwizzleInstanceMethod(calls, eaglCls, "initWithAPI:", reinterpret_cast<void *>(HookEaglInitWithApi));
    SwizzleInstanceMethod(calls, eaglCls, "initWithAPI:sharegroup:", reinterpret_cast<void *>(HookEaglInitWithApiSharegroup));
    SwizzleInstanceMethod(calls, eaglCls, "initWithAPI:properties:", reinterpret_cast<void *>(HookEaglInitWithApiProperties));
    SwizzleInstanceMethod(calls, eaglCls, "API", reinterpret_cast<void *>(HookEaglApi));
    SwizzleInstanceMethod(calls, eaglCls, "sharegroup", reinterpret_cast<void *>(HookEaglSharegroup));
    SwizzleInstanceMethod(calls, eaglCls, "renderbufferStorage:fromDrawable:", reinterpret_cast<void *>(HookEaglRenderbufferStorageFromDrawable));
    SwizzleInstanceMethod(calls, eaglCls, "presentRenderbuffer:", reinterpret_cast<void *>(HookEaglPresentRenderbuffer));
    SwizzleInstanceMethod(calls, eaglCls, "presentRenderbuffer:atTime:", reinterpret_cast<void *>(HookEaglPresentRenderbufferWithDouble));
    SwizzleInstanceMethod(calls, eaglCls, "presentRenderbuffer:afterMinimumDuration:", reinterpret_cast<void *>(HookEaglPresentRenderbufferWithDouble));
    SwizzleInstanceMethod(calls, eaglCls, "isMultiThreaded", reinterpret_cast<void *>(HookEaglReturnNo));
    SwizzleInstanceMethod(calls, eaglCls, "setMultiThreaded:", reinterpret_cast<void *>(HookEaglSetBoolNoop));
    SwizzleInstanceMethod(calls, eaglCls, "dealloc", reinterpret_cast<void *>(HookEaglDealloc));
    SwizzleClassMethod(calls, eaglCls, "setCurrentContext:", reinterpret_cast<void *>(HookEaglSetCurrentContext));
    SwizzleClassMethod(calls, eaglCls, "currentContext", reinterpret_cast<void *>(HookEaglCurrentContext));

    if (void *glkCls = calls.getClass("GLKView")) {
        SwizzleInstanceMethod(calls, glkCls, "setContext:", reinterpret_cast<void *>(HookGlkViewSetContext));
        SwizzleInstanceMethod(calls, glkCls, "context", reinterpret_cast<void *>(HookGlkViewContext));
        SwizzleInstanceMethod(calls, glkCls, "display", reinterpret_cast<void *>(HookGlkViewDisplay));
        SwizzleInstanceMethod(calls, glkCls, "bindDrawable", reinterpret_cast<void *>(HookGlkViewBindDrawable));
        SwizzleInstanceMethod(calls, glkCls, "deleteDrawable", reinterpret_cast<void *>(HookGlkViewDeleteDrawable));
        SwizzleInstanceMethod(calls, glkCls, "drawableWidth", reinterpret_cast<void *>(HookGlkViewDrawableWidth));
        SwizzleInstanceMethod(calls, glkCls, "drawableHeight", reinterpret_cast<void *>(HookGlkViewDrawableHeight));
    }
    gGlesInstalledByGuest.current() = true;
    return true;
}

} // namespace hm::probe::kits

extern "C" bool hm_gles_attach_surface(uint64_t handle, const char *surfaceId, uint32_t width, uint32_t height)
{
#if defined(__OHOS__)
    if (!surfaceId || !surfaceId[0] || width == 0 || height == 0) return false;
    const uint64_t ownerHandle = hm::probe::kits::gEglOwnerHandle.load(std::memory_order_acquire);
    if (handle != 0 && ownerHandle != 0 && handle != ownerHandle) return false;
    if (handle != 0 && ownerHandle == 0) {
        hm::probe::kits::gEglOwnerHandle.store(handle, std::memory_order_release);
    }
    char *end = nullptr;
    const unsigned long long parsed = std::strtoull(surfaceId, &end, 10);
    if (!end || *end != '\0' || parsed == 0) return false;
    {
        std::lock_guard<std::mutex> lock(hm::probe::kits::gSurfaceMutex);
        if (hm::probe::kits::gPendingSurfaceId == parsed &&
            hm::probe::kits::gPendingWinW == static_cast<int32_t>(width) &&
            hm::probe::kits::gPendingWinH == static_cast<int32_t>(height)) {
            return true;
        }
    }
    OHNativeWindow *win = nullptr;
    if (OH_NativeWindow_CreateNativeWindowFromSurfaceId(static_cast<uint64_t>(parsed), &win) != 0 || !win) {
        OH_LOG_Print(LOG_APP, LOG_WARN, 0x484d, "HarmoniosGLES",
            "OH_NativeWindow_CreateNativeWindowFromSurfaceId failed id=%{public}s", surfaceId);
        return false;
    }
    (void)OH_NativeWindow_NativeWindowHandleOpt(win, SET_BUFFER_GEOMETRY,
        static_cast<int32_t>(width), static_cast<int32_t>(height));
    (void)OH_NativeWindow_NativeWindowHandleOpt(win, SET_SWAP_INTERVAL, 0);
    {
        std::lock_guard<std::mutex> lock(hm::probe::kits::gSurfaceMutex);
        if (hm::probe::kits::gPendingGlesWindow) {
            hm::probe::kits::HostDestroyNativeWindow(hm::probe::kits::gPendingGlesWindow, false);
        }
        hm::probe::kits::gPendingGlesWindow = win;
        hm::probe::kits::gPendingSurfaceId = static_cast<uint64_t>(parsed);
        hm::probe::kits::gPendingWinW = static_cast<int32_t>(width);
        hm::probe::kits::gPendingWinH = static_cast<int32_t>(height);
        hm::probe::kits::gSurfaceDirty = true;
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
        "Queued GLES NativeWindow id=%{public}s size=%{public}ux%{public}u", surfaceId, width, height);
    return true;
#else
    (void)surfaceId; (void)width; (void)height;
    return false;
#endif
}

extern "C" bool hm_gles_attach_native_window(uint64_t, void *nativeWindow, uint32_t width, uint32_t height)
{
#if defined(__ANDROID__)
    if (!nativeWindow || width == 0 || height == 0) return false;
    auto *win = static_cast<ANativeWindow *>(nativeWindow);
    ANativeWindow_acquire(win);
    (void)ANativeWindow_setBuffersGeometry(win, static_cast<int32_t>(width),
        static_cast<int32_t>(height), WINDOW_FORMAT_RGBA_8888);
    {
        std::lock_guard<std::mutex> lock(hm::probe::kits::gSurfaceMutex);
        if (hm::probe::kits::gPendingGlesWindow) {
            hm::probe::kits::HostDestroyNativeWindow(hm::probe::kits::gPendingGlesWindow, false);
        }
        hm::probe::kits::gPendingGlesWindow = win;
        hm::probe::kits::gPendingSurfaceId = reinterpret_cast<uintptr_t>(win);
        hm::probe::kits::gPendingWinW = static_cast<int32_t>(width);
        hm::probe::kits::gPendingWinH = static_cast<int32_t>(height);
        hm::probe::kits::gSurfaceDirty = true;
    }
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x484d, "HarmoniosGLES",
        "Queued Android GLES ANativeWindow=%{public}p size=%{public}ux%{public}u", win, width, height);
    return true;
#else
    (void)nativeWindow; (void)width; (void)height;
    return false;
#endif
}

extern "C" void hm_gles_detach_surface(uint64_t handle)
{
    const uint64_t ownerHandle = hm::probe::kits::gEglOwnerHandle.load(std::memory_order_acquire);
    if (handle != 0 && ownerHandle != 0 && handle != ownerHandle) {
        return;
    }
    std::lock_guard<std::mutex> lock(hm::probe::kits::gSurfaceMutex);
    if (hm::probe::kits::gPendingGlesWindow) {
        hm::probe::kits::HostDestroyNativeWindow(hm::probe::kits::gPendingGlesWindow, false);
        hm::probe::kits::gPendingGlesWindow = nullptr;
    }
    hm::probe::kits::gPendingSurfaceId = 0;
    hm::probe::kits::gPendingWinW = 0;
    hm::probe::kits::gPendingWinH = 0;
    hm::probe::kits::gSurfaceDirty = true;
    hm::probe::kits::gGlesDirectPresenting.store(false, std::memory_order_release);
}
#else
namespace hm::probe::kits {
void ResetOpenGLESKit() {}
bool InstallOpenGLESKit(GuestSceneCalls &) { return false; }
bool IsOpenGLESActive() { return false; }
bool IsOpenGLESDirectPresenting() { return false; }
}
extern "C" bool hm_gles_attach_surface(uint64_t, const char *, uint32_t, uint32_t) { return false; }
extern "C" bool hm_gles_attach_native_window(uint64_t, void *, uint32_t, uint32_t) { return false; }
extern "C" void hm_gles_detach_surface(uint64_t) {}
#endif
