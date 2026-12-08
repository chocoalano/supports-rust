fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Start/Stop Windows Service membutuhkan hak administrator, seperti panel XAMPP.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        use embed_manifest::manifest::ExecutionLevel;
        use embed_manifest::{embed_manifest, new_manifest};
        embed_manifest(
            new_manifest("ESAS.Supports.Panel")
                .requested_execution_level(ExecutionLevel::RequireAdministrator),
        )
        .expect("manifest Windows tidak bisa ditanam");
    }
}
