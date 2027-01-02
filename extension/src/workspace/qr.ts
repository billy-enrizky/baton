/// A small QR Code encoder for the pairing URL that the Remote access panel
/// draws in the page. It is byte mode only, error correction level L, and
/// versions 1 through 10 (up to 271 UTF-8 bytes), which covers every
/// `baton://connect?url=...&code=...` payload. The encoder is pure TypeScript
/// and returns module rows, so the panel renders a plain `<svg>` path under
/// the MV3 content security policy without loading a library or a network
/// request.

export type QrMatrix = {
  version: number;
  size: number;
  /// Row-major modules, `true` for dark. `size` is `17 + 4 * version`.
  rows: boolean[][];
};

export type QrErrorCorrectionLevel = "L";

const MAX_VERSION = 10;

/// Error correction level L data codewords by version (index 0 unused).
const DATA_CODEWORDS: readonly number[] = [
  0, 19, 34, 55, 80, 108, 136, 156, 194, 232, 274,
];

/// Error correction level L EC codewords per block by version.
const EC_CODEWORDS_PER_BLOCK: readonly number[] = [
  0, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18,
];

/// Error correction level L block layout: [group1 blocks, group2 blocks].
/// Group 1 blocks hold `floor(dataCodewords / blocks)` data codewords and
/// group 2 blocks hold one more.
const BLOCK_LAYOUT: readonly (readonly [number, number])[] = [
  [0, 0],
  [1, 0],
  [1, 0],
  [1, 0],
  [1, 0],
  [1, 0],
  [2, 0],
  [2, 0],
  [2, 0],
  [2, 0],
  [2, 2],
];

/// Alignment pattern center coordinates by version (empty for version 1).
const ALIGNMENT_CENTERS: readonly (readonly number[])[] = [
  [],
  [],
  [6, 18],
  [6, 22],
  [6, 26],
  [6, 30],
  [6, 34],
  [6, 22, 38],
  [6, 24, 42],
  [6, 26, 46],
  [6, 28, 50],
];

/// Remainder bits appended after the interleaved codewords by version.
const REMAINDER_BITS: readonly number[] = [
  0, 0, 7, 7, 7, 7, 7, 0, 0, 0, 0,
];

export const QR_MAX_PAYLOAD_BYTES = 271;

const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);

{
  let x = 1;
  for (let i = 0; i < 255; i += 1) {
    GF_EXP[i] = x;
    GF_LOG[x] = i;
    x <<= 1;
    if ((x & 0x100) !== 0) x ^= 0x11d;
  }
  for (let i = 255; i < 512; i += 1) {
    GF_EXP[i] = GF_EXP[i - 255] ?? 0;
  }
}

function gfMultiply(a: number, b: number): number {
  if (a === 0 || b === 0) return 0;
  return GF_EXP[(GF_LOG[a] ?? 0) + (GF_LOG[b] ?? 0)] ?? 0;
}

/// Reed-Solomon generator polynomial of the requested degree, high degree
/// first with a leading 1.
function rsGenerator(degree: number): number[] {
  let generator = [1];
  for (let i = 0; i < degree; i += 1) {
    const factor = GF_EXP[i] ?? 0;
    const next = Array.from({ length: generator.length + 1 }, () => 0);
    for (let j = 0; j < generator.length; j += 1) {
      const coefficient = generator[j] ?? 0;
      next[j] = (next[j] ?? 0) ^ coefficient;
      next[j + 1] = (next[j + 1] ?? 0) ^ gfMultiply(coefficient, factor);
    }
    generator = next;
  }
  return generator;
}

/// The `degree` error correction codewords for one data block.
function rsRemainder(data: readonly number[], generator: readonly number[]): number[] {
  const degree = generator.length - 1;
  const remainder = Array.from({ length: degree }, () => 0);
  for (const byte of data) {
    const factor = byte ^ (remainder[0] ?? 0);
    remainder.shift();
    remainder.push(0);
    for (let j = 0; j < degree; j += 1) {
      remainder[j] = (remainder[j] ?? 0) ^ gfMultiply(factor, generator[j + 1] ?? 0);
    }
  }
  return remainder;
}

class BitBuffer {
  private bits: number[] = [];

  get length(): number {
    return this.bits.length;
  }

  push(value: number, width: number): void {
    for (let i = width - 1; i >= 0; i -= 1) {
      this.bits.push((value >>> i) & 1);
    }
  }

  /// Pads with zeros to the next byte boundary and returns the bytes.
  toBytes(): number[] {
    while (this.bits.length % 8 !== 0) this.bits.push(0);
    const bytes: number[] = [];
    for (let i = 0; i < this.bits.length; i += 8) {
      let byte = 0;
      for (let j = 0; j < 8; j += 1) {
        byte = (byte << 1) | (this.bits[i + j] ?? 0);
      }
      bytes.push(byte);
    }
    return bytes;
  }
}

