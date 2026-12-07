#[cfg(target_os = "android")]
mod android_bridge;
#[cfg(target_os = "android")]
mod color_font;
mod fonts;
mod paint;
mod procedural;
#[cfg(any(target_os = "android", test))]
mod renderer;
mod terminal;
