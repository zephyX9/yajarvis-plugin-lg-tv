#!/usr/bin/env python3
"""Собрать релизные jarvis-plugin-arm64.zip, jarvis-plugin-armv7.zip и SHA256SUMS.

Запуск:
    python3 scripts/pack.py
    python3 scripts/pack.py --arm64 <бинарник arm64> --armv7 <бинарник armv7> --out dist

По умолчанию бинарники берутся из target/ после кросс-сборки:
    target/aarch64-unknown-linux-musl/release/lg-tv
    target/armv7-unknown-linux-musleabihf/release/lg-tv

В каждый архив попадают: манифест plugin.json (со своим "arch"), бинарник
с именем из "main", README.md, NOTICE, LICENSE и LICENSE-aiowebostv.
Архивы детерминированные: одинаковые файлы дают одинаковый SHA256.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import struct
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ZIP_DATE = (1980, 1, 1, 0, 0, 0)
MAX_ZIP = 24 * 1024 * 1024
MAX_UNPACKED = 48 * 1024 * 1024
MAX_MANIFEST = 256 * 1024
ELF_CLASS = {"arm64": 2, "armv7": 1}
ELF_MACHINE = {"arm64": 183, "armv7": 40}
DEFAULT_BIN = {
    "arm64": "target/aarch64-unknown-linux-musl/release/lg-tv",
    "armv7": "target/armv7-unknown-linux-musleabihf/release/lg-tv",
}
EXTRA_FILES = ("README.md", "NOTICE", "LICENSE", "LICENSE-aiowebostv")


def fail(message: str) -> None:
    raise SystemExit(f"[FAIL] {message}")


def check_elf(raw: bytes, arch: str) -> None:
    if len(raw) < 20 or raw[:4] != b"\x7fELF":
        fail(f"бинарник для {arch} не ELF")
    if raw[4] != ELF_CLASS[arch] or raw[5] != 1:
        fail(f"бинарник для {arch}: неверный класс/порядок байт ELF (ожидается {'64' if arch == 'arm64' else '32'}-bit LSB)")
    machine = struct.unpack("<H", raw[18:20])[0]
    if machine != ELF_MACHINE[arch]:
        fail(f"бинарник для {arch}: e_machine={machine}, ожидается {ELF_MACHINE[arch]}")


def build_zip(files: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for rel in sorted(files):
            info = zipfile.ZipInfo(rel, date_time=ZIP_DATE)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            zf.writestr(info, files[rel], compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    return buf.getvalue()


def main() -> int:
    ap = argparse.ArgumentParser(description="Собрать архивы плагина Телевизор webOS для YaJarvis и SHA256SUMS")
    ap.add_argument("--arm64", type=Path, help="бинарник arm64 (по умолчанию из target/ после cargo zigbuild)")
    ap.add_argument("--armv7", type=Path, help="бинарник armv7 (по умолчанию из target/ после cargo zigbuild)")
    ap.add_argument("--out", type=Path, default=ROOT / "dist", help="папка для релизных файлов (по умолчанию dist/)")
    args = ap.parse_args()

    manifest_path = ROOT / "plugin.json"
    raw = manifest_path.read_bytes()
    if len(raw) > MAX_MANIFEST:
        fail(f"plugin.json больше 256 КБ ({len(raw)} байт)")
    try:
        manifest = json.loads(raw)
    except (json.JSONDecodeError, UnicodeDecodeError) as e:
        fail(f"plugin.json не JSON: {e}")
    if manifest.get("kind") != "rust":
        fail(f"pack.py собирает только Rust-плагины (kind=rust), а тут kind={manifest.get('kind')!r}")
    main_name = manifest.get("main")
    if not isinstance(main_name, str) or not main_name or "/" in main_name or "\\" in main_name:
        fail(f"некорректное имя main={main_name!r} в plugin.json")

    extra: dict[str, bytes] = {}
    for name in EXTRA_FILES:
        path = ROOT / name
        if path.is_file():
            extra[name] = path.read_bytes()

    built: list[tuple[str, bytes]] = []
    chosen = {"arm64": args.arm64, "armv7": args.armv7}
    for arch in ("arm64", "armv7"):
        bin_path = chosen[arch] or (ROOT / DEFAULT_BIN[arch])
        if not bin_path.is_file():
            fail(f"не найден бинарник для {arch}: {bin_path}")
        binary = bin_path.read_bytes()
        check_elf(binary, arch)

        arch_manifest = dict(manifest)
        arch_manifest["arch"] = arch
        mf_bytes = (json.dumps(arch_manifest, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
        if len(mf_bytes) > MAX_MANIFEST:
            fail(f"plugin.json для {arch} больше 256 КБ")

        files = dict(extra)
        files[main_name] = binary
        files["plugin.json"] = mf_bytes
        total = sum(len(d) for d in files.values())
        if total > MAX_UNPACKED:
            fail(f"распакованный пакет {arch} — {total} байт > 48 МБ")

        data = build_zip(files)
        if len(data) > MAX_ZIP:
            fail(f"архив {arch} — {len(data)} байт > 24 МБ")
        zip_name = f"jarvis-plugin-{arch}.zip"
        built.append((zip_name, data))
        print(f"[OK] {zip_name}: {len(data)} байт, {total} байт внутри ({', '.join(sorted(files))})")

    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    sums_lines: list[str] = []
    for zip_name, data in built:
        (out / zip_name).write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        sums_lines.append(f"{digest}  {zip_name}\n")
        print(f"     SHA256 {digest}  {zip_name}")
    (out / "SHA256SUMS").write_text("".join(sums_lines), encoding="utf-8")
    print(f"[OK] {out / 'SHA256SUMS'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
