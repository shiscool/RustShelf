use std::{env, fs, path::PathBuf};

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}
fn push_wstr(buf: &mut Vec<u8>, s: &str) {
    for u in s.encode_utf16() {
        push_u16(buf, u);
    }
    push_u16(buf, 0);
}

/// Appends one standard Win32 `.res` resource entry (numeric type & numeric ID).
fn push_res_entry(buf: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    let header_size: u32 = 32;
    push_u32(buf, data.len() as u32);
    push_u32(buf, header_size);
    push_u16(buf, 0xFFFF);
    push_u16(buf, res_type);
    push_u16(buf, 0xFFFF);
    push_u16(buf, res_id);
    push_u32(buf, 0);
    push_u16(buf, 0x1030);
    push_u16(buf, 0x0409);
    push_u32(buf, 0);
    push_u32(buf, 0);
    buf.extend_from_slice(data);
    pad4(buf);
}

fn build_string_entry(key: &str, value: &str) -> Vec<u8> {
    let mut b = Vec::new();
    let val_words = (value.encode_utf16().count() + 1) as u16;
    push_u16(&mut b, 0); // wLength placeholder
    push_u16(&mut b, val_words); // wValueLength in UTF-16 words
    push_u16(&mut b, 1); // wType = text
    push_wstr(&mut b, key);
    pad4(&mut b);
    push_wstr(&mut b, value);
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn build_block(key: &str, w_type: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = Vec::new();
    push_u16(&mut b, 0); // wLength placeholder
    push_u16(&mut b, value.len() as u16);
    push_u16(&mut b, w_type);
    push_wstr(&mut b, key);
    pad4(&mut b);
    if !value.is_empty() {
        b.extend_from_slice(value);
        pad4(&mut b);
    }
    for (i, child) in children.iter().enumerate() {
        b.extend_from_slice(child);
        if i + 1 < children.len() {
            pad4(&mut b);
        }
    }
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn parse_ver(s: &str) -> (u16, u16, u16, u16) {
    let mut it = s.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    (
        it.next().unwrap_or(1),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// Builds a valid Win32 `VS_VERSION_INFO` binary blob so Windows Properties -> Details
/// displays the exact version number, product name, and description.
fn build_version_info(version_str: &str) -> Vec<u8> {
    let (maj, min, pat, rev) = parse_ver(version_str);
    let mut fixed = Vec::with_capacity(52);
    push_u32(&mut fixed, 0xFEEF_04BD); // dwSignature
    push_u32(&mut fixed, 0x0001_0000); // dwStrucVersion
    push_u32(&mut fixed, ((maj as u32) << 16) | (min as u32)); // dwFileVersionMS
    push_u32(&mut fixed, ((pat as u32) << 16) | (rev as u32)); // dwFileVersionLS
    push_u32(&mut fixed, ((maj as u32) << 16) | (min as u32)); // dwProductVersionMS
    push_u32(&mut fixed, ((pat as u32) << 16) | (rev as u32)); // dwProductVersionLS
    push_u32(&mut fixed, 0x0000_003F); // dwFileFlagsMask
    push_u32(&mut fixed, 0); // dwFileFlags
    push_u32(&mut fixed, 0x0004_0004); // VOS_NT_WINDOWS32
    push_u32(&mut fixed, 0x0000_0001); // VFT_APP
    push_u32(&mut fixed, 0); // dwFileSubtype
    push_u32(&mut fixed, 0); // dwFileDateMS
    push_u32(&mut fixed, 0); // dwFileDateLS

    let dotted4 = format!("{maj}.{min}.{pat}.{rev}");
    let strings = vec![
        build_string_entry("FileDescription", "RustShelf Desktop Organizer"),
        build_string_entry("FileVersion", &dotted4),
        build_string_entry("InternalName", "RustShelf"),
        build_string_entry("OriginalFilename", "RustShelf.exe"),
        build_string_entry("ProductName", "RustShelf"),
        build_string_entry("ProductVersion", version_str),
    ];
    let string_table = build_block("040904B0", 1, &[], &strings);
    let string_file_info = build_block("StringFileInfo", 1, &[], &[string_table]);

    let mut trans_val = Vec::new();
    push_u16(&mut trans_val, 0x0409); // en-US
    push_u16(&mut trans_val, 0x04B0); // Unicode
    let translation = build_block("Translation", 0, &trans_val, &[]);
    let var_file_info = build_block("VarFileInfo", 1, &[], &[translation]);

    build_block(
        "VS_VERSION_INFO",
        0,
        &fixed,
        &[string_file_info, var_file_info],
    )
}

fn append_icon_entries(res: &mut Vec<u8>, ico: &[u8]) {
    if ico.len() < 6 {
        return;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if count == 0 || ico.len() < 6 + count * 16 {
        return;
    }
    let mut group = Vec::new();
    push_u16(&mut group, 0);
    push_u16(&mut group, 1);
    push_u16(&mut group, count as u16);

    for i in 0..count {
        let base = 6 + i * 16;
        let bytes_in_res =
            u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
                as usize;
        let offset = u32::from_le_bytes([
            ico[base + 12],
            ico[base + 13],
            ico[base + 14],
            ico[base + 15],
        ]) as usize;
        if offset + bytes_in_res > ico.len() {
            return;
        }
        let icon_id = (i + 1) as u16;
        push_res_entry(res, 3, icon_id, &ico[offset..offset + bytes_in_res]);
        group.extend_from_slice(&ico[base..base + 12]);
        push_u16(&mut group, icon_id);
    }
    push_res_entry(res, 14, 1, &group);
}

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let manifest = manifest_dir.join("app.manifest");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());

    let mut res = Vec::new();
    // Standard 32-byte empty header required at the start of every 32-bit .res file
    push_u32(&mut res, 0);
    push_u32(&mut res, 32);
    push_u16(&mut res, 0xFFFF);
    push_u16(&mut res, 0);
    push_u16(&mut res, 0xFFFF);
    push_u16(&mut res, 0);
    push_u32(&mut res, 0);
    push_u16(&mut res, 0);
    push_u16(&mut res, 0);
    push_u32(&mut res, 0);
    push_u32(&mut res, 0);

    let ico_path = manifest_dir.join("assets").join("app.ico");
    println!("cargo:rerun-if-changed=assets/app.ico");
    if let Ok(ico) = fs::read(&ico_path) {
        append_icon_entries(&mut res, &ico);
    }

    let ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.0".into());
    let ver_blob = build_version_info(&ver);
    // RT_VERSION = 16, resource ID = 1
    push_res_entry(&mut res, 16, 1, &ver_blob);

    let out_res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("rustshelf_app.res");
    if fs::write(&out_res, res).is_ok() {
        println!("cargo:rustc-link-arg={}", out_res.display());
    }
}
