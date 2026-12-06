fn main() {
    println!("cargo:rerun-if-changed=assets/phoenix.rc");
    println!("cargo:rerun-if-changed=assets/phoenix.ico");
    // Embeds the app icon; a no-op off Windows.
    embed_resource::compile("assets/phoenix.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("compile assets/phoenix.rc");
}
