// protox compiles the definitions in Rust, so no protoc binary is needed.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    // The client for the provider, and apart from it the server for its tests.
    for (directory, client) in [("client", true), ("server", false)] {
        let out = out.join(directory);
        std::fs::create_dir_all(&out)?;
        tonic_prost_build::configure()
            .build_client(client)
            .build_server(!client)
            .out_dir(out)
            .compile_fds(protox::compile(["sync.proto"], ["proto"])?)?;
    }
    Ok(())
}
