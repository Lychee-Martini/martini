#![cfg(windows)]

use std::process::Command;

fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn parse_pe_imported_dlls(bytes: &[u8]) -> Vec<String> {
    assert!(bytes.len() > 0x40, "Binary is too small to be a valid PE");
    assert_eq!(&bytes[0..2], b"MZ", "Missing MZ DOS header");

    let pe_offset = read_u32_le(bytes, 0x3C) as usize;
    assert_eq!(
        &bytes[pe_offset..pe_offset + 4],
        b"PE\0\0",
        "Missing PE signature"
    );

    let num_sections = read_u16_le(bytes, pe_offset + 6) as usize;
    let opt_header_size = read_u16_le(bytes, pe_offset + 20) as usize;
    let opt_offset = pe_offset + 24;
    let magic = read_u16_le(bytes, opt_offset);

    let import_dir_offset = match magic {
        0x10B => opt_offset + 104, // PE32
        0x20B => opt_offset + 120, // PE32+
        other => panic!("Unsupported PE optional header magic: 0x{other:X}"),
    };

    let import_rva = read_u32_le(bytes, import_dir_offset);
    if import_rva == 0 {
        return Vec::new();
    }

    let sec_table_offset = opt_offset + opt_header_size;
    let rva_to_offset = |rva: u32| -> Option<usize> {
        for i in 0..num_sections {
            let s = sec_table_offset + i * 40;
            let vsize = read_u32_le(bytes, s + 8);
            let va = read_u32_le(bytes, s + 12);
            let raw_size = read_u32_le(bytes, s + 16);
            let raw_ptr = read_u32_le(bytes, s + 20);
            let span = vsize.max(raw_size);
            if rva >= va && rva < va.saturating_add(span) {
                return Some((raw_ptr + (rva - va)) as usize);
            }
        }
        None
    };

    let mut imp_off = rva_to_offset(import_rva).expect("Failed to map Import Directory RVA");
    let mut dlls = Vec::new();

    while imp_off + 20 <= bytes.len() {
        let name_rva = read_u32_le(bytes, imp_off + 12);
        if name_rva == 0 {
            break;
        }
        let name_off = rva_to_offset(name_rva).expect("Failed to map imported DLL name RVA");
        let end = bytes[name_off..]
            .iter()
            .position(|&b| b == 0)
            .map(|pos| name_off + pos)
            .expect("Unterminated DLL name in PE import table");
        let dll_name = String::from_utf8_lossy(&bytes[name_off..end]).to_ascii_lowercase();
        dlls.push(dll_name);
        imp_off += 20;
    }

    dlls
}

#[test]
fn test_windows_binary_has_no_dynamic_vc_runtime_or_external_dlls() {
    let bin_path = env!("CARGO_BIN_EXE_martini");
    let bytes = std::fs::read(bin_path)
        .unwrap_or_else(|e| panic!("Failed to read martini binary at {bin_path}: {e}"));
    let imported_dlls = parse_pe_imported_dlls(&bytes);

    assert!(
        !imported_dlls.is_empty(),
        "Expected non-empty PE import table"
    );
    assert!(
        imported_dlls.iter().any(|d| d == "kernel32.dll"),
        "Expected kernel32.dll in PE import table, found: {imported_dlls:?}"
    );

    const FORBIDDEN_PREFIXES: &[&str] = &[
        "vcruntime",
        "msvcp",
        "vcomp",
        "concrt",
        "ucrtbase",
        "api-ms-win-crt-",
        "mfc",
        "pdfium",
        "cudart",
        "cublas",
        "curand",
        "cudnn",
    ];

    let unexpected: Vec<&String> = imported_dlls
        .iter()
        .filter(|dll| {
            FORBIDDEN_PREFIXES
                .iter()
                .any(|prefix| dll.starts_with(prefix))
        })
        .collect();

    assert!(
        unexpected.is_empty(),
        "martini.exe must be statically linked to the CRT (+crt-static) with no dynamic VC++/CUDA/PDFium DLL imports; found: {unexpected:?} (all imports: {imported_dlls:?})"
    );
}

#[test]
fn test_windows_binary_winget_startup_exit_codes() {
    let bin_path = env!("CARGO_BIN_EXE_martini");

    for args in [&[][..], &["--help"][..], &["--version"][..]] {
        let output = Command::new(bin_path)
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("Failed to execute {bin_path} with {args:?}: {e}"));
        assert_eq!(
            output.status.code(),
            Some(0),
            "martini.exe with args {args:?} exited with {:?}; stderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