/// Picks the smallest version that fits the UTF-8 payload in byte mode.
export function qrVersionFor(payload: Uint8Array): number {
  for (let version = 1; version <= MAX_VERSION; version += 1) {
    const countBits = version <= 9 ? 8 : 16;
    const needed = 4 + countBits + payload.length * 8;
    if (needed <= (DATA_CODEWORDS[version] ?? 0) * 8) return version;
  }
  throw new Error("Pairing link is too long to draw as a QR code");
}

/// The data codewords for `payload` at `version`, with terminator and pad
/// bytes, in the order the interleaver consumes them.
function buildDataCodewords(payload: Uint8Array, version: number): number[] {
  const capacity = DATA_CODEWORDS[version] ?? 0;
  const buffer = new BitBuffer();
  buffer.push(0b0100, 4);
  buffer.push(payload.length, version <= 9 ? 8 : 16);
  for (const byte of payload) buffer.push(byte, 8);
  const remaining = capacity * 8 - buffer.length;
  if (remaining < 0) throw new Error("Pairing link is too long to draw as a QR code");
  buffer.push(0, Math.min(4, remaining));
  const bytes = buffer.toBytes();
  let pad = 0;
  while (bytes.length < capacity) {
    bytes.push(pad % 2 === 0 ? 0xec : 0x11);
    pad += 1;
  }
  return bytes;
}

/// Splits the data codewords into RS blocks and interleaves data and EC
/// codewords the way the symbol expects.
function interleaveCodewords(data: readonly number[], version: number): number[] {
  const [group1, group2] = BLOCK_LAYOUT[version] ?? [1, 0];
  const totalBlocks = group1 + group2;
  const ecPerBlock = EC_CODEWORDS_PER_BLOCK[version] ?? 0;
  const shortBlockLength = Math.floor((DATA_CODEWORDS[version] ?? 0) / totalBlocks);
  const blocks: number[][] = [];
  let offset = 0;
  for (let block = 0; block < totalBlocks; block += 1) {
    const length = block < group1 ? shortBlockLength : shortBlockLength + 1;
    blocks.push(data.slice(offset, offset + length));
    offset += length;
  }
  const generator = rsGenerator(ecPerBlock);
  const ecBlocks = blocks.map((block) => rsRemainder(block, generator));
  const out: number[] = [];
  const longest = shortBlockLength + (group2 > 0 ? 1 : 0);
  for (let i = 0; i < longest; i += 1) {
    for (const block of blocks) {
      const byte = block[i];
      if (byte !== undefined) out.push(byte);
    }
  }
  for (let i = 0; i < ecPerBlock; i += 1) {
    for (const block of ecBlocks) out.push(block[i] ?? 0);
  }
  return out;
}

type Grid = {
  size: number;
  modules: boolean[][];
  isFunction: boolean[][];
};

function emptyGrid(size: number): Grid {
  return {
    size,
    modules: Array.from({ length: size }, () =>
      Array.from({ length: size }, () => false),
    ),
    isFunction: Array.from({ length: size }, () =>
      Array.from({ length: size }, () => false),
    ),
  };
}

function setFunction(grid: Grid, row: number, col: number, dark: boolean): void {
  const { size } = grid;
  if (row < 0 || row >= size || col < 0 || col >= size) return;
  grid.modules[row]![col] = dark;
  grid.isFunction[row]![col] = true;
}

function drawFinder(grid: Grid, top: number, left: number): void {
  for (let dr = -1; dr <= 7; dr += 1) {
    for (let dc = -1; dc <= 7; dc += 1) {
      const onRing = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6;
      const border = onRing && (dr === 0 || dr === 6 || dc === 0 || dc === 6);
      const core = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4;
      setFunction(grid, top + dr, left + dc, border || core);
    }
  }
}

function drawAlignment(grid: Grid, centerRow: number, centerCol: number): void {
  for (let dr = -2; dr <= 2; dr += 1) {
    for (let dc = -2; dc <= 2; dc += 1) {
      const distance = Math.max(Math.abs(dr), Math.abs(dc));
      setFunction(grid, centerRow + dr, centerCol + dc, distance !== 1);
    }
  }
}

