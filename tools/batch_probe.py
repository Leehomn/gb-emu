"""批量运行 GB 固定帧验收，参数见 python tools/batch_probe.py --help。"""
import argparse
import subprocess
import time
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_ROMS = Path(r"D:\BaiduNetdiskDownload\GB-中文全集（59）")
GROUPS = {0: "ROM only", **dict.fromkeys((1, 2, 3), "MBC1"),
          **dict.fromkeys((5, 6), "MBC2"), **dict.fromkeys(range(15, 20), "MBC3"),
          **dict.fromkeys(range(25, 31), "MBC5")}
ROM_KIB = {**{i: 32 << i for i in range(9)}, 0x52: 1152, 0x53: 1280, 0x54: 1536}
RAM_KIB = {0: 0, 1: 2, 2: 8, 3: 32, 4: 128, 5: 64}


def capacity(code, sizes):
    return f"{sizes[code]} KiB" if code in sizes else f"未知 0x{code:02X}"


def probe(number, rom, args):
    name = rom.parent.name
    shot = args.out / f"{number:02}_{name}.ppm"
    group = kind = rom_size = ram_size = "未知"
    code, size, exists, note = "未运行", 0, False, ""
    start = time.monotonic()
    multicolor = False
    try:
        # 清除本条旧截图，防止上次的成功掩盖本次失败。
        shot.unlink(missing_ok=True)
        with rom.open("rb") as stream:
            header = stream.read(0x14A)
        if len(header) < 0x14A:
            raise ValueError("ROM 头不完整")
        cart, rs, ram = header[0x147:0x14A]
        group = GROUPS.get(cart, "其他")
        kind = f"{group} (0x{cart:02X})"
        rom_size = capacity(rs, ROM_KIB)
        ram_size = capacity(ram, RAM_KIB)
        if group == "MBC2":
            ram_size += "（另有片内 512×4 位）"
        cmd = [args.exe, rom, "--probe", str(args.frames), shot]
        if args.press_start:
            cmd.append("--press-start")
        if args.script is not None:
            cmd.extend(["--script", args.script])
        try:
            result = subprocess.run(cmd, capture_output=True, timeout=args.timeout)
            code = result.returncode
            if code:
                note = result.stderr.decode("utf-8", "replace").strip()[-300:]
        except subprocess.TimeoutExpired:
            code, note = "超时", f"超过 {args.timeout} 秒"
        exists = shot.is_file()
        if exists:
            size = shot.stat().st_size
            # save_ppm 的 P3 格式每行一个 RGB 像素，单色帧仍能超过大小阈值。
            with shot.open("rb") as stream:
                for _ in range(3):
                    stream.readline()
                first = stream.readline()
                multicolor = bool(first) and any(pixel != first for pixel in stream)
                if first and not multicolor:
                    note += " 单色帧 RGB " + first.decode("ascii").strip()
    except (OSError, ValueError) as err:
        note = str(err)
    ok = code == 0 and exists and size > 50000 and (args.script is None or multicolor)
    row = [number, name, kind, rom_size, ram_size, code, "是" if exists else "否",
           size, "是" if ok else "否", f"{time.monotonic() - start:.2f}", note.strip()]
    return group, ok, row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roms", nargs="?", type=Path, default=DEFAULT_ROMS)
    parser.add_argument("--frames", type=int, default=180)
    parser.add_argument("--script", type=Path, help="逐帧按键脚本，优先于 --press-start")
    parser.add_argument("--timeout", type=int, default=60, help="每盒卡带的最长运行秒数")
    parser.add_argument("--press-start", action="store_true", help="第 30 至 39 帧按住 Start")
    parser.add_argument("--exe", type=Path, default=ROOT / "target/release/gb-emu.exe")
    parser.add_argument("--out", type=Path, default=ROOT / "target/probe")
    args = parser.parse_args()
    if min(args.frames, args.timeout) < 1 or not args.exe.is_file():
        parser.error("帧数和超时须为正整数，且模拟器须已编译")
    roms = sorted(p for p in args.roms.rglob("*") if p.suffix.lower() in (".gb", ".gbc") and p.is_file())
    if not roms:
        parser.error("目录中找不到 GB/GBC 卡带")
    args.out.mkdir(parents=True, exist_ok=True)
    totals, passed = Counter(), Counter()
    rows = []
    for number, rom in enumerate(roms, 1):
        group, ok, row = probe(number, rom, args)
        totals[group] += 1
        passed[group] += ok
        rows.append("| " + " | ".join(str(v).replace("|", r"\|").replace("\n", " ") for v in row) + " |")
    count = sum(passed.values())
    start_mode = '开' if args.press_start and args.script is None else '关'
    script_note = f"脚本：{args.script}；仅接受非单色截图。" if args.script is not None else ""
    lines = ["# GB 卡带启动验收", "", f"{args.frames} 帧，自动 Start {start_mode}。{script_note}"
             f"退出码为 0 且本次截图超过 50000 字节计为成功。共 {count}/{len(roms)}（{count/len(roms):.1%}）。",
             "单色帧另行标记。该指标仅验证固定帧截图流程。", "",
             "| 分类 | 成功 | 总数 |", "|---|---:|---:|"]
    lines.extend(f"| {g} | {passed[g]} | {totals[g]} |" for g in sorted(totals))
    lines.extend(["", "| 序号 | 卡带名 | MBC 类型 | ROM | RAM | 退出码 | 有截图 | 字节 | 启动成功 | 秒 | 备注 |",
                  "|---:|---|---|---|---|---|---|---:|---|---:|---|", *rows])
    report = args.out / "summary.md"
    report.write_text("\n".join(lines) + "\n", encoding="utf-8", errors="backslashreplace")
    print(f"{count}/{len(roms)} 通过，报告已写入 {report}")


if __name__ == "__main__":
    main()
