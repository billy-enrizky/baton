import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  QR_MAX_PAYLOAD_BYTES,
  encodeQr,
  qrSvgPath,
  qrSvgSize,
  qrVersionFor,
  type QrMatrix,
} from "../src/workspace/qr";

function fingerprint(matrix: QrMatrix): string {
  const flat = matrix.rows
    .map((row) => row.map((dark) => (dark ? "1" : "0")).join(""))
    .join("");
  return createHash("sha256").update(flat).digest("hex");
}

function formatCopyOne(matrix: QrMatrix, index: number): boolean {
  const { size, rows } = matrix;
  if (index < 6) return rows[index]![8]!;
  if (index < 8) return rows[index + 1]![8]!;
  return rows[size - 15 + index]![8]!;
}

function formatCopyTwo(matrix: QrMatrix, index: number): boolean {
  const { size, rows } = matrix;
  if (index < 8) return rows[8]![size - index - 1]!;
  if (index === 8) return rows[8]![7]!;
  return rows[8]![15 - index - 1]!;
}

/// The stored matrices were cross-checked against the npm `qrcode` package
/// (`QRCode.create(text, { errorCorrectionLevel: "L" })`) for version 1 and
/// every one of these payloads decoded back to the exact text with jsQR from a
/// 4x scaled render with a 4 module quiet zone.
describe("remote pairing QR encoder", () => {
  test("encodes the pairing link at version 4 with its verified matrix", () => {
    const matrix = encodeQr(
      "baton://connect?url=http%3A%2F%2F192.168.1.42%3A7788&code=ABCD2345",
    );
    expect(matrix.version).toBe(4);
    expect(matrix.size).toBe(33);
    expect(fingerprint(matrix)).toBe(
      "98c841f4652a0dd8bcc7ad3b5ac4c7ff7cb6c3c23ccbcfab9b8d9d2ef3dc5dbd",
    );
  });

  test("matches the reference matrix for a version 1 payload", () => {
    const matrix = encodeQr("hello");
    expect(matrix.version).toBe(1);
    expect(matrix.size).toBe(21);
    expect(fingerprint(matrix)).toBe(
      "d591b9a8e941c643b54e2fa15b632976d6484ba5875f37ef715544b1e96a7baf",
    );
  });

  test("encodes version 7 and version 10 payloads with their verified matrices", () => {
    const v7 = encodeQr("K".repeat(140));
    expect(v7.version).toBe(7);
    expect(fingerprint(v7)).toBe(
      "ffdb4d565551b261cfc21a5edf5c0791d09935e91059f58873258443bd45f2bb",
    );
    const v10 = encodeQr("I".repeat(271));
    expect(v10.version).toBe(10);
    expect(fingerprint(v10)).toBe(
      "e9d4ede50368716ab6c8d2fa1cd3fdc4cb8b359f91e3c614da8d7f81c84c6002",
    );
  });

  test("picks the smallest level L version at every byte boundary", () => {
    const boundaries: Array<[number, number]> = [
      [1, 1],
      [17, 1],
      [18, 2],
      [32, 2],
      [33, 3],
      [53, 3],
      [54, 4],
      [78, 4],
      [79, 5],
      [106, 5],
      [107, 6],
      [134, 6],
      [135, 7],
      [154, 7],
      [155, 8],
      [192, 8],
      [193, 9],
      [230, 9],
      [231, 10],
      [271, 10],
    ];
    for (const [length, version] of boundaries) {
      expect(qrVersionFor(new TextEncoder().encode("A".repeat(length)))).toBe(
        version,
      );
      const matrix = encodeQr("A".repeat(length));
      expect(matrix.version).toBe(version);
      expect(matrix.size).toBe(17 + 4 * version);
    }
    expect(QR_MAX_PAYLOAD_BYTES).toBe(271);
    expect(() => encodeQr("A".repeat(272))).toThrow(
      "Pairing link is too long to draw as a QR code",
    );
  });

  test("draws the finder patterns, timing lines, and dark module", () => {
    for (const text of ["hello", "K".repeat(140), "I".repeat(271)]) {
      const matrix = encodeQr(text);
      const { size, rows } = matrix;
      const finder = (top: number, left: number) => {
        for (let dr = 0; dr < 7; dr += 1) {
          for (let dc = 0; dc < 7; dc += 1) {
            const ring = dr === 0 || dr === 6 || dc === 0 || dc === 6;
            const core = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4;
            expect(rows[top + dr]![left + dc]).toBe(ring || core);
          }
        }
      };
      finder(0, 0);
      finder(0, size - 7);
      finder(size - 7, 0);
      for (let i = 8; i < size - 8; i += 1) {
        expect(rows[6]![i]).toBe(i % 2 === 0);
        expect(rows[i]![6]).toBe(i % 2 === 0);
      }
      expect(rows[size - 8]![8]).toBe(true);
    }
  });

  test("writes the same format information in both copies for every mask", () => {
    for (let mask = 0; mask < 8; mask += 1) {
      const matrix = encodeQr("hello", { mask });
      for (let index = 0; index < 15; index += 1) {
        expect(formatCopyOne(matrix, index)).toBe(formatCopyTwo(matrix, index));
      }
      expect(new Set(
        Array.from({ length: 15 }, (_, index) => formatCopyOne(matrix, index)),
      ).size).toBeGreaterThan(1);
    }
  });

  test("renders one SVG path whose runs reproduce every dark module", () => {
    const matrix = encodeQr(
      "baton://connect?url=http%3A%2F%2F192.168.1.42%3A7788&code=ABCD2345",
    );
    const border = 4;
    const path = qrSvgPath(matrix, border);
    expect(qrSvgSize(matrix, border)).toBe(matrix.size + border * 2);
    const painted = new Set<string>();
    for (const run of path.matchAll(/M(\d+) (\d+)h(\d+)v1h-\d+z/g)) {
      const x = Number(run[1]);
      const y = Number(run[2]);
      const length = Number(run[3]);
      for (let i = 0; i < length; i += 1) painted.add(`${x + i},${y}`);
    }
    let dark = 0;
    for (let row = 0; row < matrix.size; row += 1) {
      for (let col = 0; col < matrix.size; col += 1) {
        if (!matrix.rows[row]![col]) continue;
        dark += 1;
        expect(painted.has(`${col + border},${row + border}`)).toBe(true);
      }
    }
    expect(painted.size).toBe(dark);
    expect(painted.has("0,0")).toBe(false);
  });
});
