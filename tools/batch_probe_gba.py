"""批量验证 GBA 固定帧截图，按失败原因汇总。"""
import argparse
import hashlib
import io
import zlib
import re
import subprocess
import tempfile
import time
import zipfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HEADER = b"P6\n240 160\n255\n"
SIZE = len(HEADER) + 240 * 160 * 3
FAULT = re.compile(r"\b(Unsupported|Unmapped|Unaligned|ReadOnly|RomTooLarge|StepLimit|InvalidSaveSize|InvalidRtcSave|InvalidBiosSize)\b")


FZERO_SIZE = 7_204_136
FZERO_SHA = "9e262d3c12b704b3dc2eaa7656de1458b4a4a272c2ee813f095486ac43bf9ce0"
FZERO_FIXED_SHA = "e0862c7d2863c22faf55f096ccbc9ef43bcb2fd634509311cb69e08934c90b03"


def recover_fzero(raw):
    """仅恢复已核对的 TGB 包，在内存中删除重复传输的 646 个数据块。"""
    if len(raw) != FZERO_SIZE or hashlib.sha256(raw).hexdigest() != FZERO_SHA:
        raise ValueError("归档指纹不匹配")
    # 第一处连续重复三块。后续每块的两段可能来自不同的先前位置。
    block = 1412
    fixed = bytearray(raw[:5_112_689])
    fixed.extend(raw[5_116_925:5_126_166])
    for start in range(5_126_166, len(raw), block):
        part = raw[start:start + block]
        if (len(part) == block and raw.find(part[:769], 5_000_000, start) >= 0
                and raw.find(part[769:], 5_000_000, start) >= 0):
            continue
        fixed.extend(part)
    if hashlib.sha256(fixed).hexdigest() != FZERO_FIXED_SHA:
        raise ValueError("还原后的 ZIP 校验失败")
    with zipfile.ZipFile(io.BytesIO(fixed)) as archive:
        member, = archive.infolist()
        data = archive.read(member)
    if len(data) != 16_777_216 or zlib.crc32(data) != 0xB366EE47:
        raise ValueError("还原后的 ROM 长度或 CRC32 校验失败")
    return data


def unpack(source, directory, cache):
    if source.suffix.lower() == ".gba":
        return source
    key = source.resolve()
    if key not in cache:
        rom = directory / f"{len(cache)}.gba"
        if source.stat().st_size == FZERO_SIZE:
            raw = source.read_bytes()
            if hashlib.sha256(raw).hexdigest() == FZERO_SHA:
                rom.write_bytes(recover_fzero(raw))
                cache[key] = rom
                return rom
        with zipfile.ZipFile(source) as archive:
            members = [m for m in archive.infolist()
                       if not m.is_dir() and m.file_size and m.filename.lower().endswith(".gba")]
            if len(members) != 1:
                raise ValueError(f"需要唯一非空 .gba，找到 {len(members)} 个")
        # 只接收解压数据，不使用归档中的成员名作为本地路径。
        with rom.open("wb") as output:
            result = subprocess.run([ROOT / "7zip/7z.exe", "e", "-so", "-r", "-ssc-",
                                     "-sccUTF-8", "--", key, "*.gba"],
                                    stdout=output, stderr=subprocess.PIPE)
        if result.returncode or rom.stat().st_size != members[0].file_size:
            raise ValueError("7z 解压失败 " + excerpt(result.stderr))
        if zlib.crc32(rom.read_bytes()) != members[0].CRC:
            raise ValueError("解压后 ROM 的 CRC32 不匹配")
        cache[key] = rom
    return cache[key]


def excerpt(data):
    return (data or b"").decode("utf-8", "replace").strip()[-300:]