function drawFunctionPatterns(grid: Grid, version: number): void {
  const { size } = grid;
  drawFinder(grid, 0, 0);
  drawFinder(grid, 0, size - 7);
  drawFinder(grid, size - 7, 0);
  for (let i = 8; i < size - 8; i += 1) {
    const dark = i % 2 === 0;
    setFunction(grid, 6, i, dark);
    setFunction(grid, i, 6, dark);
  }
  const centers = ALIGNMENT_CENTERS[version] ?? [];
  const last = centers.length - 1;
  for (let i = 0; i < centers.length; i += 1) {
    for (let j = 0; j < centers.length; j += 1) {
      if ((i === 0 && j === 0) || (i === 0 && j === last) || (i === last && j === 0)) {
        continue;
      }
      drawAlignment(grid, centers[i]!, centers[j]!);
    }
  }
  // Reserve the format information areas and the dark module, so data cells
  // skip them before the mask is chosen.
  for (let i = 0; i <= 8; i += 1) {
    if (i === 6) continue;
    setFunction(grid, 8, i, false);
    setFunction(grid, i, 8, false);
  }
  for (let i = 0; i < 8; i += 1) {
    setFunction(grid, 8, size - 1 - i, false);
    setFunction(grid, size - 1 - i, 8, false);
  }
  setFunction(grid, size - 8, 8, true);
  if (version >= 7) {
    for (let i = 0; i < 18; i += 1) {
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      setFunction(grid, a, b, false);
      setFunction(grid, b, a, false);
    }
  }
}

function drawCodewords(grid: Grid, codewords: readonly number[], version: number): void {
  const { size } = grid;
  const totalBits = codewords.length * 8 + (REMAINDER_BITS[version] ?? 0);
  let bitIndex = 0;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    const upward = ((right + 1) & 2) === 0;
    for (let vert = 0; vert < size; vert += 1) {
      const row = upward ? size - 1 - vert : vert;
      for (let j = 0; j < 2; j += 1) {
        const col = right - j;
        if (grid.isFunction[row]![col]) continue;
        if (bitIndex < totalBits) {
          const byte = codewords[bitIndex >>> 3] ?? 0;
          grid.modules[row]![col] = ((byte >>> (7 - (bitIndex & 7))) & 1) === 1;
          bitIndex += 1;
        } else {
          grid.modules[row]![col] = false;
        }
      }
    }
  }
}

function maskApplies(mask: number, row: number, col: number): boolean {
  switch (mask) {
    case 0:
      return (row + col) % 2 === 0;
    case 1:
      return row % 2 === 0;
    case 2:
      return col % 3 === 0;
    case 3:
      return (row + col) % 3 === 0;
    case 4:
      return (Math.floor(row / 2) + Math.floor(col / 3)) % 2 === 0;
    case 5:
      return ((row * col) % 2) + ((row * col) % 3) === 0;
    case 6:
      return (((row * col) % 2) + ((row * col) % 3)) % 2 === 0;
    case 7:
      return (((row + col) % 2) + ((row * col) % 3)) % 2 === 0;
    default:
      return false;
  }
}

function applyMask(grid: Grid, mask: number): void {
  const { size, modules, isFunction } = grid;
  for (let row = 0; row < size; row += 1) {
    for (let col = 0; col < size; col += 1) {
      if (isFunction[row]![col]) continue;
      if (maskApplies(mask, row, col)) {
        modules[row]![col] = !modules[row]![col];
      }
    }
  }
}

function formatBits(mask: number): number {
  // Error correction level L has format indicator 01.
  const data = (0b01 << 3) | mask;
  let rem = data;
  for (let i = 0; i < 10; i += 1) {
    rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
  }
  return ((data << 10) | rem) ^ 0x5412;
}

function drawFormat(grid: Grid, mask: number): void {
  const { size } = grid;
  const bits = formatBits(mask);
  const bit = (index: number) => ((bits >>> index) & 1) === 1;
  for (let i = 0; i < 15; i += 1) {
    const dark = bit(i);
    // Vertical strip beside the top-left finder, then the bottom-left copy.
    if (i < 6) setFunction(grid, i, 8, dark);
    else if (i < 8) setFunction(grid, i + 1, 8, dark);
    else setFunction(grid, size - 15 + i, 8, dark);
    // Horizontal strip beside the top-left finder, then the top-right copy.
    if (i < 8) setFunction(grid, 8, size - i - 1, dark);
    else if (i === 8) setFunction(grid, 8, 7, dark);
    else setFunction(grid, 8, 15 - i - 1, dark);
  }
  setFunction(grid, size - 8, 8, true);
}

function drawVersion(grid: Grid, version: number): void {
  if (version < 7) return;
  const { size } = grid;
  let rem = version;
  for (let i = 0; i < 12; i += 1) {
    rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25);
  }
  const bits = (version << 12) | rem;
  for (let i = 0; i < 18; i += 1) {
    const bit = ((bits >>> i) & 1) === 1;
    const a = size - 11 + (i % 3);
    const b = Math.floor(i / 3);
    setFunction(grid, a, b, bit);
    setFunction(grid, b, a, bit);
  }
}

/// Runs of same-colour modules along one line score 3 for the first five and
/// one for every further module.
function linePenalty(line: readonly boolean[]): number {
  let score = 0;
  let run = 1;
  for (let i = 1; i < line.length; i += 1) {
    if (line[i] === line[i - 1]) {
      run += 1;
    } else {
      if (run >= 5) score += 3 + (run - 5);
      run = 1;
    }
  }
  if (run >= 5) score += 3 + (run - 5);
  return score;
}

