// Rasterises the Drix logo into PNG app icons without any image library.
import { writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";

const crcTable = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc32 = (buf) => {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
};
function png(size, pixel) {
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (size * 4 + 1)] = 0;
    for (let x = 0; x < size; x++) {
      const [r, g, b, a] = pixel(x, y);
      const o = y * (size * 4 + 1) + 1 + x * 4;
      raw[o] = r; raw[o + 1] = g; raw[o + 2] = b; raw[o + 3] = a;
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0); ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
}

const BG_A = [143, 128, 255], BG_B = [106, 87, 240], FG = [255, 255, 255];
const clamp = (v) => Math.max(0, Math.min(1, v));
// signed distance helpers in a 64-unit design space
const sdRoundRect = (px, py, cx, cy, hw, hh, r) => {
  const qx = Math.abs(px - cx) - hw + r, qy = Math.abs(py - cy) - hh + r;
  return Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - r;
};
const segDist = (px, py, ax, ay, bx, by) => {
  const vx = bx - ax, vy = by - ay;
  const t = clamp(((px - ax) * vx + (py - ay) * vy) / (vx * vx + vy * vy));
  return Math.hypot(px - (ax + t * vx), py - (ay + t * vy));
};
// Distance to the "D" path: a bar, two arms and a half circle (stroke width 6).
const dPath = (px, py) => {
  let d = Math.min(segDist(px, py, 21, 17, 21, 47), segDist(px, py, 21, 17, 32, 17), segDist(px, py, 21, 47, 32, 47));
  if (px >= 32) d = Math.min(d, Math.abs(Math.hypot(px - 32, py - 32) - 15));
  return d - 3;
};
function render(size, { maskable = false, rounded = true } = {}) {
  const s = 64 / size;
  return png(size, (x, y) => {
    let px = (x + 0.5) * s, py = (y + 0.5) * s;
    if (maskable) { px = 32 + (px - 32) / 0.72; py = 32 + (py - 32) / 0.72; }
    const bgD = rounded && !maskable ? sdRoundRect((x + 0.5) * s, (y + 0.5) * s, 32, 32, 32, 32, 16) : -1;
    const tt = clamp(((x + y) / (2 * size)));
    const BG = [0, 1, 2].map((i) => BG_A[i] * (1 - tt) + BG_B[i] * tt);
    const bgA = clamp(0.5 - bgD / s);
    const strokeA = clamp(0.5 - dPath(px, py) / s);
    const dotA = clamp(0.5 - (Math.hypot(px - 32, py - 32) - 4.5) / s);
    const fa = Math.max(strokeA, dotA);
    const mix = (i) => Math.round(BG[i] * (1 - fa) + FG[i] * fa);
    return [mix(0), mix(1), mix(2), Math.round(255 * bgA)];
  });
}
writeFileSync("public/icon-192.png", render(192));
writeFileSync("public/icon-512.png", render(512));
writeFileSync("public/maskable-512.png", render(512, { maskable: true }));
writeFileSync("public/apple-touch-icon.png", render(180, { rounded: false }));
console.log("icons written");
