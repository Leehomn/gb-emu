"""批量验证 GBA 固定帧截图，按失败原因汇总。"""
import argparse
import hashlib
import re
import subprocess
import tempfile
import time
import zipfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HEADER = b"P6\n240 160\n255\n"
SIZE = len(HEADER) + 240 * 160 * 3
FAULT = re.compile(r"\b(Unsupported|Unmapped|Unaligned|ReadOnly|RomTooLarge|StepLimit|InvalidSaveSize|InvalidRtcSave|InvalidBiosSize)\b")


def unpack(source, directory, cache):
    if source.suffix.lower() == ".gba":
        return source
    key = source.resolve()
    if key not in cache:
        with zipfile.ZipFile(source) as archive:
            members = [m for m in archive.infolist()
                       if not m.is_dir() and m.filename.lower().endswith(".gba")]
            if len(members) != 1:
                raise ValueError(f"需要唯一 .gba，找到 {len(members)} 个")
        rom = directory / f"{len(cache)}.gba"
        # 只接收解压数据，不使用归档中的成员名作为本地路径。
        with rom.open("wb") as output:
            result = subprocess.run([ROOT / "7zip/7z.exe", "e", "-so", "-r", "-ssc-",
                                     "-sccUTF-8", "--", key, "*.gba"],
                                    stdout=output, stderr=subprocess.PIPE)
        if result.returncode or rom.stat().st_size != members[0].file_size:
            raise ValueError("7z 解压失败 " + excerpt(result.stderr))
        cache[key] = rom
    return cache[key]


def excerpt(data):
    return (data or b"").decode("utf-8", "replace").strip()[-300:]


def probe(number, source, args, directory, cache):
    start = time.monotonic()
    tag = hashlib.sha256(str(source.resolve()).encode()).hexdigest()[:12]
    shot = args.out / f"{number:03}_{tag}.ppm"
    code, exists, size, colors = "未运行", False, 0, "—"
    group, note = "工具错误", ""
    try:
        shot.unlink(missing_ok=True)
        group = "解压失败"
        rom = unpack(source, directory, cache)
        group = "工具错误"
        cmd = [args.exe, "--frames", rom, str(args.frames), shot]
        if args.script:
            cmd.extend(["--script", args.script])
        try:
            result = subprocess.run(cmd, capture_output=True, timeout=args.timeout)
            code = result.returncode
            if code:
                note = excerpt(result.stderr)
                fault = FAULT.search(note)
                group = f"Fault::{fault[1]}" if fault else "其他非零退出"
        except subprocess.TimeoutExpired as err:
            code, group = "超时", "超时"
            note = f"超过 {args.timeout} 秒 {excerpt(err.stderr)}".strip()

        exists = shot.is_file()
        picture = "无截图"
        if exists:
            size = shot.stat().st_size
            picture = "截图大小错误"
            if size == SIZE:
                data = shot.read_bytes()
                picture = "P6 头错误"
                if data.startswith(HEADER):
                    rgb = iter(data[len(HEADER):])
                    palette = set(zip(rgb, rgb, rgb))
                    colors = len(palette)
                    picture = "成功"
                    if colors == 1:
                        color = palette.pop()
                        picture = {(0, 0, 0): "单色黑", (255, 255, 255): "单色白"}.get(color, "其他单色")
                        note = f"{note} RGB{color}".strip()
        if code == 0:
            group = picture
    except (OSError, ValueError, zipfile.BadZipFile) as err:
        note = str(err)[-300:]
    seconds = time.monotonic() - start
    ok = group == "成功"
    print(f"[{number}] {source.stem}　{group}　{seconds:.2f} 秒", flush=True)
    row = [number, source.stem, code, "是" if exists else "否", size, colors,
           "是" if ok else "否", f"{seconds:.2f}", " ".join(filter(None, [group, note]))]
    return group, "| " + " | ".join(str(v).replace("|", r"\|").replace("\r", " ").replace("\n", " ")
                                    for v in row) + " |"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roms", nargs="?", type=Path, default=Path(r"D:\gba-roms-459"))
    parser.add_argument("--frames", type=int, default=1000)
    parser.add_argument("--script", type=Path)
    parser.add_argument("--timeout", type=int, default=120, help="每款模拟器运行上限（秒）")
    parser.add_argument("--exe", type=Path, default=ROOT / "gba-cpu/target/release/gba-cpu.exe")
    parser.add_argument("--out", type=Path, default=ROOT / "target/gba-probe")
    parser.add_argument("--temp-dir", type=Path, default=ROOT / "target/gba-probe-roms",
                        help="临时目录的父目录，每次运行结束自动清理本次子目录")
    parser.add_argument("--limit", type=int)
    parser.add_argument("--only", default="", help="卡带文件名包含的关键字")
    args = parser.parse_args()
    args.exe = args.exe.resolve()
    if min(args.frames, args.timeout) < 1 or (args.limit is not None and args.limit < 1):
        parser.error("帧数、超时和数量须为正整数")
    if not args.exe.is_file() or (args.script and not args.script.is_file()):
        parser.error("找不到模拟器或按键脚本")
    paths = [args.roms] if args.roms.is_file() else args.roms.rglob("*")
    roms = sorted((p for p in paths if p.suffix.lower() in (".gba", ".zip") and p.is_file()
                   and args.only.casefold() in p.stem.casefold()), key=lambda p: p.as_posix().casefold())[:args.limit]
    if not roms:
        parser.error("找不到匹配的 ZIP 或 GBA")
    args.out.mkdir(parents=True, exist_ok=True)
    args.temp_dir.mkdir(parents=True, exist_ok=True)
    start = time.monotonic()
    rows, counts, cache = [], Counter(), {}
    with tempfile.TemporaryDirectory(dir=args.temp_dir) as directory:
        for number, source in enumerate(roms, 1):
            group, row = probe(number, source, args, Path(directory), cache)
            counts[group] += 1
            rows.append(row)
    total, passed = len(rows), counts["成功"]
    elapsed = time.monotonic() - start
    lines = ["# GBA 固定帧启动验收", "",
             f"{args.frames} 帧，脚本 {args.script or '无'}，每款超时 {args.timeout} 秒。",
             f"通过 {passed}/{total}（{passed/total:.1%}），失败 {total-passed}，总耗时 {elapsed:.2f} 秒。",
             "通过条件为退出码 0、115215 字节的有效 P6 截图且至少两种颜色。", "",
             "## 失败原因统计", "", "| 原因 | 数量 |", "|---|---:|"]
    lines.extend(f"| {g} | {n} |" for g, n in counts.most_common() if g != "成功")
    if passed == total:
        lines.append("| 无失败 | 0 |")
    lines.extend(["", "## 明细", "",
                  "| 序号 | 卡带名 | 退出码 | 有截图 | 字节 | 颜色数 | 成功 | 耗时（秒） | 备注 |",
                  "|---:|---|---|---|---:|---:|---|---:|---|", *rows])
    report = args.out / "summary.md"
    report.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{passed}/{total} 通过，报告已写入 {report}")


if __name__ == "__main__":
    main()
