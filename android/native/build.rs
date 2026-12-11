use std::{env, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=BEARDR_NATIVE_DIR");
    let root = PathBuf::from(env::var_os("BEARDR_NATIVE_DIR").expect("run ../build-native.sh"));
    let include = root.join("ghostty/include");
    let abi = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64-v8a",
        "x86_64" => "x86_64",
        arch => panic!("unsupported Android architecture {arch}"),
    };
    let lib = root.join("jniLibs").join(abi);
    println!("cargo:rerun-if-changed={}", lib.join("libghostty-vt.so").display());
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=dylib=ghostty-vt");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-lib=dylib=EGL");
    }
    bindgen::Builder::default()
        .header_contents("wrapper.h", "#include <ghostty/vt.h>")
        .clang_arg(format!("-I{}", include.display()))
        .allowlist_function("ghostty_(terminal|render_state|cell|grid_ref|row)_.*")
        .allowlist_var("GHOSTTY_.*")
        .allowlist_type("Ghostty(ColorRgb|RenderStateColors|RenderStateCursor|Style|CellWide|TerminalModeConfig|TerminalScreen)")
        .prepend_enum_name(false)
        .derive_default(true)
        .generate_comments(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate().expect("generate pinned libghostty-vt bindings")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("ghostty.rs"))
        .expect("write libghostty-vt bindings");
}
