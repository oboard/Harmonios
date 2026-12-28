//! Assemble the guest entry trampoline and compile the Objective-C Metal ABI
//! bridge (`native/graphics/metal_objc_bridge.cpp`) for macOS arm64.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=asm/enter_guest.S");
    println!("cargo:rerun-if-changed=cpp/macos_metal_shims.cpp");
    println!("cargo:rerun-if-changed=../../native/graphics/metal_objc_bridge.cpp");
    println!("cargo:rerun-if-env-changed=CC");
    println!("cargo:rerun-if-env-changed=CXX");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("aarch64") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let enter_obj = out.join("enter_guest.o");
    let status = Command::new(&compiler)
        .args(["-c", "-arch", "arm64", "asm/enter_guest.S", "-o"])
        .arg(&enter_obj)
        .status()
        .unwrap_or_else(|e| panic!("run {compiler}: {e}"));
    assert!(status.success(), "assembling asm/enter_guest.S failed");
    println!("cargo:rustc-link-arg={}", enter_obj.display());

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
        let include_args = [
            "-std=c++17",
            "-O2",
            "-arch",
            "arm64",
            "-D_XOPEN_SOURCE=700",
            "-D_DARWIN_C_SOURCE",
            "-I../../native/graphics",
            "-I../../native/include",
            "-I../../native/platform",
            "-I../../native/platform/execution_probe",
        ];

        let bridge_obj = out.join("metal_objc_bridge.o");
        let st1 = Command::new(&cxx)
            .args(include_args)
            .args(["-c", "../../native/graphics/metal_objc_bridge.cpp", "-o"])
            .arg(&bridge_obj)
            .status()
            .unwrap_or_else(|e| panic!("run {cxx}: {e}"));
        assert!(st1.success(), "compiling metal_objc_bridge.cpp failed");

        let shims_obj = out.join("macos_metal_shims.o");
        let st2 = Command::new(&cxx)
            .args(include_args)
            .args(["-c", "cpp/macos_metal_shims.cpp", "-o"])
            .arg(&shims_obj)
            .status()
            .unwrap_or_else(|e| panic!("run {cxx}: {e}"));
        assert!(st2.success(), "compiling macos_metal_shims.cpp failed");

        println!("cargo:rustc-link-arg={}", bridge_obj.display());
        println!("cargo:rustc-link-arg={}", shims_obj.display());
        println!("cargo:rustc-link-lib=c++");
    }
}
