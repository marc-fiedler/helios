//! Generates gRPC clients from the vendored `proto/` files. `protox` parses them in pure Rust, so
//! building needs no `protoc` installation. Server traits are only built for tests (fakes).

const PROTOS: [&str; 2] = ["gravity/v1/catalog.proto", "singularity/v1/singularity.proto"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let descriptors = protox::compile(PROTOS, ["proto"])?;
    let server = std::env::var_os("CARGO_FEATURE_TESTING").is_some();
    tonic_prost_build::configure().build_server(server).compile_fds(descriptors)?;
    Ok(())
}
