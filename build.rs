//! Names the system libraries to link; see `vendor/windows-link` for why this
//! is not automatic here. Also puts the logo into the program.

/// Rust's GNU toolchain ships import libraries for these.
const BUNDLED: [&str; 9] =
    ["kernel32", "user32", "gdi32", "comdlg32", "shell32", "advapi32", "ole32", "oleaut32", "rpcrt4"];

/// It has none for these. GNU `ld` can read the DLL itself instead, but only
/// for functions the DLL implements: it takes a forwarded export for data and
/// the program then dies at start-up. `--disable-auto-import` turns that into
/// a link error.
const DIRECT: [&str; 4] = ["gdiplus", "dwmapi", "shcore", "combase"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let root = std::env::var("SystemRoot").expect("SystemRoot is always set on Windows");
    println!("cargo:rustc-link-arg=-Wl,--disable-auto-import");
    for library in BUNDLED {
        println!("cargo:rustc-link-arg=-l{library}");
    }
    for dll in DIRECT {
        println!("cargo:rustc-link-arg={root}\\System32\\{dll}.dll");
    }

    println!("cargo:rerun-if-changed=assets/logo.ico");
    let object = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("logo.o");
    std::fs::write(&object, icon_object(&std::fs::read("assets/logo.ico").unwrap())).unwrap();
    println!("cargo:rustc-link-arg-bins={}", object.display());
}

/// Object file with an icon as resource 1. Rust's GNU toolchain has no resource
/// compiler, and this is all one would do here. Only for x86-64.
fn icon_object(ico: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = usize::from(ico[4]);
    let entries: Vec<usize> = (0..count).map(|i| 6 + 16 * i).collect();
    let mut files: Vec<Vec<u8>> =
        entries.iter().map(|&at| ico[number(at + 12)..][..number(at + 8)].to_vec()).collect();
    // The list of sizes: as in the file, but with resource numbers for offsets.
    let mut group = ico[..6].to_vec();
    for (i, &at) in entries.iter().enumerate() {
        group.extend(&ico[at..at + 12]);
        group.extend((i as u16 + 1).to_le_bytes());
    }
    files.push(group);

    // Three levels of folders: type (3 icon, 14 group), number, language.
    const FOLDER: u32 = 1 << 31;
    let folder = |items: &[(u32, usize)]| {
        let mut bytes = vec![0; 14];
        bytes.extend((items.len() as u16).to_le_bytes());
        for &(id, at) in items {
            bytes.extend(id.to_le_bytes());
            bytes.extend((at as u32).to_le_bytes());
        }
        bytes
    };
    let inside = |at: usize| at | FOLDER as usize;
    let (icons, groups) = (32, 32 + 16 + 8 * count);
    let languages = groups + 24;
    let places = languages + 24 * files.len();
    let mut data = folder(&[(3, inside(icons)), (14, inside(groups))]);
    data.extend(folder(&(0..count).map(|i| (i as u32 + 1, inside(languages + 24 * i))).collect::<Vec<_>>()));
    data.extend(folder(&[(1, inside(languages + 24 * count))]));
    for i in 0..files.len() {
        data.extend(folder(&[(0, places + 16 * i)]));
    }
    let mut start = places + 16 * files.len();
    for file in &files {
        for value in [start as u32, file.len() as u32, 0, 0] {
            data.extend(value.to_le_bytes());
        }
        start += file.len().next_multiple_of(4);
    }
    for file in &mut files {
        file.resize(file.len().next_multiple_of(4), 0);
        data.extend_from_slice(file);
    }

    let relocations = 60 + data.len() as u32;
    let symbols = relocations + 10 * files.len() as u32;
    let mut object = Vec::new();
    // Header: x86-64, one section, one symbol.
    object.extend([0x64, 0x86, 1, 0, 0, 0, 0, 0]);
    object.extend(symbols.to_le_bytes());
    object.extend([1, 0, 0, 0, 0, 0, 0, 0]);
    // Section: readable data, aligned to 4 bytes.
    object.extend(b".rsrc\0\0\0\0\0\0\0\0\0\0\0");
    for value in [data.len() as u32, 60, relocations, 0, files.len() as u32, 0x4030_0040] {
        object.extend(value.to_le_bytes());
    }
    object.extend(data);
    // The linker turns each start into an address relative to the program.
    for i in 0..files.len() {
        object.extend((places as u32 + 16 * i as u32).to_le_bytes());
        object.extend([0, 0, 0, 0, 3, 0]);
    }
    // Symbol for the section, then an empty string table.
    object.extend(b".rsrc\0\0\0\0\0\0\0\x01\0\0\0\x03\0\x04\0\0\0");
    object
}
