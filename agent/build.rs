// Ensure `www/` exists so include_dir! compiles even when the viewer build
// (pnpm build:agent-www) wiped it or it was never created.
fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("www");
    let _ = std::fs::create_dir_all(&dir);
    println!("cargo:rerun-if-changed=www");
    println!("cargo:rerun-if-changed=build.rs");
}
