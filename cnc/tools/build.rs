//! The logo as the icon of the .exe on Windows (crates/ui tells where it is).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if let Ok(icon) = std::env::var("DEP_PROCERION_UI_RES") {
        println!("cargo:rerun-if-changed={icon}");
        println!("cargo:rustc-link-arg-bins={icon}");
    }
}
