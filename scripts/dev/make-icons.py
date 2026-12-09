#!/usr/bin/env python3
"""Genera todos los iconos de OrganiCursos a partir de los SVG de `assets/`.

    python3 -I scripts/dev/make-icons.py

Entradas
  assets/app-icon.svg        icono maestro (mosaico con 64 px de margen en un lienzo de 1024)
  assets/app-icon-small.svg  variante simplificada para 16, 24 y 32 px

Salidas en assets/icons/
  16x16.png … 512x512.png    tamaños para temas de iconos de Linux, el .deb y el AppImage
  icon.ico                   Windows (16–256 px, PNG dentro del ICO)
  icon.icns                  macOS (con el margen y la sombra que usa el Dock)
  mark.png                   marca de la app dentro de la interfaz (mosaico a sangre, 256 px)

Requiere `rsvg-convert` (librsvg). No necesita ImageMagick ni Pillow: ICO e ICNS se escriben aquí.
"""

import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "assets"
OUT = ASSETS / "icons"

PNG_SIZES = [16, 24, 32, 48, 64, 128, 256, 512]
SMALL_MAX = 32  # hasta aquí se usa la variante simplificada
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]


def render(svg_text: str, size: int, workdir: Path) -> bytes:
    source = workdir / "in.svg"
    target = workdir / "out.png"
    source.write_text(svg_text, encoding="utf-8")
    subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), "--background-color", "transparent",
         str(source), "-o", str(target)],
        check=True,
    )
    return target.read_bytes()


def full_bleed(svg: str) -> str:
    """El mosaico (896 de 1024) pasa a ocupar todo el lienzo."""
    return svg.replace(
        '<g id="artwork">',
        '<g id="artwork" transform="translate(512 512) scale(1.142857) translate(-512 -512)">',
    )


def mac_style(svg: str) -> str:
    """El Dock de macOS espera el mosaico a ~80 % del lienzo y con una sombra suave."""
    shadow = (
        '<filter id="macshadow" x="-20%" y="-20%" width="140%" height="150%">'
        '<feGaussianBlur stdDeviation="22"/></filter></defs>'
    )
    svg = svg.replace("</defs>", shadow, 1)
    svg = svg.replace(
        '<g id="artwork">',
        '<g transform="translate(512 512) scale(0.919643) translate(-512 -512)">'
        '<rect x="64" y="64" width="896" height="896" rx="212" fill="#0B0640" opacity="0.5" '
        'filter="url(#macshadow)" transform="translate(0 26)"/>'
        '<g id="artwork">',
        1,
    )
    return svg.replace("</svg>", "</g></svg>")


def write_ico(path: Path, images: dict[int, bytes]) -> None:
    sizes = sorted(images)
    header = struct.pack("<HHH", 0, 1, len(sizes))
    offset = 6 + 16 * len(sizes)
    entries, blobs = b"", b""
    for size in sizes:
        data = images[size]
        entries += struct.pack(
            "<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset + len(blobs)
        )
        blobs += data
    path.write_bytes(header + entries + blobs)


def write_icns(path: Path, chunks: list[tuple[str, bytes]]) -> None:
    body = b"".join(kind.encode("ascii") + struct.pack(">I", len(data) + 8) + data for kind, data in chunks)
    path.write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)


def main() -> int:
    if shutil.which("rsvg-convert") is None:
        print("Falta rsvg-convert (paquete librsvg).", file=sys.stderr)
        return 1
    master = (ASSETS / "app-icon.svg").read_text(encoding="utf-8")
    small = (ASSETS / "app-icon-small.svg").read_text(encoding="utf-8")
    OUT.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        pngs: dict[int, bytes] = {}
        for size in sorted(set(PNG_SIZES + ICO_SIZES)):
            svg = small if size <= SMALL_MAX else master
            pngs[size] = render(svg, size, work)
        for size in PNG_SIZES:
            (OUT / f"{size}x{size}.png").write_bytes(pngs[size])

        write_ico(OUT / "icon.ico", {size: pngs[size] for size in ICO_SIZES})
        (OUT / "mark.png").write_bytes(render(full_bleed(master), 256, work))

        mac = mac_style(master)
        mac_pngs = {size: render(mac, size, work) for size in (32, 64, 128, 256, 512, 1024)}
        write_icns(
            OUT / "icon.icns",
            [
                ("ic11", mac_pngs[32]),    # 16 pt @2x
                ("ic12", mac_pngs[64]),    # 32 pt @2x
                ("ic07", mac_pngs[128]),   # 128 px
                ("ic13", mac_pngs[256]),   # 128 pt @2x
                ("ic08", mac_pngs[256]),   # 256 px
                ("ic14", mac_pngs[512]),   # 256 pt @2x
                ("ic09", mac_pngs[512]),   # 512 px
                ("ic10", mac_pngs[1024]),  # 512 pt @2x
            ],
        )
    for item in sorted(OUT.iterdir()):
        print(f"{item.relative_to(ROOT)}  {item.stat().st_size:>8} B")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
