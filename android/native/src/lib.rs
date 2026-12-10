#[cfg(target_os = "android")]
mod android_bridge;
#[cfg(any(target_os = "android", test))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod color_font;
mod fonts;
mod paint;
mod procedural;
#[cfg(any(target_os = "android", test))]
mod renderer;
mod terminal;
