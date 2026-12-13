#[path = "play_rom/audio.rs"]
mod audio;

use gba_cpu::{Bus, Cpu, HEIGHT, WIDTH};
use minifb::{Key, Scale, Window, WindowOptions};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

fn main() -> Result<(), String> {
    let mut paths = std::env::args_os().skip(1);
    const USAGE: &str = "用法：play_rom [--rtc] [--compat-handoff] [--rom] <游戏.gba> [BIOS.bin]";
    let mut first = paths.next().ok_or(USAGE)?;
    let (mut rtc_enabled, mut compat) = (false, false);
    while first == "--rtc" || first == "--compat-handoff" {
        if first == "--rtc" { rtc_enabled = true; } else { compat = true; }
        first = paths.next().ok_or(USAGE)?;
    }
    let path = PathBuf::from(if first == "--rom" { paths.next().ok_or(USAGE)? } else { first });
    let bios = paths.next();
    if paths.next().is_some() { return Err(USAGE.into()); }
    let mut rom = Vec::new();
    File::open(&path).map_err(|e| e.to_string())?
        .take(32 * 1024 * 1024 + 1).read_to_end(&mut rom).map_err(|e| e.to_string())?;
    if compat {
        if let Some(name) = gba_cpu::apply_handoff_patch(&mut rom) {
            eprintln!("已应用开场兼容补丁 {name}");
        }
    }
    let mut bus = Bus::from_rom(rom).map_err(|e| format!("{e:?}"))?;
    let save = save_path(&path);
    let initial_save = load_save(&mut bus, &save)?;
    let rtc_path = save.with_extension("rtc");
    if rtc_enabled {
        let now = unix_seconds()?;
        bus.enable_rtc(now);
        match File::open(&rtc_path) {
            Ok(file) => {
                let mut data = Vec::new();
                file.take(20).read_to_end(&mut data).map_err(|error| error.to_string())?;
                bus.restore_rtc(&data).map_err(|_| format!("无效的 RTC 存档：{}", rtc_path.display()))?;
                bus.tick_to(now);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let mut cpu = if let Some(path) = bios {
        let mut bytes = Vec::new();
        File::open(path).map_err(|e| e.to_string())?
            .take(0x4001).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        bus.load_bios(bytes).map_err(|e| format!("BIOS 加载失败：{e:?}"))?;
        Cpu::from_reset()
    } else {
        Cpu::skip_bios(&mut bus)
    };
    let mut window = Window::new("GBA 原型 | Esc 退出", WIDTH, HEIGHT,
        WindowOptions { scale: Scale::X2, ..WindowOptions::default() }).map_err(|e| e.to_string())?;
    window.set_target_fps(60);
    let audio = audio::Output::open().map_err(|e| eprintln!("音频不可用，继续静音运行：{e}")).ok();
    let buttons = [Key::Z, Key::X, Key::RightShift, Key::Enter, Key::Right, Key::Left,
        Key::Up, Key::Down, Key::S, Key::A];
    let mut pixels = vec![0; WIDTH * HEIGHT];
    let play_result = loop {
        if !window.is_open() || window.is_key_down(Key::Escape) { break Ok(()); }
        let keys = buttons.iter().enumerate().fold(0, |mask, (i, &key)| {
            mask | if window.is_key_down(key) { 1 << i } else { 0 }
        });
        bus.set_keys(keys);
        if rtc_enabled {
            match unix_seconds() { Ok(now) => bus.tick_to(now), Err(error) => break Err(error) }
        }
        if let Err(error) = cpu.run_frame(&mut bus) {
            break Err(format!("PC {:#010X}: {error:?}", cpu.pc()));
        }
        let samples = bus.take_audio_samples();
        if let Some(output) = &audio {
            output.push(&samples);
        }
        for (out, rgb) in pixels.iter_mut().zip(bus.scanout_rgb().chunks_exact(3)) {
            *out = u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2]);
        }
        if let Err(error) = window.update_with_buffer(&pixels, WIDTH, HEIGHT) {
            break Err(error.to_string());
        }
    };
    let saved = store_save(&bus, &save, &initial_save).and_then(|()| match bus.rtc_save() {
        Some(data) => store_bytes(&rtc_path, &data),
        None => Ok(()),
    });
    match (play_result, saved) {
        (Err(play_error), Err(save_error)) => Err(format!("{play_error}\n{save_error}")),
        (result, Ok(())) => result,
        (Ok(()), Err(save_error)) => Err(save_error),
    }
}

fn save_path(rom: &Path) -> PathBuf {
    let mut path = rom.as_os_str().to_os_string();
    path.push(".sav");
    path.into()
}

fn unix_seconds() -> Result<u64, String> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs()).map_err(|error| error.to_string())
}

