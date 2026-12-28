/// Reading anchor for the page-scrolled transcript. When the reader has
/// scrolled away from the end, the first visible row keeps its viewport offset
/// as rows above it change height, even when the browser's native scroll
/// anchoring is unavailable.

export type ScrollAnchor = {
  key: string;
  top: number;
  /// Window scroll position the anchor was read at.
  scrollTop: number;
};

export type RowBox = {
  key: string;
  top: number;
  bottom: number;
};

export function firstVisibleAnchor(
  rows: readonly RowBox[],
  scrollTop: number,
): ScrollAnchor | null {
  for (const row of rows) {
    if (row.bottom > 0) return { key: row.key, top: row.top, scrollTop };
  }
  return null;
}

export function anchorDelta(anchor: ScrollAnchor, currentTop: number): number {
  return currentTop - anchor.top;
}

/// True while the window has moved since the anchor was read. Restoring a
/// stale anchor would cancel the scroll in flight, so the next scroll event
/// re-reads it instead.
export function anchorStaleForScroll(
  anchor: ScrollAnchor,
  scrollTop: number,
): boolean {
  return Math.abs(scrollTop - anchor.scrollTop) > 0.5;
}