/// The 1:1:3:1:1 finder-like pattern with four light modules on either side
/// scores 40. Out-of-symbol modules count as light.
function finderPenalty(line: readonly boolean[]): number {
  const pattern = [true, false, true, true, true, false, true];
  const light = (index: number) => index < 0 || index >= line.length || !line[index];
  let score = 0;
  for (let start = 0; start <= line.length - pattern.length; start += 1) {
    let match = true;
    for (let i = 0; i < pattern.length; i += 1) {
      if (line[start + i] !== pattern[i]) {
        match = false;
        break;
      }
    }
    if (!match) continue;
    let before = true;
    for (let i = 1; i <= 4; i += 1) {
      if (!light(start - i)) before = false;
    }
    let after = true;
    for (let i = 0; i < 4; i += 1) {
      if (!light(start + pattern.length + i)) after = false;
    }
    if (before || after) score += 40;
  }
  return score;
}

function penaltyScore(grid: Grid): number {
  const { size, modules } = grid;
  let score = 0;
  const columns: boolean[][] = Array.from({ length: size }, () =>
    Array.from({ length: size }, () => false),
  );
  for (let row = 0; row < size; row += 1) {
    const line = modules[row]!;
    score += linePenalty(line) + finderPenalty(line);
    for (let col = 0; col < size; col += 1) {
      columns[col]![row] = line[col]!;
    }
  }
  for (const column of columns) {
    score += linePenalty(column) + finderPenalty(column);
  }
  let dark = 0;
  for (let row = 0; row < size; row += 1) {
    for (let col = 0; col < size; col += 1) {
      if (modules[row]![col]) dark += 1;
      if (row + 1 >= size || col + 1 >= size) continue;
      const color = modules[row]![col];
      if (
        color === modules[row]![col + 1] &&
        color === modules[row + 1]![col] &&
        color === modules[row + 1]![col + 1]
      ) {
        score += 3;
      }
    }
  }
  const total = size * size;
  score += Math.floor(Math.abs((dark * 100) / total - 50) / 5) * 10;
  return score;
}

function cloneGrid(grid: Grid): Grid {
  return {
    size: grid.size,
    modules: grid.modules.map((row) => [...row]),
    isFunction: grid.isFunction.map((row) => [...row]),
  };
}

/// Encodes `text` as a QR Code at error correction level L and returns the
/// module rows for drawing. Throws when the payload does not fit version 10.
export function encodeQr(text: string, options: { mask?: number } = {}): QrMatrix {
  const payload = new TextEncoder().encode(text);
  if (payload.length > QR_MAX_PAYLOAD_BYTES) {
    throw new Error("Pairing link is too long to draw as a QR code");
  }
  const version = qrVersionFor(payload);
  const size = 17 + 4 * version;
  const codewords = interleaveCodewords(buildDataCodewords(payload, version), version);
  const base = emptyGrid(size);
  drawFunctionPatterns(base, version);
  drawCodewords(base, codewords, version);
  if (options.mask !== undefined) {
    applyMask(base, options.mask);
    drawFormat(base, options.mask);
    drawVersion(base, version);
    return { version, size, rows: base.modules.map((row) => [...row]) };
  }
  let best: Grid | null = null;
  let bestScore = Infinity;
  for (let mask = 0; mask < 8; mask += 1) {
    const candidate = cloneGrid(base);
    applyMask(candidate, mask);
    drawFormat(candidate, mask);
    drawVersion(candidate, version);
    const score = penaltyScore(candidate);
    if (score < bestScore) {
      best = candidate;
      bestScore = score;
    }
  }
  const grid = best ?? base;
  return { version, size, rows: grid.modules.map((row) => [...row]) };
}

/// Builds one SVG path string for the dark modules with a quiet zone of
/// `border` modules on every side. The path draws horizontal runs of dark
/// modules, so the panel needs a single `<path>` element.
export function qrSvgPath(matrix: QrMatrix, border = 4): string {
  const parts: string[] = [];
  for (let row = 0; row < matrix.size; row += 1) {
    const line = matrix.rows[row]!;
    let col = 0;
    while (col < matrix.size) {
      if (!line[col]) {
        col += 1;
        continue;
      }
      let run = 1;
      while (col + run < matrix.size && line[col + run]) run += 1;
      parts.push(`M${col + border} ${row + border}h${run}v1h-${run}z`);
      col += run;
    }
  }
  return parts.join("");
}

/// The view box side for `matrix` with the quiet zone on both sides.
export function qrSvgSize(matrix: QrMatrix, border = 4): number {
  return matrix.size + border * 2;
}
