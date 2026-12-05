use std::path::PathBuf;

use zpf_bindgen::{generate, Options, Side};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow 仓库根目录");
    let wit_file = repo_root.join("contracts").join("zeroflow.wit");
    println!("cargo:rerun-if-changed={}", wit_file.display());

    let src = generate(&Options {
        contract: wit_file,
        package: None,
        side: Side::Both,
    })
    .expect("从 contracts/zeroflow.wit 生成 Rust 强类型绑定失败");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out_dir.join("bindings.rs"), src).expect("写入 OUT_DIR/bindings.rs 失败");

    let kernel_wit = repo_root
        .parent()
        .expect("e:\\projects\\Zero")
        .join("ZeroPluginFW")
        .join("crates")
        .join("zpf-contract-kernel")
        .join("contracts")
        .join("kernel.wit");
    println!("cargo:rerun-if-changed={}", kernel_wit.display());

    let kernel_src = generate(&Options {
        contract: kernel_wit,
        package: None,
        side: Side::Client,
    })
    .expect("从 kernel.wit 生成内置元契约客户端绑定失败");
    std::fs::write(out_dir.join("kernel_bindings.rs"), kernel_src)
        .expect("写入 OUT_DIR/kernel_bindings.rs 失败");
}
