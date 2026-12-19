//! Build the Windows x64 callback boundaries separately from client LTO.
//! Only rustc emits executable code. The client binds its own functions.
use std::{env, fs, path::PathBuf, process::Command};

fn compile(out: &std::path::Path, source: &str, name: &str) -> PathBuf {
    println!("cargo::rerun-if-changed={source}");
    let object = out.join(name);
    let status = Command::new(env::var_os("RUSTC").unwrap())
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--target=x86_64-pc-windows-msvc",
            "--emit=obj",
            "-Dwarnings",
            "-Cpanic=abort",
            "-Copt-level=3",
            "-Ccodegen-units=1",
            "-Cembed-bitcode=no",
            source,
            "-o",
        ])
        .arg(&object)
        .status()
        .expect("invoke the pinned Rust compiler");
    assert!(status.success(), "cannot compile {source}");
    object
}

fn word(data: &[u8], i: usize) -> usize {
    u16::from_le_bytes(data[i..i + 2].try_into().unwrap()) as usize
}

fn dword(data: &[u8], i: usize) -> usize {
    u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize
}

// Each ABI must produce the same leaf with a single COFF REL32 reference
// ending at the first byte of its packed function slot. Placing the slot
// immediately after the leaf then needs no change to the emitted code.
fn forwarding_code(object: &[u8]) -> &[u8] {
    assert_eq!(word(object, 0), 0x8664, "expected AMD64 COFF");
    assert_eq!(word(object, 16), 0);
    let symbols = dword(object, 8);
    let mut slots = std::collections::BTreeSet::new();
    let mut code = None;
    let headers = &object[20..20 + 40 * word(object, 2)];
    for section in headers.as_chunks::<40>().0 {
        let size = dword(section, 16);
        if size == 0 || &section[..8] != b".text\0\0\0" {
            continue;
        }
        let data = dword(section, 20);
        let text = &object[data..data + size];
        assert_eq!(size, 7);
        assert_eq!(word(section, 32), 1);
        let relocation = dword(section, 24);
        assert_eq!(word(object, relocation + 8), 4, "expected AMD64 REL32");
        let offset = dword(object, relocation);
        assert_eq!(offset + 4, text.len());
        assert_eq!(dword(text, offset), 0, "unexpected relocation addend");
        let symbol = symbols + 18 * dword(object, relocation + 4);
        assert_eq!(word(object, symbol + 12), 0, "expected external slot");
        let name = object[symbol..symbol + 8]
            .split(|&b| b == 0)
            .next()
            .unwrap();
        assert!(slots.insert(std::str::from_utf8(name).unwrap()));
        assert_eq!(*code.get_or_insert(text), text, "inconsistent call ABI");
    }
    assert_eq!(
        slots,
        ["BATCH", "CONSUME", "DRAW", "NOTIFY", "PREPARE", "UPDATE"].into()
    );
    code.unwrap()
}

fn main() {
    assert_eq!(env::var("TARGET").unwrap(), "x86_64-pc-windows-msvc");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo::rustc-link-search=native={}", out.display());
    let object = compile(&out, "src/engine/hooks/forward.rs", "ve_forward.obj");
    let data = fs::read(object).unwrap();
    fs::write(out.join("ve_forward.bin"), forwarding_code(&data)).unwrap();
    compile(&out, "src/engine/render/clip/packet.rs", "ve_packet.obj");
}
