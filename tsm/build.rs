// build.rs
use std::{env, fs, path::PathBuf};

fn stage_guest_payload(variable: &str, default: &str, output_name: &str) {
    println!("cargo:rerun-if-env-changed={variable}");

    let source = env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(default));
    let source = source.canonicalize().unwrap_or_else(|error| {
        panic!(
            "failed to resolve {variable} payload {}: {error} (set {variable} to your file)",
            source.display()
        )
    });

    println!("cargo:rerun-if-changed={}", source.display());

    let destination =
        PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set")).join(output_name);
    fs::copy(&source, &destination).unwrap_or_else(|error| {
        panic!(
            "failed to copy {variable} payload {} to {}: {error}",
            source.display(),
            destination.display()
        )
    });
}

fn main() {
    let standalone = env::var_os("CARGO_FEATURE_STANDALONE").is_some();
    let linkerscript_path = PathBuf::from("memory.x").canonicalize().unwrap();

    // Put the linker script somewhere the linker can find it.
    println!("cargo:rustc-link-arg=-T{}", linkerscript_path.display());
    println!("cargo:rustc-link-arg=-static");
    println!("cargo:rustc-link-arg=-nostdlib");
    // memory.x picks the standalone layout when this symbol is defined.
    if standalone {
        println!("cargo:rustc-link-arg=--defsym=TSM_STANDALONE=1");
    }

    println!("cargo:rerun-if-changed=memory.x");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_STANDALONE");

    if standalone {
        // User-provided guest: Linux ELF, its DTB and an initramfs.
        stage_guest_payload("TSM_GUEST_ELF", "../target/guest/linux/vmlinux", "guest.elf");
        stage_guest_payload("TSM_GUEST_DTB", "../target/linux-tvm.dtb", "guest.dtb");
        stage_guest_payload(
            "TSM_GUEST_INITRD",
            "../target/linux-tvm-initramfs.cpio.gz",
            "guest.initrd",
        );
        stage_dice_package();
    }
}

/// The platform DICE package (`make firmware` builds it), so a standalone TSM
/// attests like one started by Shadowfax. Optional: without it the file is
/// empty and the TSM falls back to an empty attestation context.
fn stage_dice_package() {
    const VARIABLE: &str = "TSM_DICE_PACKAGE";
    println!("cargo:rerun-if-env-changed={VARIABLE}");

    let source = env::var_os(VARIABLE)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../target/artifacts/shadowfax.dice.bin"));
    let destination =
        PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set")).join("dice.bin");

    println!("cargo:rerun-if-changed={}", source.display());
    let package = fs::read(&source).unwrap_or_else(|_| {
        println!(
            "cargo:warning=no DICE package at {}: the standalone TSM evidence will have \
             empty platform and TSM tokens (run `make firmware` or set {VARIABLE})",
            source.display()
        );
        Vec::new()
    });
    fs::write(&destination, package).expect("failed to stage the DICE package");
}
