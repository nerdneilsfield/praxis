import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const outPath = path.resolve(__dirname, "..", "assets", "icon.png");

const SIZE = 512;
const SUPERSAMPLE = 3;

function sdRoundRect(x, y, cx, cy, hw, hh, r) {
  const dx = Math.abs(x - cx) - (hw - r);
  const dy = Math.abs(y - cy) - (hh - r);
  const ox = Math.max(dx, 0);
  const oy = Math.max(dy, 0);
  return Math.hypot(ox, oy) + Math.min(Math.max(dx, dy), 0) - r;
}

function sdBox(x, y, x0, y0, x1, y1) {
  const cx = (x0 + x1) * 0.5;
  const cy = (y0 + y1) * 0.5;
  const hw = (x1 - x0) * 0.5;
  const hh = (y1 - y0) * 0.5;
  const dx = Math.abs(x - cx) - hw;
  const dy = Math.abs(y - cy) - hh;
  return Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) + Math.min(Math.max(dx, dy), 0);
}

function blend(dst, src, alpha) {
  const a = Math.max(0, Math.min(1, alpha));
  return [
    dst[0] * (1 - a) + src[0] * a,
    dst[1] * (1 - a) + src[1] * a,
    dst[2] * (1 - a) + src[2] * a,
    dst[3] * (1 - a) + src[3] * a,
  ];
}

// Japanese pigment palette matching web/public/icon.svg & docs/assets/praxis-icon.svg
const COL_BG = [0xf7, 0xf4, 0xec, 255]; // Kinari washi
const COL_INK = [0x1b, 0x1f, 0x26, 255]; // Deep Sumi ink
const COL_SHU = [0xd9, 0x4e, 0x1f, 255]; // Shu-iro vermilion
const COL_TRANSPARENT = [0, 0, 0, 0];

const INV_SQRT2 = Math.SQRT1_2;

function sampleColor(u, v) {
  // Normalized 64x64 coordinate space (mirrors web/public/icon.svg)
  const x = u * 64;
  const y = v * 64;

  // Outer squircle card: x=2..62, y=2..62, rx=15
  const dOuter = sdRoundRect(x, y, 32, 32, 30, 30, 15);
  if (dOuter > 0.12) return COL_TRANSPARENT;

  let col = COL_BG;
  if (dOuter > -0.12) {
    const a = Math.max(0, Math.min(1, (0.12 - dOuter) / 0.24));
    col = [COL_BG[0], COL_BG[1], COL_BG[2], Math.round(255 * a)];
  }

  // Subtle architectural border along outer squircle
  const dBorder = Math.abs(dOuter + 0.55) - 0.5;
  if (dBorder < 0.12 && dOuter <= 0.05) {
    const a = Math.max(0, Math.min(1, (0.12 - dBorder) / 0.24)) * 0.18;
    col = blend(col, COL_INK, a);
  }

  // 1) Deep Sumi Ink left stem + right chevron:
  //    M 18 14 H 25.5 V 19.5 L 33.5 27.5 L 25.5 35.5 V 50 H 18 Z
  const dStem = sdBox(x, y, 18, 14, 25.5, 50);
  // Triangle bounded by x >= 25.5 and (x - 25.5) + |y - 27.5| <= 8.0
  const dTriLeft = 24.5 - x;
  const dTriDiag = (x - 25.5 + Math.abs(y - 27.5) - 8.0) * INV_SQRT2;
  const dTri = Math.max(dTriLeft, dTriDiag);
  const dInk = Math.min(dStem, dTri);
  if (dInk < 0.1) {
    const a = Math.max(0, Math.min(1, (0.1 - dInk) / 0.2));
    col = blend(col, COL_INK, a);
  }

  // 2) Shu-iro Vermilion right bowl with carved chevron negative space:
  //    M 27.8 14 H 39.5 A 8.5 8.5 0 0 1 48 22.5 V 32.5 A 8.5 8.5 0 0 1 39.5 41 H 27.8 L 41.3 27.5 Z
  // Outer rounded-right box: x in [27.8, 48], y in [14, 41], right corners r=8.5
  const dBowlOuter =
    x <= 39.5
      ? sdBox(x, y, 27.8, 14, 48, 41)
      : sdRoundRect(x, y, 37.9, 27.5, 10.1, 13.5, 8.5);
  // Inner chevron cut: keep points where (x - 27.8) + |y - 27.5| >= 13.5
  const dCut = (13.5 - (x - 27.8 + Math.abs(y - 27.5))) * INV_SQRT2;
  const dShu = Math.max(dBowlOuter, dCut);
  if (dShu < 0.1) {
    const a = Math.max(0, Math.min(1, (0.1 - dShu) / 0.2));
    col = blend(col, COL_SHU, a);
  }

  return col;
}

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) {
      c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0);
    }
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBuf = Buffer.from(type, "ascii");
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const crcInput = Buffer.concat([typeBuf, data]);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(crcInput), 0);
  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

function buildPng(width, height, rgba) {
  const raw = Buffer.alloc(height * (1 + width * 4));
  for (let y = 0; y < height; y++) {
    const rowStart = y * (1 + width * 4);
    raw[rowStart] = 0;
    rgba.copy(raw, rowStart + 1, y * width * 4, (y + 1) * width * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const idat = zlib.deflateSync(raw, { level: 9 });
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", idat),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

const rgba = Buffer.alloc(SIZE * SIZE * 4);
const samples = SUPERSAMPLE * SUPERSAMPLE;

for (let y = 0; y < SIZE; y++) {
  for (let x = 0; x < SIZE; x++) {
    let r = 0;
    let g = 0;
    let b = 0;
    let a = 0;
    for (let sy = 0; sy < SUPERSAMPLE; sy++) {
      for (let sx = 0; sx < SUPERSAMPLE; sx++) {
        const u = (x + (sx + 0.5) / SUPERSAMPLE) / SIZE;
        const v = (y + (sy + 0.5) / SUPERSAMPLE) / SIZE;
        const c = sampleColor(u, v);
        r += c[0];
        g += c[1];
        b += c[2];
        a += c[3];
      }
    }
    const idx = (y * SIZE + x) * 4;
    rgba[idx] = Math.round(r / samples);
    rgba[idx + 1] = Math.round(g / samples);
    rgba[idx + 2] = Math.round(b / samples);
    rgba[idx + 3] = Math.round(a / samples);
  }
}

fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, buildPng(SIZE, SIZE, rgba));
console.log(`Generated ${outPath} (${SIZE}x${SIZE})`);