fn load_save(bus: &mut Bus, path: &Path) -> Result<Vec<u8>, String> {
    match File::open(path) {
        Ok(file) => {
            let mut data = Vec::new();
            file.take(128 * 1024 + 1).read_to_end(&mut data)
                .map_err(|error| format!("读取存档 {} 失败：{error}", path.display()))?;
            bus.restore_save(&data)
                .map_err(|_| format!("存档 {} 的容量与卡带不匹配", path.display()))?;
            Ok(data)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(bus.save_data().to_vec()),
        Err(error) => Err(format!("打开存档 {} 失败：{error}", path.display())),
    }
}

fn store_save(bus: &Bus, path: &Path, initial: &[u8]) -> Result<(), String> {
    let data = bus.save_data();
    if data == initial { return Ok(()); }
    store_bytes(path, data)
}

fn store_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    let error_message = |error| format!("保存存档 {} 失败：{error}", path.display());
    let mut attempt = 0u64;
    let (pending, mut file) = loop {
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".tmp-{}", std::process::id()));
        if attempt != 0 { name.push(format!("-{attempt}")); }
        let pending = PathBuf::from(name);
        match OpenOptions::new().write(true).create_new(true).open(&pending) {
            Ok(file) => break (pending, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(error) => return Err(error_message(error)),
        }
    };
    let result = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    match result.and_then(|()| fs::rename(&pending, path)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&pending);
            Err(error_message(error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_directory(test: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join(format!(
            "gba-save-{test}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        directory
    }

    #[test]
    fn desktop_can_reopen_and_replace_a_save_file() {
        let directory = save_directory("replace");
        let path = save_path(&directory.join("卡带.gba"));
        let mut untagged = Bus::new(&[]);
        let initial = load_save(&mut untagged, &path).unwrap();
        untagged.write_byte(0x0E00_0001, 0x76).unwrap();
        store_save(&untagged, &path, &initial).unwrap();
        assert!(!path.exists());

        let mut bus = Bus::from_rom(b"SRAM_V113".to_vec()).unwrap();
        let initial = load_save(&mut bus, &path).unwrap();
        store_save(&bus, &path, &initial).unwrap();
        assert!(!path.exists());
        bus.write_byte(0x0E00_0001, 0x76).unwrap();
        store_save(&bus, &path, &initial).unwrap();

        let mut reopened = Bus::from_rom(b"SRAM_V113".to_vec()).unwrap();
        let previous = load_save(&mut reopened, &path).unwrap();
        assert_eq!(reopened.read_byte(0x0E00_0001), Ok(0x76));
        reopened.write_byte(0x0E00_0001, 0x21).unwrap();
        store_save(&reopened, &path, &previous).unwrap();
        assert_eq!(std::fs::read(&path).unwrap()[1], 0x21);

        std::fs::write(&path, [0xAB; 16]).unwrap();
        let before = reopened.save_data().to_vec();
        let error = load_save(&mut reopened, &path).unwrap_err();
        assert!(error.contains(&*path.to_string_lossy()));
        assert!(error.contains("容量与卡带不匹配"));
        assert_eq!(reopened.save_data(), before);
        assert_eq!(std::fs::read(&path).unwrap(), [0xAB; 16]);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn stale_pending_file_survives_and_does_not_block_save() {
        let directory = save_directory("collision");
        let path = directory.join("game.sav");
        let stale = directory.join(format!("game.sav.tmp-{}", std::process::id()));
        fs::write(&stale, b"previous attempt").unwrap();
        let mut bus = Bus::from_rom(b"SRAM_V113".to_vec()).unwrap();
        let initial = load_save(&mut bus, &path).unwrap();
        bus.write_byte(0x0E00_0001, 0x76).unwrap();
        store_save(&bus, &path, &initial).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bus.save_data());
        assert_eq!(fs::read(&stale).unwrap(), b"previous attempt");
        fs::remove_file(path).unwrap();
        fs::remove_file(stale).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn failed_rename_removes_pending_file() {
        let directory = save_directory("rename-error");
        let path = directory.join("game.sav");
        let mut bus = Bus::from_rom(b"SRAM_V113".to_vec()).unwrap();
        let initial = load_save(&mut bus, &path).unwrap();
        bus.write_byte(0x0E00_0001, 0x76).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(store_save(&bus, &path, &initial).is_err());
        fs::remove_dir(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn restoring_initial_bytes_skips_creation_and_preserves_external_edits() {
        let directory = save_directory("unchanged");
        let path = directory.join("game.sav");
        let mut bus = Bus::from_rom(b"SRAM_V113".to_vec()).unwrap();
        let initial = load_save(&mut bus, &path).unwrap();
        bus.write_byte(0x0E00_0001, !initial[1]).unwrap();
        bus.write_byte(0x0E00_0001, initial[1]).unwrap();
        store_save(&bus, &path, &initial).unwrap();
        assert!(!path.exists());

        fs::write(&path, &initial).unwrap();
        let loaded = load_save(&mut bus, &path).unwrap();
        let mut external = loaded.clone();
        external[0] ^= 1;
        fs::write(&path, &external).unwrap();
        store_save(&bus, &path, &loaded).unwrap();
        assert_eq!(fs::read(&path).unwrap(), external);
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
