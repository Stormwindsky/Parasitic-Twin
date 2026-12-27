// SPDX-License-Identifier: MIT-0 OR 0BSD
//! HOME menu assets and the devkitPro / makerom build.
use std::{fs, path::{Path, PathBuf}, process::Command};
use tiny_skia as sk;

const ICON: &[u8] = include_bytes!("../assets/icon.png");
const VOICE: &[u8] = include_bytes!("../assets/i_see_you.wav");
const FILES: &[(&str, &str)] = &[
    ("main.c", include_str!("../engine/main.c")),
    ("core.c", include_str!("../engine/core.c")),
    ("core.h", include_str!("../engine/core.h")),
    ("app.rsf", include_str!("../engine/app.rsf")),
];

fn image(w: u32, h: u32) -> Result<Vec<u8>, String> {
    let src = sk::Pixmap::decode_png(ICON).map_err(|e| e.to_string())?;
    let mut pm = sk::Pixmap::new(w, h).ok_or("pixmap")?;
    pm.fill(sk::Color::BLACK);
    let s = (w as f32 / src.width() as f32).min(h as f32 / src.height() as f32);
    let t = sk::Transform::from_row(s, 0.0, 0.0, s, (w as f32 - src.width() as f32 * s) / 2.0, (h as f32 - src.height() as f32 * s) / 2.0);
    let paint = sk::PixmapPaint { quality: sk::FilterQuality::Bicubic, ..Default::default() };
    pm.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
    pm.encode_png().map_err(|e| e.to_string())
}

/// HOME menu banner sounds are limited to 3 seconds: keep the loudest part (2.0 s to 4.9 s).
fn banner_wav() -> Vec<u8> {
    let rate = u32::from_le_bytes(VOICE[24..28].try_into().unwrap());
    let data = VOICE.windows(4).position(|w| w == b"data").unwrap() + 8;
    let all: Vec<i16> = VOICE[data..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    let start = (rate as usize * 2).min(all.len());
    let len = (rate as usize * 29 / 10).min(all.len() - start);
    let fade = rate as usize / 5;
    let mut o = Vec::new();
    o.extend_from_slice(b"RIFF");
    o.extend_from_slice(&(36 + len as u32 * 2).to_le_bytes());
    o.extend_from_slice(b"WAVEfmt ");
    for v in [16u32, 0x0001_0001, rate, rate * 2, 0x0010_0002] { o.extend_from_slice(&v.to_le_bytes()); }
    o.extend_from_slice(b"data");
    o.extend_from_slice(&(len as u32 * 2).to_le_bytes());
    for (i, &s) in all[start..start + len].iter().enumerate() {
        let g = (i.min(len - i) as f32 / fade as f32).min(1.0);
        o.extend_from_slice(&((s as f32 * g) as i16).to_le_bytes());
    }
    o
}

pub fn write_project(dir: &Path, game: &[u8]) -> Result<(), String> {
    let w = |p: &str, b: &[u8]| fs::write(dir.join(p), b).map_err(|e| format!("{p}: {e}"));
    fs::create_dir_all(dir.join("romfs")).map_err(|e| e.to_string())?;
    for (n, c) in FILES { w(n, c.as_bytes())?; }
    w("romfs/game.bin", game)?;
    w("icon.png", &image(48, 48)?)?;
    w("banner.png", &image(256, 128)?)?;
    w("banner.wav", &banner_wav())
}

fn devkitpro() -> Option<PathBuf> {
    std::env::var("DEVKITPRO").ok().into_iter()
        .chain(["C:/devkitPro".into(), "/opt/devkitpro".into()])
        .map(PathBuf::from)
        .find(|p| p.join("devkitARM").is_dir())
}

/// Looks in ./tools first, then in devkitPro, then in PATH.
fn tool(name: &str, dkp: &Path) -> PathBuf {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let cwd = std::env::current_dir().unwrap_or_default();
    [cwd.join("tools"), dkp.join("tools/bin"), dkp.join("devkitARM/bin")]
        .iter().map(|d| d.join(&exe)).find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(exe))
}

fn run(dir: &Path, prog: &Path, args: &[String], log: &dyn Fn(String)) -> Result<(), String> {
    let name = prog.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    log(format!("Running {name}..."));
    let out = Command::new(prog).args(args).current_dir(dir).output()
        .map_err(|e| format!("Could not start {name}: {e}. Is it installed (devkitPro) or placed in ./tools?"))?;
    if !out.status.success() {
        return Err(format!("{name} failed:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

pub fn build(dir: &Path, log: &dyn Fn(String)) -> Result<(), String> {
    let dkp = devkitpro().ok_or("devkitPro was not found. Install the '3ds-dev' group (see README), then run again.")?;
    let p = |s: &str| dkp.join(s).to_string_lossy().into_owned();
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut gcc = a(&["main.c", "core.c", "-o", "covetous.elf", "-O2", "-Wall", "-D__3DS__",
        "-march=armv6k", "-mtune=mpcore", "-mfloat-abi=hard", "-mtp=soft", "-specs=3dsx.specs"]);
    gcc.extend([format!("-I{}", p("libctru/include")), format!("-L{}", p("libctru/lib"))]);
    gcc.extend(a(&["-lcitro2d", "-lcitro3d", "-lctru", "-lm"]));
    run(dir, &tool("arm-none-eabi-gcc", &dkp), &gcc, log)?;
    let bt = crate::tools::fetch("bannertool", log)?;
    run(dir, &bt, &a(&["makebanner", "-i", "banner.png", "-a", "banner.wav", "-o", "banner.bnr"]), log)?;
    run(dir, &bt, &a(&["makesmdh", "-s", "Covetous (unofficial)", "-l", "Covetous by Austin Breed - unofficial 3DS port",
        "-p", "Stormwindsky (port)", "-i", "icon.png", "-o", "icon.smdh"]), log)?;
    let mr = crate::tools::fetch("makerom", log)?;
    for (fmt, out) in [("cia", "covetous.cia"), ("cci", "covetous.3ds")] {
        run(dir, &mr, &a(&["-f", fmt, "-o", out, "-target", "t", "-exefslogo", "-elf", "covetous.elf",
            "-rsf", "app.rsf", "-icon", "icon.smdh", "-banner", "banner.bnr"]), log)?;
    }
    Ok(())
}