def probe(number, source, args, directory, cache, suffix=""):
    start = time.monotonic()
    tag = hashlib.sha256(str(source.resolve()).encode()).hexdigest()[:12]
    shot = args.out / f"{number:03}_{tag}{suffix}.ppm"
    shots = [shot]
    if args.compare_scanout:
        shots.append(args.out / "scanout" / shot.name)
    code = "未运行"
    group, note = "工具错误", ""
    try:
        for path in shots:
            path.unlink(missing_ok=True)
        group = "解压失败"
        rom = unpack(source, directory, cache)
        group = "工具错误"
        cmd = [args.exe, "--frames", rom, str(args.frames), shot]
        if args.compat_handoff:
            cmd.append("--compat-handoff")
        if args.compare_scanout:
            cmd.extend(["--scanout", shots[1]])
        if args.script:
            cmd.extend(["--script", args.script])
        try:
            result = subprocess.run(cmd, capture_output=True, timeout=args.timeout)
            code = result.returncode
            if args.compat_handoff:
                note = next((line for line in excerpt(result.stdout).splitlines()
                             if line.startswith("已应用开场兼容补丁 ")), "")
            if code:
                note = " ".join(filter(None, [note, excerpt(result.stderr)]))
                fault = FAULT.search(note)
                group = f"Fault::{fault[1]}" if fault else "其他非零退出"
        except subprocess.TimeoutExpired as err:
            code, group = "超时", "超时"
            note = f"超过 {args.timeout} 秒 {excerpt(err.stderr)}".strip()

    except (OSError, ValueError, zipfile.BadZipFile, zlib.error) as err:
        note = str(err)[-300:]
    seconds = time.monotonic() - start
    results = [assess(path, number, source, code, group, note, seconds) for path in shots]
    print(f"[{number}] {source.stem}　{' / '.join(r[0] for r in results)}　{seconds:.2f} 秒", flush=True)
    return results


def assess(shot, number, source, code, group, note, seconds):
    exists, size, colors = False, 0, "—"
    try:
        exists = shot.is_file()
        if exists:
            size = shot.stat().st_size
        if code == 0:
            group = "截图大小错误" if exists else "无截图"
            if size == SIZE:
                data = shot.read_bytes()
                group = "P6 头错误"
                if data.startswith(HEADER):
                    rgb = iter(data[len(HEADER):])
                    palette = set(zip(rgb, rgb, rgb))
                    colors = len(palette)
                    group = "成功"
                    if colors == 1:
                        color = palette.pop()
                        group = {(0, 0, 0): "单色黑", (255, 255, 255): "单色白"}.get(color, "其他单色")
                        note = f"RGB{color} {note}".strip()
    except OSError as err:
        group, note = "工具错误", str(err)[-300:]
    row = [number, source.stem, code, "是" if exists else "否", size, colors,
           "是" if group == "成功" else "否", f"{seconds:.2f}", " ".join(filter(None, [group, note]))]
    return group, colors, "| " + " | ".join(str(v).replace("|", r"\|").replace("\r", " ").replace("\n", " ")
                                    for v in row) + " |"


MONO = {"单色黑", "单色白", "其他单色"}
RECHECK_FRAMES = (1010, 1200, 1800, 2400)


def review(number, source, args, directory):
    # 每个帧数只执行一次。任一截图为单色时，同时补采两种画面。
    cache = {}
    initial = probe(number, source, args, directory, cache)
    trials = {}
    if args.frames == 1000 and any(group in MONO for group, _, _ in initial):
        for frame in RECHECK_FRAMES:
            trial = argparse.Namespace(**vars(args))
            trial.frames = frame
            trials[frame] = probe(number, source, trial, directory, cache, f"_f{frame}")
    return [verdict(item, trials, index) for index, item in enumerate(initial)]


