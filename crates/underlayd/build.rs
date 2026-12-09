// Link the patched libkrun that vendor/build.sh installs under
// target/vendor/prefix (or $UNDERLAY_VENDOR_PREFIX), and find it there at
// run time. The app bundle rewrites these paths when it copies the libraries
// in.
use std::path::PathBuf;

fn main() {
    let prefix = std::env::var_os("UNDERLAY_VENDOR_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/vendor/prefix"));
    let lib = prefix.join("lib");
    if !lib.join("libkrun-efi.dylib").exists() {
        panic!("{} has no libkrun-efi.dylib: run vendor/build.sh first", lib.display());
    }
    let lib = lib.canonicalize().unwrap();
    println!("cargo:rerun-if-env-changed=UNDERLAY_VENDOR_PREFIX");
    println!("cargo:rerun-if-changed={}", lib.join("libkrun-efi.dylib").display());
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=dylib=krun-efi");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", lib.display());
    println!(
        "cargo:rustc-env=UNDERLAY_VENDOR_PREFIX={}",
        lib.parent().unwrap().display()
    );
}
