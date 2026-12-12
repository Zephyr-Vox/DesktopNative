//! Build script ensuring Cargo re-runs `rust_i18n` proc-macro expansion whenever any
//! multi-file translation dictionary under `locales/` is added, removed, or modified.

fn main() {
    println!("cargo:rerun-if-changed=locales");
}
