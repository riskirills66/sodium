#!/usr/bin/env bun
// Interactive Kitty-graphics probe for sodium's native Windows client.
// Bun 1.4+, no dependencies. Run inside a sodium pane (the bundled ConPTY
// relays Kitty graphics APC sequences):
//   bun scripts/kitty-probe.mjs
// Hover moves a crosshair; left-click drops an exact-pixel marker; left-drag
// draws green pen ink into the 320x180 frame; wheel moves the right-edge
// scroll gauge; c clears ink, markers and the gauge; q / Ctrl+C restores
// terminal modes and quits.
// Self-test without a terminal: bun scripts/kitty-probe.mjs --self-test
import { deflateSync, inflateSync } from "node:zlib";

const W = 320;
const H = 180;
const ID_BASE = 1;
const ID_HOVER = 2;
const ID_MARKER = 3;
const ID_SCROLL = 4;
const HOVER_SIZE = 3;
const MARKER_SIZE = 5;
const PEN_BRUSH = 3;
const PEN_COLOR = [74, 222, 128];
const SCROLL_W = 12;
const SCROLL_H = 84;
const SCROLL_RANGE = 6;
const SCROLL_THUMB_H = 10;
const SCROLL_X = W - SCROLL_W - 6;
const SCROLL_Y = Math.floor((H - SCROLL_H) / 2);
const TARGET_RADIUS = 3;
const NEAR_RADIUS = 12;
const MARKER_LIMIT = 24;
const HEADER_ROWS = 3;
const STATUS_ROWS = 7;
const CHUNK_CHARS = 4096;

const TARGETS = [
  { name: "T1", x: 32, y: 32, color: [255, 107, 107] },
  { name: "T2", x: 288, y: 32, color: [45, 212, 191] },
  { name: "T3", x: 32, y: 148, color: [251, 191, 36] },
  { name: "T4", x: 288, y: 148, color: [167, 139, 250] },
  { name: "T5", x: 160, y: 90, color: [244, 114, 182] },
];

const S = {
  title: "\x1b[1;38;2;122;162;247m",
  text: "\x1b[38;2;224;222;244m",
  dim: "\x1b[38;2;110;118;140m",
  info: "\x1b[38;2;156;207;216m",
  good: "\x1b[1;38;2;158;206;106m",
  warn: "\x1b[38;2;246;193;119m",
  bad: "\x1b[38;2;235;111;146m",
  reset: "\x1b[0m",
};

const ST = "\x1b\\";
const DELETE_ALL = `\x1b_Ga=d,d=A,q=2${ST}`;
const DELETE_HOVER = `\x1b_Ga=d,d=i,i=${ID_HOVER},q=2${ST}`;
const DELETE_MARKERS = `\x1b_Ga=d,d=i,i=${ID_MARKER},q=2${ST}`;
const RESET_MOUSE =
  "\x1b[?1016l\x1b[?1015l\x1b[?1006l\x1b[?1005l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?9l";
const disable2048 = "\x1b[?2048l";
const RESET_MOUSE_ON_EXIT = "\x1b[?1016l\x1b[?1003l\x1b[?1006l";

// ---------------------------------------------------------------------------
// Pure geometry, parsing and protocol helpers (also covered by --self-test)

function clampByte(value) {
  return value < 0 ? 0 : value > 255 ? 255 : value;
}

function makeBaseRgb() {
  const rgb = new Uint8Array(W * H * 3);
  const put = (x, y, color) => {
    if (x < 0 || y < 0 || x >= W || y >= H) return;
    const i = (y * W + x) * 3;
    rgb[i] = color[0];
    rgb[i + 1] = color[1];
    rgb[i + 2] = color[2];
  };
  const quad = [
    [27, 21, 27],
    [16, 28, 28],
    [28, 27, 19],
    [23, 20, 37],
  ];
  const border = [122, 162, 247];
  const ruler = [192, 202, 245];
  const axis = [82, 99, 138];
  const dark = [6, 8, 12];
  const white = [248, 250, 252];

  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      let color = quad[(x < 160 ? 0 : 1) + (y < 90 ? 0 : 2)];
      if (x % 20 === 0 || y % 20 === 0) {
        color = [clampByte(color[0] + 9), clampByte(color[1] + 11), clampByte(color[2] + 15)];
      }
      if (x === 160 || y === 90) color = axis;
      put(x, y, color);
    }
  }
  // 1 px border and rulers: 1 px ticks every 10, taller ticks every 50.
  for (let x = 0; x < W; x++) {
    put(x, 0, border);
    put(x, H - 1, border);
  }
  for (let y = 0; y < H; y++) {
    put(0, y, border);
    put(W - 1, y, border);
  }
  for (let x = 0; x < W; x += 10) {
    const height = x % 50 === 0 ? 7 : 4;
    for (let y = 1; y <= height; y++) put(x, y, ruler);
  }
  for (let y = 0; y < H; y += 10) {
    const width = y % 50 === 0 ? 7 : 4;
    for (let x = 1; x <= width; x++) put(x, y, ruler);
  }
  // 1 px checker tile: proves the terminal draws the image at true 1:1 pixels.
  for (let y = 0; y < 12; y++) {
    for (let x = 0; x < 24; x++) {
      put(72 + x, 12 + y, (x + y) & 1 ? [220, 226, 244] : [12, 14, 20]);
    }
  }
  // Five 7x7 bullseyes: black rim, coloured ring, black inner rim, 1 px white centre.
  for (const target of TARGETS) {
    for (let dy = -3; dy <= 3; dy++) {
      for (let dx = -3; dx <= 3; dx++) {
        const d = Math.max(Math.abs(dx), Math.abs(dy));
        const color = d === 3 ? dark : d === 2 ? target.color : d === 1 ? dark : white;
        put(target.x + dx, target.y + dy, color);
      }
    }
  }
  return rgb;
}

function makeHoverRgb() {
  const dark = [11, 16, 32];
  const white = [248, 252, 255];
  const cyan = [34, 211, 238];
  return Uint8Array.from([
    ...dark, ...white, ...dark,
    ...white, ...cyan, ...white,
    ...dark, ...white, ...dark,
  ]);
}

