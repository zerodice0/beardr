use jni::{objects::{JByteArray, JClass, JIntArray, JObject}, sys::{jboolean, jbyteArray, jfloat, jint, jintArray}, JNIEnv};
use std::{cell::RefCell, ffi::{c_char, c_void, CString}, ptr::null_mut};
use crate::{color_font, fonts, paint::cell_metrics, renderer::Renderer, terminal::{Terminal, BACKGROUND}};

extern "C" { fn eglGetProcAddress(name: *const c_char) -> *const c_void; }
struct Surface { renderer: Renderer, terminal: Terminal, size: [i32; 4] }
thread_local! { static SURFACE: RefCell<Option<Surface>> = const { RefCell::new(None) }; }
fn report(env: &mut JNIEnv, result: Result<(), String>) {
    if let Err(error) = result { let _ = env.throw_new("java/lang/IllegalStateException", error); }
}
fn surface(body: impl FnOnce(&mut Surface) -> Result<(), String>) -> Result<(), String> {
    SURFACE.with_borrow_mut(|surface| body(surface.as_mut().ok_or("GL surface not initialized")?))
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_install(mut env: JNIEnv, _: JClass,
    regular: JByteArray, bold: JByteArray, symbols: JByteArray) {
    let result = color_font::initialize(&mut env).and_then(|_| fonts::install_bundled_fonts(|| {
        let read = |bytes| env.convert_byte_array(bytes).map_err(|e| e.to_string());
        Ok([read(regular)?, read(bold)?, read(symbols)?])
    }));
    report(&mut env, result);
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_create(mut env: JNIEnv, _: JClass, view: JObject) {
    let result = SURFACE.with_borrow_mut(|surface| {
        let gl = unsafe { glow::Context::from_loader_function(|symbol| {
            let name = CString::new(symbol).unwrap();
            eglGetProcAddress(name.as_ptr())
        }) };
        let view = env.new_weak_ref(view).map_err(|err| err.to_string())?.ok_or("missing terminal surface")?;
        let renderer = unsafe { Renderer::new(gl, color_font::Wake::new(view)) }?;
        if let Some(existing) = surface {
            // A new EGL context invalidates the old GPU objects, not terminal state.
            existing.renderer = renderer;
        } else {
            *surface = Some(Surface { renderer, terminal: Terminal::new(0)?, size: [80, 24, 16, 37] });
        }
        Ok(())
    });
    report(&mut env, result);
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_resize(mut env: JNIEnv, _: JClass,
    width: jint, height: jint, grid_height: jint, font: jfloat, retain_lower_rows: jboolean) -> jintArray {
    let [cw, ch, ..] = cell_metrics(font);
    let cols = ((width as f32 / cw) as i32).clamp(1, 500);
    let rows = ((grid_height as f32 / ch) as i32).clamp(1, 300);
    let result = surface(|s| {
        s.renderer.clear_ime_tail();
        if retain_lower_rows != 0 {
            s.renderer.retain_ime_tail(grid_height, s.terminal.frame.background);
        }
        s.renderer.resize(width, height, font);
        s.renderer.grid = [cols, rows];
        s.size = [cols, rows, cw as i32, ch as i32];
        s.terminal.resize(cols as u16, rows as u16, cw as u32, ch as u32)
    });
    report(&mut env, result);
    ints(&env, &[cols, rows, cw as i32, ch as i32])
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_feed(mut env: JNIEnv, _: JClass, bytes: JByteArray) {
    let result = env.convert_byte_array(bytes).map_err(|e| e.to_string()).and_then(|bytes| {
        surface(|s| { s.terminal.consume(&bytes); Ok(()) })
    });
    report(&mut env, result);
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_reset(mut env: JNIEnv, _: JClass) {
    let result = surface(|s| {
        let mut terminal = Terminal::new(s.terminal.frame.revision.wrapping_add(1))?;
        s.renderer.clear_ime_tail();
        let [cols, rows, cw, ch] = s.size;
        terminal.resize(cols as u16, rows as u16, cw as u32, ch as u32)?;
        s.terminal = terminal;
        Ok(())
    });
    report(&mut env, result);
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_scroll(mut env: JNIEnv, _: JClass, delta: jint) {
    let result = surface(|s| { s.terminal.scroll(delta); Ok(()) });
    report(&mut env, result);
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_graphics(mut env: JNIEnv, _: JClass, values: JIntArray) {
    let result = (|| {
        let len = env.get_array_length(&values).map_err(|e| e.to_string())? as usize;
        if len % 17 != 0 || len > 4096 * 17 { return Err("invalid graphics buffer length".into()); }
        let mut packed = vec![0; len];
        env.get_int_array_region(&values, 0, &mut packed).map_err(|e| e.to_string())?;
        surface(|s| {
            s.renderer.graphics = packed.chunks_exact(17).map(|p| p.try_into().unwrap()).collect();
            Ok(())
        })
    })();
    report(&mut env, result);
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_linkGrid(env: JNIEnv, _: JClass, x: jint, y: jint) -> jbyteArray {
    let Ok(x) = u16::try_from(x) else { return null_mut(); };
    let Ok(y) = u32::try_from(y) else { return null_mut(); };
    let mut bytes = Vec::new();
    if surface(|s| { bytes = s.terminal.link_grid(x, y)?; Ok(()) }).is_err() { return null_mut(); }
    env.byte_array_from_slice(&bytes).map_or(null_mut(), |array| array.into_raw())
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_alternateScreen(_: JNIEnv, _: JClass) -> jboolean {
    // Only expand the keyboard target when the renderer confirms the primary screen.
    let mut alternate = true;
    let _ = surface(|s| { alternate = s.terminal.alternate_screen()?; Ok(()) });
    alternate.into()
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_textGrid(env: JNIEnv, _: JClass) -> jbyteArray {
    let mut bytes = Vec::new();
    if surface(|s| { bytes = s.terminal.text_grid()?; Ok(()) }).is_err() { return null_mut(); }
    env.byte_array_from_slice(&bytes).map_or(null_mut(), |array| array.into_raw())
}
#[no_mangle]
extern "system" fn Java_io_github_zerodice0_beardr_NativeBridge_draw(mut env: JNIEnv, _: JClass,
    scale: jfloat, pivot_x: jfloat, pivot_y: jfloat, scroll: jint, ime_animating: jboolean) -> jintArray {
    // The drawn cursor and logical caret can differ when a TUI hides the cursor.
    let mut positions = [-1; 6];
    let mut budget_retry = false;
    let result = surface(|s| {
        s.renderer.preview_zoom = [scale, pivot_x, pivot_y];
        s.renderer.graphics_scroll = scroll;
        s.terminal.snapshot()?;
        if ime_animating == 0 { s.renderer.clear_ime_tail(); }
        if s.terminal.frame.width == 0 { return s.renderer.redraw(BACKGROUND); }
        s.renderer.render(&s.terminal.frame)?;
        s.renderer.draw_ime_tail();
        budget_retry = s.renderer.needs_glyph_budget_frame();
        let [_, _, w, h] = s.size;
        positions = s.terminal.frame.cursor_positions(w, h);
        Ok(())
    });
    report(&mut env, result);
    // Worker completions wake the view independently; only budget exhaustion needs the next vsync.
    if budget_retry { ints(&env, &[positions[0], positions[1], positions[2], positions[3], positions[4], positions[5], 1]) }
    else { ints(&env, &positions) }
}
fn ints(env: &JNIEnv, values: &[jint]) -> jintArray {
    env.new_int_array(values.len() as i32).and_then(|a| {
        env.set_int_array_region(&a, 0, values)?; Ok(a.into_raw())
    }).unwrap_or_else(|_| null_mut())
}
