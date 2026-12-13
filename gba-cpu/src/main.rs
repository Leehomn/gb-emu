use gba_cpu::{Bus, Cpu, Fault, RAM_START};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_maps_all_keys_and_ignores_comments() {
        let names = ["a", "B", "Select", "START", "Right", "Left", "Up", "Down", "r", "L"];
        let mut text = String::from("  # comment\r\n\n");
        for (frame, name) in names.iter().enumerate() {
            text.push_str(&format!(" {frame}: {name} :PRESS # note\r\n"));
        }
        let events = parse_script(&text).unwrap();
        assert_eq!(events.len(), 10);
        for (frame, event) in events.iter().enumerate() {
            assert_eq!((event.frame, event.mask), (frame, 1 << frame));
        }
    }

    #[test]
    fn presses_persist_and_same_frame_changes_follow_file_order() {
        let events = parse_script("4:A:RELEASE\n0:A:PRESS\n2:B:PRESS\n2:B:RELEASE\n2:L:PRESS").unwrap();
        let mut pressed = 0;
        let states: Vec<_> = events.iter().map(|event| {
            event.apply(&mut pressed);
            (event.frame, pressed)
        }).collect();
        assert_eq!(states, [(0, 1), (2, 3), (2, 1), (2, 513), (4, 512)]);
    }

    #[test]
    fn screenshot_options_preserve_script_and_reject_ambiguous_paths() {
        let args = ["--scanout", "屏幕.ppm", "--script", "输入.txt"].map(String::from);
        assert_eq!(frame_options(&args, "预览.ppm"), Ok((Some("输入.txt"), Some("屏幕.ppm"), false)));
        assert_eq!(frame_options(&[], "预览.ppm"), Ok((None, None, false)));
        assert!(frame_options(&args, "屏幕.ppm").is_err());
        assert!(frame_options(&args[..1], "预览.ppm").is_err());
        assert!(frame_options(&["--scanout", "a", "--scanout", "b"].map(String::from), "c").is_err());
    }

    #[test]
    fn handoff_is_opt_in_and_works_with_scanout() {
        let args = ["--compat-handoff", "--scanout", "逐行.ppm"].map(String::from);
        assert_eq!(frame_options(&args, "预览.ppm"), Ok((None, Some("逐行.ppm"), true)));
        let repeated = ["--compat-handoff", "--compat-handoff"].map(String::from);
        assert!(frame_options(&repeated, "预览.ppm").is_err());
    }

    #[test]
    fn malformed_script_reports_original_line() {
        for bad in ["-1:A:PRESS", "1:A", "1:X:PRESS", "1:A:TAP", "1:A:PRESS:"] {
            let error = parse_script(&format!("# comment\n\n{bad}")).unwrap_err();
            assert!(error.contains("第 3 行") && error.contains(bad), "{error}");
        }
    }
}

fn demo() -> Result<(), Fault> {
    let program = [
        (0xE5930000, "LDR r0, [r3]"),
        (0xE5931004, "LDR r1, [r3, #4]"),
        (0xE0802001, "ADD r2, r0, r1"),
        (0xE5832008, "STR r2, [r3, #8]"),
    ];
    let mut bus = Bus::new(&program.map(|(word, _)| word));
    bus.write_word(RAM_START, 7)?;
    bus.write_word(RAM_START + 4, 5)?;
    let mut cpu = Cpu::new();
    cpu.regs[3] = RAM_START;

    println!("r3 = {RAM_START:#010X}，内存里先放入 7 和 5。");
    for (_, name) in program {
        let pc = cpu.pc();
        let word = bus.read_word(pc)?;
        cpu.step(&mut bus)?;
        println!(
            "PC {pc:#010X} → {:#010X} | {word:08X} {name:<19} | r0={} r1={} r2={}",
            cpu.pc(), cpu.regs[0], cpu.regs[1], cpu.regs[2]
        );
    }

    let address = RAM_START + 8;
    println!("内存 [{address:#010X}] = {}", bus.read_word(address)?);
    Ok(())
}

fn run_rom(path: &str, budget: usize, output: &str) -> Result<(), String> {
    use gba_cpu::{HEIGHT, WIDTH};
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut rom = Vec::new();
    use std::io::Read;
    file.take(32 * 1024 * 1024 + 1).read_to_end(&mut rom).map_err(|e| e.to_string())?;
    let mut bus = Bus::from_rom(rom).map_err(|e| format!("{e:?}"))?;
    let mut cpu = Cpu::skip_bios(&mut bus);
    for _ in 0..budget {
        cpu.step(&mut bus).map_err(|e| format!("PC {:#010X}: {e:?}", cpu.pc()))?;
    }
    let mut ppm = format!("P6\n{WIDTH} {HEIGHT}\n255\n").into_bytes();
    ppm.extend(bus.mode3_rgb());
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true)
        .open(output).map_err(|e| format!("{output}: {e}"))?;
    use std::io::Write;
    file.write_all(&ppm).map_err(|e| e.to_string())?;
    println!("执行 {budget} 条指令，画面已写到 {output}。");
    Ok(())
}

