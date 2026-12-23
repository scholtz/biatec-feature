// protox compiles the definitions in Rust, so no protoc binary is needed.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files = [
        "biatec/sync/v1/sync.proto",
        "flagd/sync/v1/sync.proto",
        "flagd/evaluation/v1/evaluation.proto",
        "flagd/evaluation/v2/evaluation.proto",
    ];
    println!("cargo:rerun-if-changed=proto");
    println!("cargo:rerun-if-changed=third_party");
    let descriptors = protox::compile(files, ["proto", "third_party/flagd-schemas"])?;
    tonic_prost_build::configure().compile_fds(descriptors)?;
    Ok(())
}