function makeMarkerRgb() {
  const dark = [11, 16, 32];
  const magenta = [255, 79, 216];
  const yellow = [253, 224, 71];
  const white = [255, 255, 255];
  const rgb = new Uint8Array(MARKER_SIZE * MARKER_SIZE * 3);
  for (let y = 0; y < MARKER_SIZE; y++) {
    for (let x = 0; x < MARKER_SIZE; x++) {
      const d = Math.abs(x - 2) + Math.abs(y - 2);
      const color = d === 0 ? white : d === 1 ? yellow : d === 2 ? magenta : dark;
      rgb.set(color, (y * MARKER_SIZE + x) * 3);
    }
  }
  return rgb;
}

function scrollThumbY(value) {
  const top = 6;
  const travel = SCROLL_H - top * 2 - SCROLL_THUMB_H;
  const fraction = (SCROLL_RANGE - value) / (2 * SCROLL_RANGE);
  return top + Math.round(fraction * travel);
}

function makeScrollGaugeRgb(value) {
  const rgb = new Uint8Array(SCROLL_W * SCROLL_H * 3);
  const put = (x, y, color) => {
    if (x < 0 || y < 0 || x >= SCROLL_W || y >= SCROLL_H) return;
    const i = (y * SCROLL_W + x) * 3;
    rgb[i] = color[0];
    rgb[i + 1] = color[1];
    rgb[i + 2] = color[2];
  };
  const dark = [11, 16, 32];
  const border = [122, 162, 247];
  const rail = [38, 48, 72];
  const thumb = [253, 224, 71];
  const mark = [148, 163, 184];

  for (let y = 0; y < SCROLL_H; y++) {
    for (let x = 0; x < SCROLL_W; x++) put(x, y, dark);
  }
  for (let x = 0; x < SCROLL_W; x++) {
    put(x, 0, border);
    put(x, SCROLL_H - 1, border);
  }
  for (let y = 0; y < SCROLL_H; y++) {
    put(0, y, border);
    put(SCROLL_W - 1, y, border);
  }
  for (let y = 6; y < SCROLL_H - 6; y++) {
    for (let x = 4; x < 8; x++) put(x, y, rail);
  }
  const middle = Math.floor(SCROLL_H / 2);
  for (let dy = -2; dy <= 2; dy++) {
    put(1, middle + dy, mark);
    put(2, middle + dy, mark);
    put(SCROLL_W - 3, middle + dy, mark);
    put(SCROLL_W - 2, middle + dy, mark);
  }
  for (let y = scrollThumbY(value); y < scrollThumbY(value) + SCROLL_THUMB_H; y++) {
    for (let x = 3; x < 9; x++) put(x, y, thumb);
  }
  return rgb;
}

// Stamp a square brush of `size` pixels into the RGB frame. Returns the
// number of pixels that changed to the pen colour.
function stampInk(frame, cx, cy, color, size) {
  const radius = Math.floor(size / 2);
  let added = 0;
  for (let dy = -radius; dy <= radius; dy++) {
    const y = cy + dy;
    if (y < 0 || y >= H) continue;
    for (let dx = -radius; dx <= radius; dx++) {
      const x = cx + dx;
      if (x < 0 || x >= W) continue;
      const i = (y * W + x) * 3;
      if (frame[i] === color[0] && frame[i + 1] === color[1] && frame[i + 2] === color[2]) continue;
      frame[i] = color[0];
      frame[i + 1] = color[1];
      frame[i + 2] = color[2];
      added++;
    }
  }
  return added;
}

// Draw a continuous Bresenham line with the pen brush. Returns changed pixels.
function drawInkLine(frame, x0, y0, x1, y1, color = PEN_COLOR, size = PEN_BRUSH) {
  let x = Math.trunc(x0);
  let y = Math.trunc(y0);
  const tx = Math.trunc(x1);
  const ty = Math.trunc(y1);
  const dx = Math.abs(tx - x);
  const sx = x < tx ? 1 : -1;
  const dy = -Math.abs(ty - y);
  const sy = y < ty ? 1 : -1;
  let err = dx + dy;
  let added = 0;
  for (;;) {
    added += stampInk(frame, x, y, color, size);
    if (x === tx && y === ty) break;
    const e2 = 2 * err;
    if (e2 >= dy) {
      err += dy;
      x += sx;
    }
    if (e2 <= dx) {
      err += dx;
      y += sy;
    }
  }
  return added;
}

function geometryFor(size) {
  const cols = Math.floor(size.cols);
  const rows = Math.floor(size.rows);
  const cw = Math.floor(size.cw);
  const ch = Math.floor(size.ch);
  if (cols <= 0 || rows <= 0 || cw <= 0 || ch <= 0) return null;
  const imgCols = Math.ceil(W / cw);
  const imgRows = Math.ceil(H / ch);
  const imgCol = Math.max(0, Math.floor((cols - imgCols) / 2));
  const imgRow = HEADER_ROWS;
  const statusTop = imgRow + imgRows;
  const needCols = imgCols;
  const needRows = statusTop + STATUS_ROWS;
  return {
    cols, rows, cw, ch,
    imgCols, imgRows, imgCol, imgRow, statusTop,
    needCols, needRows,
    fits: cols >= needCols && rows >= needRows,
    originX: imgCol * cw,
    originY: imgRow * ch,
  };
}

function nearestTarget(ix, iy) {
  let best = null;
  for (const target of TARGETS) {
    const dx = ix - target.x;
    const dy = iy - target.y;
    const err = Math.max(Math.abs(dx), Math.abs(dy));
    if (!best || err < best.err) best = { name: target.name, dx, dy, err };
  }
  return best;
}

function pointerInfoFor(layout, px, py) {
  const ix = px - layout.originX;
  const iy = py - layout.originY;
  const inside = ix >= 0 && ix < W && iy >= 0 && iy < H;
  if (!inside) return { px, py, inside, ix, iy, region: "-", nearest: null };
  const region = (iy < H / 2 ? "T" : "B") + (ix < W / 2 ? "L" : "R");
  return { px, py, inside, ix, iy, region, nearest: nearestTarget(ix, iy) };
}

