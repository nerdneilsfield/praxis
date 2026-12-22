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

function sdSegment(x, y, x1, y1, x2, y2) {
  const vx = x2 - x1;
  const vy = y2 - y1;
  const wx = x - x1;
  const wy = y - y1;
  const c1 = vx * wx + vy * wy;
  const c2 = vx * vx + vy * vy;
  const t = c2 > 0 ? Math.max(0, Math.min(1, c1 / c2)) : 0;
  const px = x1 + t * vx;
  const py = y1 + t * vy;
  return Math.hypot(x - px, y - py);
}

function sdArcRightP(x, y, cx, cy, r) {
  if (x >= cx) {
    return Math.abs(Math.hypot(x - cx, y - cy) - r);
  }
  const dTop = Math.hypot(x - cx, y - (cy - r));
  const dBot = Math.hypot(x - cx, y - (cy + r));
  return Math.min(dTop, dBot);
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

// Japanese pigment palette matching web/public/icon.svg
const COL_BG = [0xf7, 0xf4, 0xec, 255]; // Kinari washi
const COL_SEAL_FILL = [0xfb, 0xe6, 0xd9, 255]; // Soft Shu-iro tint
const COL_SHU = [0xd9, 0x4e, 0x1f, 255]; // Shu-iro vermilion
const COL_TRANSPARENT = [0, 0, 0, 0];

function sampleColor(u, v) {
  // Normalized 64x64 coordinate space (mirrors web/public/icon.svg)
  const x = u * 64;
  const y = v * 64;

  // Outer squircle card
  const dOuter = sdRoundRect(x, y, 32, 32, 30, 30, 14);
  if (dOuter > 0.3) return COL_TRANSPARENT;

  let col = COL_BG;
  if (dOuter > -0.3) {
    const a = Math.max(0, Math.min(1, 0.5 - dOuter / 0.6));
    col = [COL_BG[0], COL_BG[1], COL_BG[2], Math.round(255 * a)];
  }

  // Inner seal box
  const dInner = sdRoundRect(x, y, 32, 32, 24, 24, 9.5);
  if (dInner <= 0) {
    col = COL_SEAL_FILL;
  }
  const dInnerStroke = Math.abs(dInner) - 1.65;
  if (dInnerStroke < 0.35) {
    const a = Math.max(0, Math.min(1, (0.35 - dInnerStroke) / 0.7));
    col = blend(col, COL_SHU, a);
  }

  // Geometric vermilion "P" seal glyph
  const strokeHalf = 2.1;
  const dStem = sdSegment(x, y, 22, 19.5, 22, 44.5) - strokeHalf;
  const dTopBar = sdSegment(x, y, 22, 19.5, 33, 19.5) - strokeHalf;
  const dMidBar = sdSegment(x, y, 22, 33, 33, 33) - strokeHalf;
  const dBowl = sdArcRightP(x, y, 33, 26.25, 6.75) - strokeHalf;
  const dBaseFoot = sdSegment(x, y, 19, 44.5, 28, 44.5) - 1.85;
  const dSealDot = Math.hypot(x - 44.5, y - 43.2) - 2.6;

  const dGlyph = Math.min(dStem, dTopBar, dMidBar, dBowl, dBaseFoot, dSealDot);
  if (dGlyph < 0.35) {
    const a = Math.max(0, Math.min(1, (0.35 - dGlyph) / 0.7));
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
    raw[rowStart] = 0; // Filter type 0 (None)
    rgba.copy(raw, rowStart + 1, y * width * 4, (y + 1) * width * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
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
