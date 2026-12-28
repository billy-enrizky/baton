/// Reading anchor for the page-scrolled transcript. When the reader has
/// scrolled away from the end, the first visible row keeps its viewport offset
/// as rows above it change height, even when the browser's native scroll
/// anchoring is unavailable.

export type ScrollAnchor = {
  key: string;
  top: number;
};

export type RowBox = {
  key: string;
  top: number;
  bottom: number;
};

export function firstVisibleAnchor(rows: readonly RowBox[]): ScrollAnchor | null {
  for (const row of rows) {
    if (row.bottom > 0) return { key: row.key, top: row.top };
  }
  return null;
}

export function anchorDelta(anchor: ScrollAnchor, currentTop: number): number {
  return currentTop - anchor.top;
}
