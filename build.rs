use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=native/metaped.cpp");
    println!("cargo:rerun-if-env-changed=KM_MSVC_SYSROOT");
    println!("cargo:rerun-if-env-changed=KM_USE_MSVC");
    if env::var("TARGET").unwrap() != "x86_64-pc-windows-msvc" {
        return;
    }
    let obj = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("metaped.obj");
    // A native x64 Developer Command Prompt already supplies the SDK and STL.
    let msvc = env::var_os("KM_USE_MSVC").is_some_and(|v| v == "1");
    let mut cc = Command::new(if msvc { "cl.exe" } else { "clang-cl" });
    if env::var_os("CARGO_FEATURE_APPEARANCE_PROFILE").is_some() {
        cc.arg("/DKM_APPEARANCE_PROFILE");
    }
    if !msvc {
        cc.arg("--target=x86_64-pc-windows-msvc");
    }
    cc.args([
        "/std:c++17",
        "/O2",
        "/MD",
        "/c",
        "/nologo",
    ]);
    let sdk = env::var_os("KM_MSVC_SYSROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../../deps/msvc"));
    if !msvc && sdk.is_dir() {
        cc.arg("-winsysroot").arg(sdk.canonicalize().unwrap());
    }
    let status = cc
        .arg("native/metaped.cpp")
        .arg(format!("/Fo{}", obj.display()))
        .status()
        .expect("expected clang-cl, or cl.exe with KM_USE_MSVC=1 in an x64 developer shell");
    assert!(status.success(), "MetaPed adapter compilation failed");
    println!("cargo:rustc-link-arg={}", obj.display());
}
