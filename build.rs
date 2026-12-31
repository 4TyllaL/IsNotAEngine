//! Embute o `app.manifest` no executável via recurso Win32.
//! `embed-resource` funciona tanto com toolchain MSVC (rc.exe) quanto GNU (windres).

fn main() {
    println!("cargo:rerun-if-env-changed=IAE_CONTENT_HUB_PUBLIC_KEY");
    let key = std::env::var("IAE_CONTENT_HUB_PUBLIC_KEY").unwrap_or_default();
    let key = key.trim();
    if !key.is_empty() {
        assert!(
            key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "IAE_CONTENT_HUB_PUBLIC_KEY deve conter 64 dígitos hexadecimais minúsculos"
        );
        println!("cargo:rustc-env=IAE_CONTENT_HUB_PUBLIC_KEY={key}");
    }
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/brand/icon.ico");
    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_required()
        .expect("falha ao embutir app.manifest");
}