def verdict(item, trials, index):
    group, _, row = item
    if group not in MONO or not trials:
        return group, row, False
    results, details = [], []
    for frame, shots in trials.items():
        status, colors, _ = shots[index]
        results.append(status)
        details.append(f"{frame}帧 {colors}色" if status == "成功" else f"{frame}帧 {status}")
    recovered = (tuple(trials) == RECHECK_FRAMES and results[-1] == "成功"
                 and results.count("成功") >= 2
                 and all(r == "成功" or r in MONO for r in results))
    verdict = "恢复" if recovered else "未确认恢复"
    return group, row[:-1] + "，".join([verdict, *details]) + " |", recovered


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roms", nargs="?", type=Path, default=Path(r"D:\gba-roms-459"))
    parser.add_argument("--frames", type=int, default=1000)
    parser.add_argument("--script", type=Path)
    parser.add_argument("--compat-handoff", action="store_true",
                        help="为指定汉化镜像启用开场交接修正，结果独立写入 compat 目录")
    parser.add_argument("--compare-scanout", action="store_true", help="同时保存逐扫描线画面并独立统计")
    parser.add_argument("--timeout", type=int, default=120, help="每款模拟器运行上限（秒）")
    parser.add_argument("--exe", type=Path, default=ROOT / "gba-cpu/target/release/gba-cpu.exe")
    parser.add_argument("--out", type=Path, default=ROOT / "target/gba-probe")
    parser.add_argument("--temp-dir", type=Path, default=ROOT / "target/gba-probe-roms",
                        help="临时目录的父目录，每次运行结束自动清理本次子目录")
    parser.add_argument("--jobs", type=int, default=1, help="并行卡带数，默认 1")
    parser.add_argument("--limit", type=int)
    parser.add_argument("--only", default="", help="卡带文件名包含的关键字")
    args = parser.parse_args()
    args.exe = args.exe.resolve()
    if args.compat_handoff:
        args.out = args.out / "compat"
    if min(args.frames, args.timeout, args.jobs) < 1 or (args.limit is not None and args.limit < 1):
        parser.error("帧数、超时、并行数和数量须为正整数")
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
    def run(item):
        number, source = item
        with tempfile.TemporaryDirectory(dir=args.temp_dir) as directory:
            return review(number, source, args, Path(directory))

    if args.compare_scanout:
        (args.out / "scanout").mkdir(exist_ok=True)
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        results = list(pool.map(run, enumerate(roms, 1)))
    elapsed = time.monotonic() - start
    report(args, results, 0, args.out, elapsed, "即时预览")
    if args.compare_scanout:
        report(args, results, 1, args.out / "scanout", elapsed, "逐扫描线")


def report(args, results, index, directory, elapsed, title):
    groups, rows, restored = zip(*(result[index] for result in results))
    counts = Counter(groups)
    recovered = sum(restored)
    total, passed = len(rows), counts["成功"]
    lines = [f"# GBA 固定帧启动验收（{title}）", "",
             f"{args.frames} 帧，脚本 {args.script or '无'}，每款超时 {args.timeout} 秒。",
             f"通过 {passed}/{total}（{passed/total:.1%}），失败 {total-passed}，总耗时 {elapsed:.2f} 秒。",
             "通过条件为退出码 0、115215 字节的有效 P6 截图且至少两种颜色。", "",
             "## 失败原因统计", "", "| 原因 | 数量 |", "|---|---:|"]
    if args.frames == 1000:
        points = "、".join(map(str, RECHECK_FRAMES))
        lines[5:5] = [
            f"单色复核后恢复 {recovered} 款，合计 {passed+recovered}/{total}（{(passed+recovered)/total:.1%}）。",
            f"补采 {points} 帧，全部有效且至少两次多色（含末次）才算恢复。明细成功列仍按第 1000 帧统计。",
        ]
    if args.compat_handoff:
        hits = sum("已应用开场兼容补丁 " in row for row in rows)
        lines[1:1] = ["", f"兼容模式已开启，实际应用开场补丁 {hits} 款。此报告与默认模式独立统计。"]
    lines.extend(f"| {g} | {n} |" for g, n in counts.most_common() if g != "成功")
    if passed == total:
        lines.append("| 无失败 | 0 |")
    lines.extend(["", "## 明细", "",
                  "| 序号 | 卡带名 | 退出码 | 有截图 | 字节 | 颜色数 | 成功 | 耗时（秒） | 备注 |",
                  "|---:|---|---|---|---:|---:|---|---:|---|", *rows])
    report = directory / "summary.md"
    report.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{passed}/{total} 通过，报告已写入 {report}")


if __name__ == "__main__":
    main()
