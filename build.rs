//! Build script ensuring Cargo re-runs `rust_i18n` proc-macro expansion whenever any
//! multi-file translation dictionary under `locales/` is added, removed, or modified, and
//! embeds the Windows application icon resource into the desktop binary.

fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=assets/icons/app.rc");
    println!("cargo:rerun-if-changed=assets/icons/app.ico");

    embed_resource::compile("assets/icons/app.rc", embed_resource::NONE)
        .manifest_required()
        .expect("failed to compile Windows application icon resource");
}
