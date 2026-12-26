use std::fmt::Write as _;

fn main() {
    // Embeds the logo as the .exe icon (what Explorer and the taskbar show).
    println!("cargo:rerun-if-changed=logo/kit/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("logo/kit/app.ico");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=could not embed the app icon: {error}");
        }
    }
    discord_id();
}

/// The built-in Discord application ID comes from the environment or from a
/// git-ignored file, never from the source, and is written masked.
fn discord_id() {
    println!("cargo:rerun-if-env-changed=PUIRKLE_DISCORD_ID");
    println!("cargo:rerun-if-changed=discord_id.txt");
    let id = std::env::var("PUIRKLE_DISCORD_ID")
        .ok()
        .or_else(|| std::fs::read_to_string("discord_id.txt").ok())
        .unwrap_or_default()
        .trim()
        .to_string();
    let id = if id.chars().all(|c| c.is_ascii_digit()) { id } else { String::new() };
    if id.is_empty() {
        println!("cargo:warning=no Discord application ID (PUIRKLE_DISCORD_ID or discord_id.txt): Discord needs one set in the settings file");
    }
    // A mask that differs per build, so the stored bytes are never the same.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mask: Vec<u8> = (0..8u64)
        .map(|i| (seed.rotate_left((i * 8) as u32) ^ (0xA5 + i * 29)) as u8 | 1)
        .collect();
    let masked: Vec<u8> = id.bytes().enumerate().map(|(i, b)| b ^ mask[i % mask.len()]).collect();
    let bytes = |v: &[u8]| v.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "0x{b:02x}, ");
        s
    });
    let code = format!(
        "pub const MASKED_ID: [u8; {}] = [{}];\npub const MASK: [u8; 8] = [{}];\n",
        masked.len(),
        bytes(&masked),
        bytes(&mask)
    );
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("discord_id.rs");
    std::fs::write(out, code).expect("write discord_id.rs");
}