function parseMouse(seq) {
  const match = /^\x1b\[<(\d+);(\d+);(\d+)([Mm])$/.exec(seq);
  if (!match) return null;
  return { code: Number(match[1]), x: Number(match[2]), y: Number(match[3]), final: match[4] };
}

function parseSize(seq) {
  let match = /^\x1b\[48;(\d+);(\d+);(\d+);(\d+)t$/.exec(seq);
  if (match) {
    return { type: "size", rows: Number(match[1]), cols: Number(match[2]), heightPx: Number(match[3]), widthPx: Number(match[4]) };
  }
  match = /^\x1b\[6;(\d+);(\d+)t$/.exec(seq);
  if (match) return { type: "cell", ch: Number(match[1]), cw: Number(match[2]) };
  match = /^\x1b\[8;(\d+);(\d+)t$/.exec(seq);
  if (match) return { type: "chars", rows: Number(match[1]), cols: Number(match[2]) };
  match = /^\x1b\[4;(\d+);(\d+)t$/.exec(seq);
  if (match) return { type: "winpx", heightPx: Number(match[1]), widthPx: Number(match[2]) };
  return null;
}

function cursorTo(row, col) {
  return `\x1b[${row + 1};${col + 1}H`;
}

// Place an image whose top-left pixel is at pane-relative pixel (px, py).
function placeAtPanePixel(layout, imageId, placementId, px, py, z) {
  if (px < 0 || py < 0) return "";
  const col = Math.floor(px / layout.cw);
  const row = Math.floor(py / layout.ch);
  if (col >= layout.cols || row >= layout.rows) return "";
  const offX = px % layout.cw;
  const offY = py % layout.ch;
  // Kitty placement pixel offsets within the cell are uppercase X/Y;
  // lowercase x/y are the source-crop origin inside the image.
  return `${cursorTo(row, col)}\x1b_Ga=p,i=${imageId},p=${placementId},X=${offX},Y=${offY},z=${z},q=2${ST}`;
}

function encodeTransmit(imageId, width, height, data, compress, format = 24) {
  const raw = Buffer.isBuffer(data) ? data : Buffer.from(data);
  const payload = compress ? deflateSync(raw, { level: 9 }) : raw;
  const b64 = Buffer.from(payload).toString("base64");
  const control = `a=t,f=${format},${compress ? "o=z," : ""}s=${width},v=${height},i=${imageId},q=2`;
  let out = "";
  for (let offset = 0; offset < b64.length; offset += CHUNK_CHARS) {
    const chunk = b64.slice(offset, offset + CHUNK_CHARS);
    const more = offset + CHUNK_CHARS < b64.length ? 1 : 0;
    out += offset === 0
      ? `\x1b_G${control},m=${more};${chunk}${ST}`
      : `\x1b_Gm=${more};${chunk}${ST}`;
  }
  return out;
}

function drawLineRaw(layout, row, text, style = "") {
  if (!layout || row < 0 || row >= layout.rows) return "";
  const plain = String(text).slice(0, layout.cols);
  return `${cursorTo(row, 0)}\x1b[2K${style}${plain}${S.reset}`;
}

function signed(value) {
  return value >= 0 ? `+${value}` : String(value);
}

// ---------------------------------------------------------------------------
// Self-test: node kitty-probe.mjs --self-test

function selfTest() {
  const assert = (ok, message) => {
    if (!ok) throw new Error(`self-test failed: ${message}`);
  };
  const reassemble = (sequence) => {
    const re = /\x1b_G([^;]*);([^\x1b]*)\x1b\\/g;
    let match;
    let control = "";
    let b64 = "";
    while ((match = re.exec(sequence))) {
      if (!control) control = match[1];
      b64 += match[2];
    }
    return { control, data: Buffer.from(b64, "base64") };
  };

  const base = makeBaseRgb();
  assert(base.length === W * H * 3, "base RGB size");
  const centerT1 = (32 * W + 32) * 3;
  assert(base[centerT1] === 248 && base[centerT1 + 1] === 250 && base[centerT1 + 2] === 252, "T1 centre is white");
  const ringT1 = (32 * W + 34) * 3;
  assert(base[ringT1] === 255 && base[ringT1 + 1] === 107 && base[ringT1 + 2] === 107, "T1 ring colour");
  assert(makeHoverRgb().length === HOVER_SIZE * HOVER_SIZE * 3, "hover RGB size");
  assert(makeMarkerRgb().length === MARKER_SIZE * MARKER_SIZE * 3, "marker RGB size");

  const layout = geometryFor({ cols: 105, rows: 27, cw: 9, ch: 18 });
  assert(layout && layout.fits, "105x27 pane fits");
  assert(layout.imgCols === 36 && layout.imgRows === 10, "image grid cells at 9x18");
  assert(layout.imgCol === 34 && layout.originX === 306 && layout.originY === 54, "image origin");

  const exact = pointerInfoFor(layout, 306 + 160, 54 + 90);
  assert(exact.inside && exact.ix === 160 && exact.iy === 90, "exact pointer inside");
  assert(exact.nearest.name === "T5" && exact.nearest.dx === 0 && exact.nearest.dy === 0, "T5 exact hit");
  const off = pointerInfoFor(layout, 306 + 161, 54 + 89);
  assert(off.nearest.name === "T5" && off.nearest.dx === 1 && off.nearest.dy === -1 && off.nearest.err === 1, "off-by-one hit");
  const topLeft = pointerInfoFor(layout, 306, 54);
  assert(topLeft.inside && topLeft.ix === 0 && topLeft.iy === 0 && topLeft.region === "TL", "top-left pixel inside");
  assert(!pointerInfoFor(layout, 305, 54).inside, "pixel left of image outside");
  assert(!pointerInfoFor(layout, 306 + W, 54).inside, "pixel right of image outside");

  assert(geometryFor({ cols: 80, rows: 23, cw: 9, ch: 18 }).fits, "80x23 pane fits");
  assert(!geometryFor({ cols: 30, rows: 23, cw: 9, ch: 18 }).fits, "30-col pane too small");
  assert(!geometryFor({ cols: 80, rows: 15, cw: 9, ch: 18 }).fits, "15-row pane too small");

  const placed = placeAtPanePixel(layout, ID_MARKER, 7, 306 + 160 - 2, 54 + 90 - 2, 10);
  assert(placed.startsWith("\x1b[8;52H"), "marker cursor cell");
  assert(placed.includes("a=p,i=3,p=7,X=5,Y=16,z=10"), "marker offsets and placement id");
  const nearRight = placeAtPanePixel(layout, ID_BASE, 1, layout.originX + W - 1, layout.originY + H - 1, 0);
  assert(nearRight.includes("a=p,i=1,p=1,X=4,Y=17"), "bottom-right pixel placement");

  const raw = Buffer.from(Array.from({ length: 5000 }, (_, i) => i % 251));
  const plainSeq = encodeTransmit(11, 50, 33, raw, false);
  const plain = reassemble(plainSeq);
  assert(plain.control.includes("a=t,f=24,s=50,v=33,i=11,q=2"), "plain control");
  assert(!plain.control.includes("o=z"), "plain not compressed");
  assert(plain.data.equals(raw), "plain chunk round-trip");
  assert((plainSeq.match(/\x1b_G/g) || []).length === 2, "plain uses two chunks");

  const compressedSeq = encodeTransmit(12, 40, 30, raw, true);
  const compressed = reassemble(compressedSeq);
  assert(compressed.control.includes("o=z"), "compressed control");
  assert(Buffer.from(inflateSync(compressed.data)).equals(raw), "zlib chunk round-trip");

  const press = parseMouse("\x1b[<0;438;247M");
  assert(press && press.code === 0 && press.x === 438 && press.y === 247 && press.final === "M", "parse press");
  const release = parseMouse("\x1b[<0;438;247m");
  assert(release && release.final === "m", "parse release");
  const hover = parseMouse("\x1b[<35;338;147M");
  assert(hover && hover.code === 35 && hover.x === 338 && hover.y === 147, "parse hover");
  assert(parseMouse("\x1b[<35;338;147X") === null, "reject bogus mouse final");

  const size = parseSize("\x1b[48;27;105;486;945t");
  assert(size && size.type === "size" && size.rows === 27 && size.cols === 105 && size.heightPx === 486 && size.widthPx === 945, "parse 2048 size");
  const cell = parseSize("\x1b[6;18;9t");
  assert(cell && cell.type === "cell" && cell.ch === 18 && cell.cw === 9, "parse cell size");
  const chars = parseSize("\x1b[8;27;105t");
  assert(chars && chars.type === "chars" && chars.rows === 27 && chars.cols === 105, "parse chars");
  const winpx = parseSize("\x1b[4;486;945t");
  assert(winpx && winpx.type === "winpx" && winpx.heightPx === 486 && winpx.widthPx === 945, "parse window pixels");

  const frame = new Uint8Array(W * H * 3);
  assert(drawInkLine(frame, 10, 10, 10, 10) === 9, "pen dab covers 3x3 pixels");
  const dabIndex = (10 * W + 10) * 3;
  assert(frame[dabIndex] === PEN_COLOR[0] && frame[dabIndex + 1] === PEN_COLOR[1] && frame[dabIndex + 2] === PEN_COLOR[2], "pen pixel colour");
  assert(drawInkLine(frame, 10, 10, 10, 10) === 0, "repainting a dab adds no ink");
  assert(drawInkLine(frame, 10, 10, 15, 10) === 15, "pen line adds only new brush pixels");
  let painted = 0;
  for (let i = 0; i < frame.length; i += 3) {
    if (frame[i] === PEN_COLOR[0] && frame[i + 1] === PEN_COLOR[1] && frame[i + 2] === PEN_COLOR[2]) painted++;
  }
  assert(painted === 24, "pen line total painted pixels");
  const edgeFrame = new Uint8Array(W * H * 3);
  assert(drawInkLine(edgeFrame, 0, 0, 0, 0) === 4, "pen brush clips at image corner");

  assert(scrollThumbY(SCROLL_RANGE) < scrollThumbY(0) && scrollThumbY(0) < scrollThumbY(-SCROLL_RANGE), "scroll thumb rises with value");
  const gaugeMid = makeScrollGaugeRgb(0);
  const gaugeTop = makeScrollGaugeRgb(SCROLL_RANGE);
  assert(gaugeMid.length === SCROLL_W * SCROLL_H * 3, "scroll gauge RGB size");
  assert(!Buffer.from(gaugeMid).equals(Buffer.from(gaugeTop)), "scroll gauge image moves with value");
  const wheelUp = parseMouse("\x1b[<64;100;50M");
  assert(wheelUp && wheelUp.code === 64 && wheelUp.x === 100 && wheelUp.y === 50, "parse wheel up");
  const wheelDown = parseMouse("\x1b[<65;100;50M");
  assert(wheelDown && wheelDown.code === 65, "parse wheel down");

  console.log("self-test ok: geometry, hit-testing, pen ink, scroll gauge, placement, Kitty chunking/zlib, mouse and size parsers");
}

if (process.argv.includes("--self-test")) {
  selfTest();
  process.exit(0);
}

// ---------------------------------------------------------------------------
// Runtime state

let rawSet = false;
let screenActive = false;
let mouseEnabled = false;
let quitting = false;

let layout = null;
let currentSize = null;
let appliedKey = "";
let firstSizeSeen = false;
let has2048 = false;
let fallback = { cell: null, chars: null, winpx: null };
let pendingSize = null;
let layoutTimer = null;
let uiTimer = null;
let startupRetryTimer = null;
let startupFailTimer = null;

let inputBuf = "";
let lastPointer = null;
let pointerInfo = null;
let lastEvent = null;
let lastClick = null;
let lastMode = null;
let hoverShown = false;
let hoverKey = null;

const gesture = { down: false, dragging: false, pressImage: null, pendingClick: null };
const pen = { active: false, strokes: 0, points: 0, last: null, segLast: null };
let inkPixels = 0;
let inkDirty = false;
let scrollValue = 0;
let scrollRgb = makeScrollGaugeRgb(0);
let scrollDirty = false;

const counts = { motion: 0, hover: 0, drag: 0, wheelUp: 0, wheelDown: 0, press: 0, release: 0, clicks: 0, targets: 0, exact: 0, bestErr: null };
let markers = [];
let nextMarkerPid = 1;

const baseRgb = makeBaseRgb();
const frameRgb = Buffer.from(baseRgb);
const hoverRgb = makeHoverRgb();
const markerRgb = makeMarkerRgb();

function writeOut(sequence) {
  if (quitting || sequence.length === 0) return;
  process.stdout.write(sequence);
}

function sizeKey(size) {
  return `${size.rows}x${size.cols}@${size.cw}x${size.ch}`;
}

function cleanupSequence() {
  const parts = [S.reset];
  if (mouseEnabled) {
    parts.push(RESET_MOUSE_ON_EXIT);
    mouseEnabled = false;
  }
  parts.push(DELETE_ALL);
  parts.push("\x1b[?25h\x1b[?7h");
  if (screenActive) {
    parts.push(disable2048, "\x1b[?1049l");
    screenActive = false;
  }
  return parts.join("");
}

function quit(code = 0) {
  if (quitting) return;
  quitting = true;
  for (const timer of [layoutTimer, uiTimer, startupRetryTimer, startupFailTimer]) {
    clearTimeout(timer);
  }
  layoutTimer = uiTimer = startupRetryTimer = startupFailTimer = null;
  if (rawSet) {
    rawSet = false;
    try { process.stdin.setRawMode(false); } catch { /* terminal already gone */ }
  }
  try { process.stdin.pause(); } catch { /* terminal already gone */ }
  const sequence = cleanupSequence();
  let finished = false;
  const finish = () => {
    if (finished) return;
    finished = true;
    process.exit(code);
  };
  try {
    process.stdout.write(sequence, finish);
  } catch {
    finish();
  }
  setTimeout(finish, 200);
}

function tooSmallText(size, geo) {
  const lines = [
    `PANE TOO SMALL: have ${size.cols}x${size.rows} cells, need ${geo.needCols}x${geo.needRows} (cell ${size.cw}x${size.ch}px)`,
    `The 320x180 graphic plus status needs ${geo.needCols} cols and ${geo.needRows} rows.`,
    "Enlarge or zoom the pane, or press q / Ctrl+C to quit.",
  ];
  let out = "";
  for (let row = 0; row < Math.min(lines.length, size.rows); row++) {
    out += `${cursorTo(row, 0)}\x1b[2K${row === 0 ? S.warn : S.text}${lines[row].slice(0, size.cols)}${S.reset}`;
  }
  return out;
}

function geometryLine(l) {
  return `cell ${l.cw}x${l.ch}px  pane ${l.cols}x${l.rows}  img ${W}x${H}px  origin ${l.originX},${l.originY}px  cell ${l.imgCol},${l.imgRow}`;
}

function placeMarkerSequence(ix, iy) {
  if (!layout) return "";
  const px = layout.originX + ix - Math.floor(MARKER_SIZE / 2);
  const py = layout.originY + iy - Math.floor(MARKER_SIZE / 2);
  const placementId = nextMarkerPid++;
  return placeAtPanePixel(layout, ID_MARKER, placementId, px, py, 10);
}

function markerPositionOk(ix, iy) {
  const half = Math.floor(MARKER_SIZE / 2);
  return ix >= half && ix <= W - 1 - half && iy >= half && iy <= H - 1 - half;
}

function transmitFrameSequence() {
  if (!layout) return "";
  return encodeTransmit(ID_BASE, W, H, frameRgb, true) +
    placeAtPanePixel(layout, ID_BASE, 1, layout.originX, layout.originY, 0);
}

function placeScrollSequence() {
  if (!layout) return "";
  return placeAtPanePixel(layout, ID_SCROLL, 1, layout.originX + SCROLL_X, layout.originY + SCROLL_Y, 5);
}

function transmitScrollSequence() {
  if (!layout) return "";
  return encodeTransmit(ID_SCROLL, SCROLL_W, SCROLL_H, scrollRgb, false) + placeScrollSequence();
}

function applyLayout(size) {
  currentSize = size;
  appliedKey = sizeKey(size);
  clearTimeout(layoutTimer);
  layoutTimer = null;
  clearTimeout(uiTimer);
  uiTimer = null;
  hoverShown = false;
  hoverKey = null;
  pen.active = false;
  pen.segLast = null;
  inkDirty = false;
  scrollDirty = false;
  gesture.down = false;
  gesture.dragging = false;
  gesture.pressImage = null;
  gesture.pendingClick = null;

  const geo = geometryFor(size);
  if (!geo || !geo.fits) {
    layout = null;
    pointerInfo = null;
    writeOut(DELETE_ALL + "\x1b[2J\x1b[H" + (geo ? tooSmallText(size, geo) : ""));
    return;
  }
  layout = geo;

  let out = DELETE_ALL + "\x1b[2J\x1b[H";
  out += encodeTransmit(ID_BASE, W, H, frameRgb, true);
  out += encodeTransmit(ID_SCROLL, SCROLL_W, SCROLL_H, scrollRgb, false);
  out += encodeTransmit(ID_HOVER, HOVER_SIZE, HOVER_SIZE, hoverRgb, false);
  out += encodeTransmit(ID_MARKER, MARKER_SIZE, MARKER_SIZE, markerRgb, false);
  out += placeAtPanePixel(layout, ID_BASE, 1, layout.originX, layout.originY, 0);
  out += placeScrollSequence();

  out += drawLineRaw(layout, 0, "SODIUM KITTY GRAPHICS PROBE - hover, click, draw, scroll, pixel accuracy", S.title);
  out += drawLineRaw(layout, 1, geometryLine(layout), S.dim);
  out += drawLineRaw(layout, 2, "mouse=1003 hover + 1016 SGR-Pixels | drag=pen | wheel=gauge | img=raw-origin", S.dim);

  markers = markers.slice(-MARKER_LIMIT);
  nextMarkerPid = 1;
  for (const marker of markers) out += placeMarkerSequence(marker.ix, marker.iy);

  out += drawLineRaw(layout, layout.statusTop + 5, "KEYS  click=marker  drag=pen  wheel=gauge  c=clear  q/Ctrl+C=quit", S.dim);
  out += drawLineRaw(layout, layout.statusTop + 6, "TIP   click a bullseye for EXACT PIXEL; wheel moves right gauge; drag=pen", S.dim);
  writeOut(out);

  if (lastPointer) pointerInfo = pointerInfoFor(layout, lastPointer.x, lastPointer.y);
  else pointerInfo = null;
  flushUi(true);
}

function acceptSize(candidate) {
  if (!candidate) return;
  if (!(candidate.rows > 0 && candidate.cols > 0 && candidate.cw > 0 && candidate.ch > 0)) return;
  const size = {
    rows: Math.floor(candidate.rows),
    cols: Math.floor(candidate.cols),
    cw: Math.floor(candidate.cw),
    ch: Math.floor(candidate.ch),
  };
  if (!(size.rows > 0 && size.cols > 0 && size.cw > 0 && size.ch > 0)) return;
  const key = sizeKey(size);
  if (!firstSizeSeen) {
    firstSizeSeen = true;
    clearTimeout(startupRetryTimer);
    clearTimeout(startupFailTimer);
    startupRetryTimer = startupFailTimer = null;
    applyLayout(size);
    enableMouse();
    return;
  }
  if (key === appliedKey) return;
  pendingSize = size;
  if (layoutTimer) return;
  layoutTimer = setTimeout(() => {
    layoutTimer = null;
    const next = pendingSize;
    pendingSize = null;
    if (!next || quitting) return;
    if (sizeKey(next) === appliedKey) return;
    applyLayout(next);
  }, 60);
}

function sizeFromFallback() {
  const { cell, chars, winpx } = fallback;
  if (cell && chars) {
    return { rows: chars.rows, cols: chars.cols, cw: cell.cw, ch: cell.ch };
  }
  if (winpx && chars && chars.rows > 0 && chars.cols > 0) {
    return {
      rows: chars.rows,
      cols: chars.cols,
      cw: Math.round(winpx.widthPx / chars.cols),
      ch: Math.round(winpx.heightPx / chars.rows),
    };
  }
  if (cell && winpx) {
    return {
      rows: Math.round(winpx.heightPx / cell.ch),
      cols: Math.round(winpx.widthPx / cell.cw),
      cw: cell.cw,
      ch: cell.ch,
    };
  }
  return null;
}

function handleSizeMessage(message) {
  if (message.type === "size") {
    if (!(message.rows > 0 && message.cols > 0 && message.heightPx > 0 && message.widthPx > 0)) return;
    has2048 = true;
    acceptSize({
      rows: message.rows,
      cols: message.cols,
      cw: Math.round(message.widthPx / message.cols),
      ch: Math.round(message.heightPx / message.rows),
    });
    return;
  }
  if (has2048) return;
  if (message.type === "cell") fallback.cell = { cw: message.cw, ch: message.ch };
  else if (message.type === "chars") fallback.chars = { rows: message.rows, cols: message.cols };
  else if (message.type === "winpx") fallback.winpx = { heightPx: message.heightPx, widthPx: message.widthPx };
  const size = sizeFromFallback();
  if (size) acceptSize(size);
}

function enableMouse() {
  if (mouseEnabled || quitting) return;
  mouseEnabled = true;
  writeOut("\x1b[?1016h\x1b[?1003h");
}

function updateHoverOverlay() {
  if (!layout) return "";
  let want = null;
  let wantX = 0;
  let wantY = 0;
  if (pointerInfo && pointerInfo.inside) {
    const ix = pointerInfo.ix;
    const iy = pointerInfo.iy;
    if (ix >= 1 && ix <= W - 2 && iy >= 1 && iy <= H - 2) {
      want = `${ix},${iy}`;
      wantX = layout.originX + ix - 1;
      wantY = layout.originY + iy - 1;
    }
  }
  if (want === hoverKey) return "";
  let out = "";
  if (hoverShown) out += DELETE_HOVER;
  hoverShown = false;
  hoverKey = null;
  if (want !== null) {
    out += placeAtPanePixel(layout, ID_HOVER, 1, wantX, wantY, 30);
    hoverShown = true;
    hoverKey = want;
  }
  return out;
}

function hoverLine() {
  if (!pointerInfo) return "HOVER  move the mouse over the graphic";
  const p = pointerInfo;
  if (!p.inside) return `HOVER  raw=(${p.px},${p.py})  outside image`;
  let line = `HOVER  img=(${p.ix},${p.iy})  region=${p.region}`;
  if (p.nearest && p.nearest.err <= NEAR_RADIUS) {
    line += `  near=${p.nearest.name} d=(${signed(p.nearest.dx)},${signed(p.nearest.dy)})`;
    if (p.nearest.err === 0) line += "  EXACT PIXEL";
  }
  return line;
}

function clickLine() {
  if (!lastClick) return "CLICK  left-click=marker  left-drag=draw pen ink";
  const c = lastClick;
  if (!c.inside) return `CLICK  #${c.n} raw=(${c.rawX},${c.rawY})  outside image`;
  let line = `CLICK  #${c.n} img=(${c.ix},${c.iy})  region=${c.region}`;
  if (c.target) {
    line += `  ${c.target} d=(${signed(c.dx)},${signed(c.dy)})  ${c.exact ? "EXACT PIXEL" : `err=${c.err}px`}`;
  } else if (c.nearest && c.nearest.err <= NEAR_RADIUS) {
    line += `  near=${c.nearest.name} d=(${signed(c.nearest.dx)},${signed(c.nearest.dy)})  MISS (outside target)`;
  } else {
    line += "  no target";
  }
  return line;
}

function eventLine() {
  if (!lastEvent) return "EVENT  waiting for mouse input";
  const e = lastEvent;
  let img = "-";
  if (layout) {
    const info = pointerInfoFor(layout, e.x, e.y);
    if (info.inside) img = `${info.ix},${info.iy}`;
  }
  return `EVENT  ${e.kind}  btn=${e.button}  code=${e.code}  mods=${e.mods}  raw=(${e.x},${e.y})  img=${img}`;
}

function penLine() {
  if (!pen.last) return `PEN    stroke #${pen.strokes}  points=${pen.points}  ink=${inkPixels}px`;
  const drawing = pen.active ? "  DRAWING" : "";
  return `PEN    stroke #${pen.strokes}  img=(${pen.last.ix},${pen.last.iy})  pts=${pen.points}  ink=${inkPixels}px${drawing}`;
}

function scrollLine() {
  const limit = Math.abs(scrollValue) === SCROLL_RANGE ? "  limit" : "";
  return `SCROLL wheel up=${counts.wheelUp} down=${counts.wheelDown} pos=${signed(scrollValue)}/${SCROLL_RANGE}${limit}`;
}

function statsLine() {
  const best = counts.bestErr === null ? "-" : `${counts.bestErr}px`;
  return `STATS  motion=${counts.motion} hover=${counts.hover} drag=${counts.drag} clicks=${counts.clicks} targets=${counts.targets} exact=${counts.exact} best=${best}`;
}

function markersLine() {
  if (markers.length === 0) return "MARKERS  none (left-click drops markers)";
  const shown = markers.slice(-6).map((marker) => `${marker.ix},${marker.iy}`).join("  ");
  const more = markers.length > 6 ? "... " : "";
  return `MARKERS  (${markers.length}) ${more}${shown}`;
}

function hoverStyle() {
  if (!pointerInfo || !pointerInfo.inside) return S.dim;
  if (pointerInfo.nearest && pointerInfo.nearest.err === 0) return S.good;
  return S.info;
}

function clickStyle() {
  if (!lastClick || !lastClick.inside) return S.dim;
  if (lastClick.exact) return S.good;
  if (lastClick.target) return S.warn;
  return S.text;
}

function penStyle() {
  return pen.active ? S.good : S.info;
}

function flushUi(immediate = false) {
  if (immediate && uiTimer) {
    clearTimeout(uiTimer);
    uiTimer = null;
  }
  if (!layout || quitting) return;
  let out = "";
  if (inkDirty) {
    inkDirty = false;
    out += transmitFrameSequence();
  }
  if (scrollDirty) {
    scrollDirty = false;
    out += transmitScrollSequence();
  }
  out += updateHoverOverlay();
  const detail = lastMode === "pen"
    ? { text: penLine(), style: penStyle() }
    : lastMode === "scroll"
      ? { text: scrollLine(), style: S.info }
      : { text: clickLine(), style: clickStyle() };
  const lines = [
    { text: hoverLine(), style: hoverStyle() },
    { text: eventLine(), style: S.text },
    detail,
    { text: statsLine(), style: S.dim },
    { text: markersLine(), style: S.dim },
  ];
  for (let i = 0; i < lines.length; i++) {
    out += drawLineRaw(layout, layout.statusTop + i, lines[i].text, lines[i].style);
  }
  writeOut(out);
}

function scheduleUi() {
  if (uiTimer || !layout || quitting) return;
  uiTimer = setTimeout(() => {
    uiTimer = null;
    flushUi();
  }, 16);
}

function buttonName(bit) {
  return bit === 0 ? "left" : bit === 1 ? "middle" : bit === 2 ? "right" : "none";
}

function modifierNames(code) {
  const names = [];
  if (code & 4) names.push("shift");
  if (code & 8) names.push("alt");
  if (code & 16) names.push("ctrl");
  return names.length ? names.join("+") : "-";
}

function updatePointer(x, y) {
  lastPointer = { x, y };
  pointerInfo = layout ? pointerInfoFor(layout, x, y) : null;
}

function recordClick(rawX, rawY) {
  counts.clicks++;
  const info = layout ? pointerInfoFor(layout, rawX, rawY) : { inside: false, nearest: null };
  const click = {
    n: counts.clicks,
    rawX, rawY,
    inside: info.inside,
    ix: info.ix, iy: info.iy,
    region: info.region,
    nearest: info.nearest,
    target: null,
    dx: 0, dy: 0, err: Infinity,
    exact: false,
  };
  if (info.inside && info.nearest) {
    const n = info.nearest;
    if (n.err <= TARGET_RADIUS) {
      click.target = n.name;
      click.dx = n.dx;
      click.dy = n.dy;
      click.err = n.err;
      click.exact = n.err === 0;
      counts.targets++;
      if (click.exact) counts.exact++;
      if (counts.bestErr === null || n.err < counts.bestErr) counts.bestErr = n.err;
    }
  }
  lastClick = click;

  if (layout && click.inside && markerPositionOk(click.ix, click.iy)) {
    markers.push({ ix: click.ix, iy: click.iy });
    if (markers.length > MARKER_LIMIT) {
      markers = markers.slice(-MARKER_LIMIT);
      nextMarkerPid = 1;
      let seq = DELETE_MARKERS;
      for (const marker of markers) seq += placeMarkerSequence(marker.ix, marker.iy);
      writeOut(seq);
    } else {
      writeOut(placeMarkerSequence(click.ix, click.iy));
    }
  }
}

function penDrag(info) {
  if (!pen.active) {
    pen.active = true;
    pen.strokes++;
    pen.segLast = null;
  }
  if (!info || !info.inside) {
    pen.segLast = null;
    gesture.pressImage = null;
    return;
  }
  const target = { ix: info.ix, iy: info.iy };
  const from = pen.segLast ?? gesture.pressImage ?? target;
  const added = drawInkLine(frameRgb, from.ix, from.iy, target.ix, target.iy);
  if (added > 0) {
    inkPixels += added;
    inkDirty = true;
  }
  pen.points++;
  pen.last = target;
  pen.segLast = target;
  gesture.pressImage = null;
}

function finishPen() {
  pen.active = false;
  pen.segLast = null;
  gesture.dragging = false;
  gesture.pressImage = null;
}

function onMouse(event) {
  if (!layout) return;
  const { code, x, y, final } = event;
  const isRelease = final === "m";
  const isMotion = (code & 32) !== 0;
  const wheel = (code & 64) !== 0;
  const low = code & 3;
  const mods = modifierNames(code);
  let kind;
  let button;

  if (isMotion) {
    counts.motion++;
    if (low === 3) {
      counts.hover++;
      kind = "hover";
      button = "none";
    } else {
      counts.drag++;
      kind = "drag";
      button = buttonName(low);
    }
  } else if (wheel) {
    kind = "wheel";
    button = (code & 1) === 0 ? "up" : "down";
  } else if (isRelease) {
    counts.release++;
    kind = "release";
    button = buttonName(low);
  } else {
    counts.press++;
    kind = "press";
    button = buttonName(low);
  }

  updatePointer(x, y);
  lastEvent = { kind, button, code, x, y, mods };

  let immediate = true;
  if (kind === "wheel") {
    if (button === "up") {
      counts.wheelUp++;
      scrollValue = Math.min(SCROLL_RANGE, scrollValue + 1);
    } else {
      counts.wheelDown++;
      scrollValue = Math.max(-SCROLL_RANGE, scrollValue - 1);
    }
    scrollRgb = makeScrollGaugeRgb(scrollValue);
    scrollDirty = true;
    lastMode = "scroll";
  } else if (kind === "press" && low === 0) {
    finishPen();
    gesture.down = true;
    gesture.pendingClick = { x, y };
    gesture.pressImage = pointerInfo && pointerInfo.inside
      ? { ix: pointerInfo.ix, iy: pointerInfo.iy }
      : null;
  } else if (kind === "drag") {
    if (low === 0 && gesture.down) {
      gesture.dragging = true;
      gesture.pendingClick = null;
      penDrag(pointerInfo);
      if (pen.strokes > 0) lastMode = "pen";
    }
    immediate = false;
  } else if (kind === "release") {
    if (gesture.down && (low === 0 || low === 3)) {
      if (gesture.dragging || pen.active) {
        finishPen();
        if (pen.strokes > 0) lastMode = "pen";
      } else if (gesture.pendingClick) {
        const pending = gesture.pendingClick;
        gesture.pendingClick = null;
        recordClick(pending.x, pending.y);
        lastMode = "click";
      }
      gesture.down = false;
      gesture.dragging = false;
      gesture.pressImage = null;
    }
  } else if (kind === "hover") {
    if (gesture.down) {
      finishPen();
      gesture.down = false;
    }
    immediate = false;
  }
  if (immediate) flushUi(true);
  else scheduleUi();
}

function clearCanvas() {
  markers = [];
  nextMarkerPid = 1;
  frameRgb.set(baseRgb);
  inkPixels = 0;
  inkDirty = true;
  scrollValue = 0;
  counts.wheelUp = 0;
  counts.wheelDown = 0;
  scrollRgb = makeScrollGaugeRgb(0);
  scrollDirty = true;
  pen.active = false;
  pen.strokes = 0;
  pen.points = 0;
  pen.last = null;
  pen.segLast = null;
  gesture.dragging = false;
  gesture.pressImage = null;
  gesture.pendingClick = null;
  lastClick = null;
  lastMode = null;
  if (!layout) return;
  writeOut(DELETE_MARKERS);
  flushUi(true);
}

function handleCsi(sequence) {
  const mouse = parseMouse(sequence);
  if (mouse) {
    onMouse(mouse);
    return;
  }
  const size = parseSize(sequence);
  if (size) handleSizeMessage(size);
}

function parseInput() {
  while (inputBuf.length > 0 && !quitting) {
    const first = inputBuf.charCodeAt(0);
    if (first === 0x1b) {
      if (inputBuf.length < 2) return;
      const second = inputBuf[1];
      if (second === "[") {
        let end = -1;
        for (let i = 2; i < inputBuf.length; i++) {
          const c = inputBuf.charCodeAt(i);
          if (c >= 0x40 && c <= 0x7e) {
            end = i;
            break;
          }
        }
        if (end < 0) {
          if (inputBuf.length > 16384) inputBuf = "";
          return;
        }
        const sequence = inputBuf.slice(0, end + 1);
        inputBuf = inputBuf.slice(end + 1);
        handleCsi(sequence);
        continue;
      }
      if (second === "]" || second === "_" || second === "P" || second === "^" || second === "X") {
        let end = -1;
        for (let i = 2; i < inputBuf.length; i++) {
          const c = inputBuf.charCodeAt(i);
          if (second === "]" && c === 0x07) {
            end = i + 1;
            break;
          }
          if (c === 0x1b && inputBuf[i + 1] === "\\") {
            end = i + 2;
            break;
          }
        }
        if (end < 0) return;
        inputBuf = inputBuf.slice(end);
        continue;
      }
      // Lone ESC or Alt+key: consume it, never treat the key as a bare command.
      inputBuf = inputBuf.slice(2);
      continue;
    }
    const ch = inputBuf[0];
    inputBuf = inputBuf.slice(1);
    if (ch === "q" || ch === "Q" || first === 0x03) {
      quit(0);
      return;
    }
    if (ch === "c" || ch === "C") clearCanvas();
  }
}

function onInput(chunk) {
  inputBuf += chunk.toString("latin1");
  parseInput();
}

function requestGeometry() {
  writeOut("\x1b[?2048h\x1b[16t\x1b[18t\x1b[14t");
}

function startup() {
  if (!process.stdin.isTTY || typeof process.stdin.setRawMode !== "function") {
    console.error("kitty-probe: run this inside a terminal pane (stdin is not a TTY).");
    process.exit(1);
  }
  process.stdin.setRawMode(true);
  rawSet = true;
  process.stdin.resume();
  process.stdin.on("data", onInput);
  process.stdin.on("end", () => quit(0));
  process.stdin.on("close", () => quit(0));
  process.stdout.on("resize", () => {
    if (!quitting) writeOut("\x1b[16t\x1b[18t\x1b[14t");
  });
  process.on("SIGINT", () => quit(0));
  process.on("SIGTERM", () => quit(0));
  process.on("uncaughtException", (error) => {
    const text = String(error && error.stack ? error.stack : error) + "\n";
    try { process.stderr.write(text); } catch { /* ignore */ }
    quit(1);
  });

  screenActive = true;
  writeOut("\x1b[?1049h\x1b[?25l\x1b[?7l" + RESET_MOUSE);
  writeOut("\x1b[2J\x1b[H");
  requestGeometry();

  startupRetryTimer = setTimeout(() => {
    startupRetryTimer = null;
    if (firstSizeSeen || quitting) return;
    requestGeometry();
  }, 900);
  startupFailTimer = setTimeout(() => {
    startupFailTimer = null;
    if (firstSizeSeen || quitting) return;
    const lines = [
      "No terminal size report (CSI 48 / XTWINOPS 14,16,18 t).",
      "Run this in sodium's native Windows client with Kitty graphics support.",
      "Press q or Ctrl+C to quit.",
    ];
    let out = "\x1b[2J\x1b[H";
    for (let i = 0; i < lines.length; i++) {
      out += `${cursorTo(i, 0)}\x1b[2K${i === 0 ? S.bad : S.text}${lines[i]}${S.reset}`;
    }
    writeOut(out);
  }, 2500);
}

startup();