const USAGE: &str = "用法：\n  gba-cpu\n  gba-cpu --rom <文件.gba> <指令数> <输出.ppm>\n  gba-cpu --frames <文件.gba> <帧数> <输出.ppm> [--script <脚本文件>] [--scanout <逐行截图.ppm>] [--compat-handoff]";

#[derive(Debug)]
struct KeyEvent {
    frame: usize,
    mask: u16,
    press: bool,
}

impl KeyEvent {
    fn apply(&self, pressed: &mut u16) {
        if self.press { *pressed |= self.mask; } else { *pressed &= !self.mask; }
    }
}

fn parse_script(text: &str) -> Result<Vec<KeyEvent>, String> {
    let keys = ["A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L"];
    let mut events = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap().trim();
        if line.is_empty() { continue; }
        let error = |reason: &str| format!("第 {} 行：{reason}：{line}", index + 1);
        let mut fields = line.split(':').map(str::trim);
        let (Some(frame), Some(key), Some(action), None) =
            (fields.next(), fields.next(), fields.next(), fields.next()) else {
                return Err(error("需要 帧号:按键:PRESS 或 帧号:按键:RELEASE"));
            };
        let frame = frame.parse().map_err(|_| error("帧号必须是非负整数"))?;
        let bit = keys.iter().position(|name| key.eq_ignore_ascii_case(name))
            .ok_or_else(|| error("未知按键"))?;
        let press = match action {
            "PRESS" => true,
            "RELEASE" => false,
            _ => return Err(error("动作必须是 PRESS 或 RELEASE")),
        };
        events.push(KeyEvent { frame, mask: 1 << bit, press });
    }
    events.sort_by_key(|event| event.frame);
    Ok(events)
}

fn frame_options<'a>(args: &'a [String], output: &str) -> Result<(Option<&'a str>, Option<&'a str>, bool), String> {
    let (mut script, mut scanout, mut compat) = (None, None, false);
    let mut args = args.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        match flag {
            "--compat-handoff" if !compat => compat = true,
            "--script" if script.is_none() => script = Some(args.next().ok_or(USAGE)?),
            "--scanout" if scanout.is_none() => {
                scanout = Some(args.next().filter(|&path| path != output).ok_or(USAGE)?);
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok((script, scanout, compat))
}

fn write_ppm(output: &str, rgb: &[u8]) -> Result<(), String> {
    use gba_cpu::{HEIGHT, WIDTH};
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(output)
        .map_err(|error| format!("{output}: {error}"))?;
    write!(file, "P6\n{WIDTH} {HEIGHT}\n255\n").and_then(|_| file.write_all(rgb))
        .map_err(|error| format!("{output}: {error}"))
}

fn run_frames(path: &str, frames: usize, output: &str, events: Vec<KeyEvent>, scanout: Option<&str>, compat: bool) -> Result<(), String> {
    use std::io::Read;
    let mut rom = Vec::new();
    std::fs::File::open(path).and_then(|file| file.take(32 * 1024 * 1024 + 1).read_to_end(&mut rom))
        .map_err(|error| format!("{path}: {error}"))?;
    if compat {
        if let Some(name) = gba_cpu::apply_handoff_patch(&mut rom) {
            println!("已应用开场兼容补丁 {name}");
        }
    }
    let mut bus = Bus::from_rom(rom).map_err(|error| format!("{error:?}"))?;
    let mut cpu = Cpu::skip_bios(&mut bus);
    let mut events = events.into_iter().peekable();
    let mut pressed = 0;
    for frame in 0..frames {
        while let Some(event) = events.next_if(|event| event.frame == frame) {
            event.apply(&mut pressed);
            bus.set_keys(pressed);
        }
        cpu.run_frame(&mut bus).map_err(|error| format!("帧 {frame}，PC {:#010X}: {error:?}", cpu.pc()))?;
    }
    write_ppm(output, &bus.mode3_rgb())?;
    if let Some(path) = scanout {
        write_ppm(path, bus.scanout_rgb())?;
    }
    println!("执行 {frames} 帧，画面已写到 {output}。");
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [] => demo().map_err(|e| format!("{e:?}")),
        [flag, path, budget, output] if flag == "--rom" => {
            budget.parse::<usize>()
                .map_err(|_| "指令数必须是非负整数。".to_owned())
                .and_then(|budget| run_rom(path, budget, output))
        }
        [flag, path, frames, output, tail @ ..] if flag == "--frames" => {
            let parsed: Result<_, String> = (|| {
                let frames = frames.parse().map_err(|_| format!("帧数必须是非负整数。\n{USAGE}"))?;
                let (script, scanout, compat) = frame_options(tail, output)?;
                let events = match script {
                    None => Vec::new(),
                    Some(script) => {
                        let text = std::fs::read_to_string(script).map_err(|error| format!("{script}: {error}"))?;
                        parse_script(&text).map_err(|error| format!("{script}: {error}"))?
                    }
                };
                Ok((frames, events, scanout, compat))
            })();
            match parsed {
                Ok((frames, events, scanout, compat)) => run_frames(path, frames, output, events, scanout, compat),
                Err(error) => { eprintln!("{error}"); return 2.into(); }
            }
        }
        _ => { eprintln!("{USAGE}"); return 2.into(); }
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
