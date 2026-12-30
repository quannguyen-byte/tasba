#!/usr/bin/env python3
"""Chuyển danh sách chủ đề tối từ themes.json của rustyfiles (MIT) sang file nhị phân gọn
để nhúng trực tiếp vào pilune-core (không tải mạng lúc chạy).

Cách dùng:
    python tools/build-theme-catalog.py <duong-dan-themes.json> [crates/core/src/theme-catalog.bin]

Định dạng nhị phân `PLK1`:
    - 4 byte ma thuật: b"PLK1"
    - 2 byte u16 little-endian: số mục
    - Lặp lại từng mục:
        * 3 byte RGB `deep` (nền dưới)
        * 3 byte RGB `top` (nền trên)
        * 3 byte RGB `accent` (màu nhấn)
        * 1 byte độ dài + UTF-8 `id`
        * 1 byte độ dài + UTF-8 `name`
        * 1 byte độ dài + UTF-8 `author`
"""

import json
import pathlib
import re
import struct
import sys

# 14 bộ có sẵn đã nằm riêng trong PRESETS; tránh lặp lại trong kho khi trùng màu.
PRESET_IDS = {
    "deep-tide",
    "glacier",
    "charcoal",
    "ink",
    "vampire",
    "fjord",
    "sage",
    "graphite",
    "onyx",
    "smoke",
    "espresso",
    "obsidian",
    "carbon",
    "storm",
}


def parse_hex(s: str):
    s = s.strip().lstrip("#")
    if len(s) != 6:
        return None
    try:
        v = int(s, 16)
    except ValueError:
        return None
    return ((v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF)


def luminance(rgb) -> float:
    def lin(c: int) -> float:
        x = c / 255.0
        return x / 12.92 if x <= 0.04045 else ((x + 0.055) / 1.055) ** 2.4

    return 0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])


def is_dark_bg(rgb) -> bool:
    # Độ tương phản chữ trắng #ffffff trên nền >= 4.5:1 (chuẩn WCAG AA).
    return (1.05 / (luminance(rgb) + 0.05)) >= 4.5


def clean_author(s: str) -> str:
    # Bỏ địa chỉ email hoặc ngoặc nhọn đính kèm tên tác giả.
    s = re.sub(r"<[^>]*@[^>]*>", "", s)
    s = re.sub(r"\S+@\S+\.\S+", "", s)
    return " ".join(s.split()).strip(" -–—,") or "community"


def clip_utf8(s: str, limit: int) -> bytes:
    raw = s.strip().encode("utf-8")
    if len(raw) <= limit:
        return raw
    out = b""
    for ch in s.strip():
        b = ch.encode("utf-8")
        if len(out) + len(b) > limit:
            break
        out += b
    return out


def main() -> int:
    if len(sys.argv) < 2:
        print("Thiếu đường dẫn themes.json", file=sys.stderr)
        return 2
    src = pathlib.Path(sys.argv[1])
    dst = pathlib.Path(sys.argv[2]) if len(sys.argv) >= 3 else pathlib.Path("crates/core/src/theme-catalog.bin")

    data = json.loads(src.read_text(encoding="utf-8"))
    themes = data.get("themes", [])

    seen_colors = set()
    seen_ids = set()
    rows = []
    authors = set()

    for t in themes:
        if t.get("appearance") != "dark":
            continue
        tid = (t.get("id") or "").strip()
        name = (t.get("name") or "").strip()
        author = clean_author(t.get("author") or t.get("by") or "community")
        cols = t.get("colors") or []
        if not tid or not name or len(cols) < 3:
            continue
        rgb = tuple(parse_hex(c) for c in cols[:3])
        if any(x is None for x in rgb):
            continue
        # Loại bỏ một số bộ bị gắn nhầm nhãn `dark` trong nguồn gốc nhưng thực tế là nền sáng (vd. Latte).
        if not is_dark_bg(rgb[0]) or not is_dark_bg(rgb[1]):
            continue
        # Bỏ bộ trùng màu (deep, top, accent).
        if rgb in seen_colors or tid in seen_ids:
            continue
        seen_colors.add(rgb)
        seen_ids.add(tid)
        if tid in PRESET_IDS:
            # Bộ có sẵn đã có ở lưới chính, nhưng vẫn ghi nhớ màu để khỏi trùng.
            continue
        id_b = clip_utf8(tid, 96)
        name_b = clip_utf8(name, 80)
        author_b = clip_utf8(author, 64)
        rows.append((rgb[0], rgb[1], rgb[2], id_b, name_b, author_b))
        if author:
            authors.add(author)

    buf = bytearray(b"PLK1")
    buf += struct.pack("<H", len(rows))
    for deep, top, accent, id_b, name_b, author_b in rows:
        buf += bytes(deep) + bytes(top) + bytes(accent)
        buf += struct.pack("B", len(id_b)) + id_b
        buf += struct.pack("B", len(name_b)) + name_b
        buf += struct.pack("B", len(author_b)) + author_b

    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(buf)
    print(f"Đã ghi {len(rows)} chủ đề ({len(buf):,} byte) vào {dst}, {len(authors)} tác giả.")
    if "--update-license" in sys.argv:
        idx = sys.argv.index("--update-license")
        lic = pathlib.Path(sys.argv[idx + 1])
        sorted_authors = sorted(authors, key=str.casefold)
        fence = "`" * 3
        section = (
            "\n## RustyFiles (bảng màu chủ đề và danh mục chủ đề cộng đồng)\n\n"
            "14 chủ đề tối có sẵn (Deep Tide, Glacier, Charcoal, Ink, Vampire, Fjord, Sage, Graphite, Onyx, Smoke, "
            "Espresso, Obsidian, Carbon, Storm) và danh mục "
            f"{len(rows)} chủ đề tối trong Kho chủ đề được tổng hợp từ dự án rustyfiles "
            "(`themes/*/theme.toml` và `themes.json`, giấy phép MIT). "
            "Mỗi thẻ trong Kho chủ đề hiển thị tên tác giả tương ứng.\n\n"
            f"{fence}\n"
            "MIT License\n\n"
            "Copyright (c) 2026 Özer Güzel (gelenmedya)\n\n"
            "Permission is hereby granted, free of charge, to any person obtaining a copy\n"
            "of this software and associated documentation files (the \"Software\"), to deal\n"
            "in the Software without restriction, including without limitation the rights\n"
            "to use, copy, modify, merge, publish, distribute, sublicense, and/or sell\n"
            "copies of the Software, and to permit persons to whom the Software is\n"
            "furnished to do so, subject to the following conditions:\n\n"
            "The above copyright notice and this permission notice shall be included in all\n"
            "copies or substantial portions of the Software.\n\n"
            "THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\n"
            "IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\n"
            "FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE\n"
            "AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\n"
            "LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,\n"
            "OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE\n"
            "SOFTWARE.\n"
            f"{fence}\n\n"
            f"Tác giả các chủ đề cộng đồng trong Kho chủ đề ({len(sorted_authors)} tác giả):\n\n"
            + ", ".join(sorted_authors)
            + "\n"
        )
        txt = lic.read_text(encoding="utf-8")
        marker = "\n## RustyFiles ("
        base = txt.split(marker, 1)[0].rstrip()
        lic.write_text(base + "\n" + section, encoding="utf-8")
        print(f"Đã cập nhật {lic}.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
