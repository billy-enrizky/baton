import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { FileViewer } from "../src/workspace/FileViewer";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
  url: "https://example.test",
});
const previous = { window: globalThis.window, document: globalThis.document };
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterAll(() => {
  Object.assign(globalThis, previous);
});

const pngDataUrl =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

function click(element: Element) {
  element.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
}

function event(element: Element, type: string) {
  element.dispatchEvent(new dom.window.Event(type, { bubbles: true }));
}

describe("file viewer media previews", () => {
  test("renders a CSV table by default and toggles the raw source", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <FileViewer
          preview={{
            path: "reports/people.csv",
            kind: "text",
            text: 'name,role\nAda,"Engineer, lead"\n',
            truncated: false,
          }}
          onClose={() => {}}
          onReload={() => {}}
        />,
      );
    });
    expect(document.querySelector("[data-file-table]")).not.toBeNull();
    expect(document.querySelector("[data-file-meta]")?.textContent).toBe("1 row");
    expect(
      [...document.querySelectorAll("[data-file-table] thead th")].map((cell) =>
        cell.textContent?.trim(),
      ),
    ).toEqual(["#", "name", "role"]);
    expect(
      [...document.querySelectorAll("[data-file-table] tbody td")].map((cell) =>
        cell.textContent?.trim(),
      ),
    ).toEqual(["Ada", "Engineer, lead"]);

    const toggle = document.querySelector<HTMLButtonElement>(
      '[data-action="file-table-toggle"]',
    )!;
    await act(async () => click(toggle));
    expect(document.querySelector("[data-file-table]")).toBeNull();
    expect(document.querySelector("[data-file-lines]")?.textContent).toContain(
      "name,role",
    );
    await act(async () => click(toggle));
    expect(document.querySelector("[data-file-table]")).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("renders an image, shows its loading spinner, and opens the full-window viewer", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <FileViewer
          preview={{
            path: "assets/pixel.png",
            kind: "image",
            mime_type: "image/png",
            data_url: pngDataUrl,
            width: 120,
            height: 64,
            bytes: 2048,
            truncated: false,
          }}
          onClose={() => {}}
          onReload={() => {}}
        />,
      );
    });
    const image = document.querySelector<HTMLImageElement>("[data-file-image] img")!;
    expect(image.getAttribute("src")).toBe(pngDataUrl);
    expect(image.getAttribute("alt")).toBe("assets/pixel.png");
    expect(document.querySelector("[data-file-meta]")?.textContent).toBe("120 × 64");
    expect(document.querySelector('[data-action="file-copy"]')).toBeNull();
    expect(document.querySelector("[data-file-image] [data-spinner]")).not.toBeNull();

    await act(async () => event(image, "load"));
    expect(document.querySelector("[data-file-image] [data-spinner]")).toBeNull();
    expect(image.classList.contains("file-viewer__image--loading")).toBe(false);

    const expand = document.querySelector<HTMLButtonElement>(
      '[data-action="file-image-expand"]',
    )!;
    expand.focus();
    await act(async () => click(expand));
    const dialog = document.querySelector<HTMLElement>("[data-image-viewer]");
    expect(dialog).not.toBeNull();
    expect(dialog?.getAttribute("role")).toBe("dialog");
    expect(document.querySelector("[data-image-title]")?.textContent).toBe("pixel.png");
    expect(document.querySelector("[data-image-zoom]")?.textContent).toBe("100%");
    const frame = document.querySelector<HTMLElement>("[data-image-frame]")!;
    expect(frame.style.width).toBe("120px");
    expect(frame.style.height).toBe("64px");
    expect(document.activeElement).toBe(dialog);

    await act(async () => {
      dialog!.dispatchEvent(
        new dom.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
      );
    });
    expect(document.querySelector("[data-image-viewer]")).toBeNull();
    expect(document.activeElement).toBe(expand);
    await act(async () => root.unmount());
  });

  test("shows a clean notice for an image over the preview cap", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <FileViewer
          preview={{
            path: "assets/photo.jpg",
            kind: "image",
            mime_type: "image/jpeg",
            width: 4000,
            height: 3000,
            bytes: 2_500_000,
            truncated: true,
          }}
          onClose={() => {}}
          onReload={() => {}}
        />,
      );
    });
    const notice = document.querySelector("[data-file-notice]")?.textContent ?? "";
    expect(notice).toContain("Preview limited to 512 KB or 64 million pixels.");
    expect(notice).toContain("4000 × 3000");
    expect(notice).toContain("2.4 MB");
    expect(document.querySelector("[data-file-image] img")).toBeNull();
    expect(document.querySelector('[data-action="file-image-expand"]')).toBeNull();
    await act(async () => root.unmount());
  });

  test("reloading a loaded image keeps it visible while the request is busy", async () => {
    const root = createRoot(document.getElementById("root")!);
    const render = (busy: boolean) => (
      <FileViewer
        preview={{
          path: "assets/pixel.png",
          kind: "image",
          mime_type: "image/png",
          data_url: pngDataUrl,
          width: 120,
          height: 64,
          bytes: 2048,
          truncated: false,
        }}
        busy={busy}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () => root.render(render(false)));
    const image = document.querySelector<HTMLImageElement>("[data-file-image] img")!;
    await act(async () => event(image, "load"));
    expect(document.querySelector("[data-file-image] [data-spinner]")).toBeNull();

    await act(async () => click(document.querySelector<HTMLButtonElement>('[data-action="file-reload"]')!));
    await act(async () => root.render(render(true)));
    expect(document.querySelector("[data-file-image] img")).toBe(image);
    expect(image.classList.contains("file-viewer__image--loading")).toBe(false);
    expect(document.querySelector("[data-file-image] [data-spinner]")).toBeNull();
    expect(
      document.querySelector('[data-action="file-reload"] [data-spinner]'),
    ).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("retries image loading after a decode failure and shows the busy spinner on reload", async () => {
    const root = createRoot(document.getElementById("root")!);
    const render = (busy: boolean) => (
      <FileViewer
        preview={{
          path: "assets/pixel.png",
          kind: "image",
          mime_type: "image/png",
          data_url: pngDataUrl,
          width: 120,
          height: 64,
          bytes: 2048,
          truncated: false,
        }}
        busy={busy}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () => root.render(render(false)));
    const image = document.querySelector<HTMLImageElement>("[data-file-image] img")!;
    await act(async () => event(image, "error"));
    expect(document.querySelector(".file-viewer__state")?.textContent).toContain(
      "Couldn't load this image.",
    );

    const reload = document.querySelector<HTMLButtonElement>('[data-action="file-reload"]')!;
    await act(async () => click(reload));
    const retried = document.querySelector<HTMLImageElement>("[data-file-image] img");
    expect(retried).not.toBeNull();
    expect(retried).not.toBe(image);
    expect(document.querySelector("[data-file-image] [data-spinner]")).not.toBeNull();

    await act(async () => root.render(render(true)));
    expect(
      document.querySelector('[data-action="file-reload"] [data-spinner]'),
    ).not.toBeNull();
    expect(document.querySelector('[data-action="file-reload"]')?.getAttribute("aria-busy")).toBe(
      "true",
    );
    await act(async () => root.unmount());
  });
});
