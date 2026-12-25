import { CheckIcon, Cross2Icon } from "@radix-ui/react-icons";
import type { WorkerDockGlyph as Glyph } from "./workerDockModel";

const DOT_CELLS = Array.from({ length: 9 }, (_, index) => index);

/// The worker state mark shared by the worker dock and the inline transcript
/// run: a dot grid for a live chip, a solid dot for a running row, circled
/// cross for failed, circled check for done, hollow ring for stopped.
export function WorkerGlyph({
  glyph,
  chip = false,
}: {
  glyph: Glyph;
  chip?: boolean;
}) {
  return (
    <span
      className="worker-glyph"
      data-worker-glyph={glyph}
      aria-hidden="true"
    >
      {glyph === "running" ? (
        chip ? (
          <span className="worker-glyph__dot-grid" data-worker-glyph-dot-grid>
            {DOT_CELLS.map((index) => (
              <span
                key={index}
                style={{
                  animationDelay: `${250 * (Math.floor(index / 3) + (index % 3))}ms`,
                }}
              />
            ))}
          </span>
        ) : (
          <span className="worker-glyph__dot" />
        )
      ) : glyph === "failed" ? (
        <span className="worker-glyph__mark worker-glyph__mark--failed">
          <Cross2Icon aria-hidden width={8} height={8} />
        </span>
      ) : glyph === "done" ? (
        <span className="worker-glyph__mark worker-glyph__mark--done">
          <CheckIcon aria-hidden width={8} height={8} />
        </span>
      ) : (
        <span className="worker-glyph__ring" />
      )}
    </span>
  );
}
