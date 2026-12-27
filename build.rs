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

/// Appends one standard Win32 `.res` resource entry (numeric type & numeric ID).
fn push_res_entry(buf: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    let header_size: u32 = 32; // fixed size when both type and name are numeric ordinals (0xFFFF, id)
    push_u32(buf, data.len() as u32);
    push_u32(buf, header_size);
    push_u16(buf, 0xFFFF);
    push_u16(buf, res_type);
    push_u16(buf, 0xFFFF);
    push_u16(buf, res_id);
    push_u32(buf, 0); // DataVersion
    push_u16(buf, 0x1030); // MemoryFlags (MOVEABLE | PURE | DISCARDABLE)
    push_u16(buf, 0x0409); // LanguageId (en-US)
    push_u32(buf, 0); // Version
    push_u32(buf, 0); // Characteristics
    buf.extend_from_slice(data);
    pad4(buf);
}

fn build_icon_res(ico: &[u8]) -> Option<Vec<u8>> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }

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

    // RT_GROUP_ICON payload (GRPICONDIR + GRPICONDIRENTRY[])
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
            return None;
        }
        let icon_id = (i + 1) as u16;
        // RT_ICON = 3
        push_res_entry(&mut res, 3, icon_id, &ico[offset..offset + bytes_in_res]);
        // GRPICONDIRENTRY: first 12 bytes from ICONDIRENTRY + 2-byte nId
        group.extend_from_slice(&ico[base..base + 12]);
        push_u16(&mut group, icon_id);
    }

    // RT_GROUP_ICON = 14, resource ID = 1 (default exe icon!)
    push_res_entry(&mut res, 14, 1, &group);
    Some(res)
}

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let manifest = manifest_dir.join("app.manifest");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());

    let ico_path = manifest_dir.join("assets").join("app.ico");
    println!("cargo:rerun-if-changed=assets/app.ico");
    if let Ok(ico) = fs::read(&ico_path) {
        if let Some(res) = build_icon_res(&ico) {
            let out_res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("app_icon.res");
            if fs::write(&out_res, res).is_ok() {
                println!("cargo:rustc-link-arg={}", out_res.display());
            }
        }
    }
}
