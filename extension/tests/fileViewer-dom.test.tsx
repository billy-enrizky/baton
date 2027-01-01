import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { FileViewer } from "../src/workspace/FileViewer";
import type { FileEditorView } from "../src/workspace/fileEdit";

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

const editorDefaults: FileEditorView = {
  editable: false,
  deletable: false,
  editing: false,
  saving: false,
  saveError: false,
  confirmingDelete: false,
  deleting: false,
  deleteError: false,
  busy: false,
  draft: "",
  error: null,
};

const editorHandlers = {
  onEdit: () => {},
  onDraftChange: () => {},
  onCancelEdit: () => {},
  onSave: () => {},
  onPromptDelete: () => {},
  onCancelDelete: () => {},
  onConfirmDelete: () => {},
};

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
          editor={editorDefaults}
          {...editorHandlers}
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
          editor={editorDefaults}
          {...editorHandlers}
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
          editor={editorDefaults}
          {...editorHandlers}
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
          editor={editorDefaults}
          {...editorHandlers}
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
          editor={editorDefaults}
          {...editorHandlers}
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

describe("file viewer editing and delete controls", () => {
  const withEditor = (overrides: Partial<typeof editorDefaults>) => ({
    ...editorDefaults,
    ...overrides,
  });

  test("shows Edit and Delete only when the preview has a revision", async () => {
    const root = createRoot(document.getElementById("root")!);
    const render = (editable: boolean, deletable: boolean) => (
      <FileViewer
        preview={{
          path: "notes.txt",
          kind: "text",
          text: "one\n",
          truncated: false,
          sha256: "a".repeat(64),
          editable,
        }}
        editor={withEditor({ editable, deletable })}
        {...editorHandlers}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () => root.render(render(false, false)));
    expect(document.querySelector('[data-action="file-edit"]')).toBeNull();
    expect(document.querySelector('[data-action="file-delete"]')).toBeNull();

    await act(async () => root.render(render(true, true)));
    expect(document.querySelector('[data-action="file-edit"]')).not.toBeNull();
    expect(document.querySelector('[data-action="file-delete"]')).not.toBeNull();
    expect(document.querySelector('[data-action="file-reload"]')).not.toBeNull();

    await act(async () =>
      root.render(
        <FileViewer
          preview={{
            path: "pixel.png",
            kind: "image",
            mime_type: "image/png",
            data_url: pngDataUrl,
            width: 120,
            height: 64,
            bytes: 2048,
            truncated: false,
            sha256: "b".repeat(64),
          }}
          editor={withEditor({ editable: false, deletable: true })}
          {...editorHandlers}
          onClose={() => {}}
          onReload={() => {}}
        />,
      ),
    );
    expect(document.querySelector('[data-action="file-edit"]')).toBeNull();
    expect(document.querySelector('[data-action="file-delete"]')).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("shows the textarea, Save, Cancel, and the saving spinner", async () => {
    const root = createRoot(document.getElementById("root")!);
    const render = (saving: boolean) => (
      <FileViewer
        preview={{
          path: "notes.txt",
          kind: "text",
          text: "one\n",
          truncated: false,
          sha256: "a".repeat(64),
          editable: true,
        }}
        editor={withEditor({
          editable: true,
          deletable: true,
          editing: true,
          saving,
          draft: "two\n",
        })}
        {...editorHandlers}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () => root.render(render(false)));
    const textarea = document.querySelector<HTMLTextAreaElement>("[data-file-editor]")!;
    expect(textarea.value).toBe("two\n");
    expect(textarea.disabled).toBe(false);
    expect(document.querySelector('[data-action="file-edit-cancel"]')).not.toBeNull();
    expect(document.querySelector('[data-action="file-edit-save"]')?.textContent).toBe("Save");
    expect(document.querySelector('[data-action="file-edit"]')).toBeNull();
    expect(document.querySelector('[data-action="file-delete"]')).toBeNull();
    expect(document.querySelector('[data-action="file-preview-close"]')).toBeNull();
    expect(document.querySelector("[data-file-meta]")?.textContent).toBe("1 line");

    await act(async () => root.render(render(true)));
    const save = document.querySelector<HTMLButtonElement>('[data-action="file-edit-save"]')!;
    expect(save.disabled).toBe(true);
    expect(save.getAttribute("aria-busy")).toBe("true");
    expect(save.textContent).toContain("Saving...");
    expect(save.querySelector("[data-spinner]")).not.toBeNull();
    expect(document.querySelector<HTMLTextAreaElement>("[data-file-editor]")?.disabled).toBe(true);
    expect(document.querySelector<HTMLButtonElement>('[data-action="file-edit-cancel"]')?.disabled).toBe(
      true,
    );
    await act(async () => root.unmount());
  });

  test("shows the save error inline with a Reload file action", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <FileViewer
          preview={{
            path: "notes.txt",
            kind: "text",
            text: "one\n",
            truncated: false,
            sha256: "a".repeat(64),
            editable: true,
          }}
          editor={withEditor({
            editable: true,
            deletable: true,
            editing: true,
            saveError: true,
            error: "this file changed on disk since it was opened",
            draft: "two\n",
          })}
          {...editorHandlers}
          onClose={() => {}}
          onReload={() => {}}
        />,
      );
    });
    const error = document.querySelector("[data-file-edit-error]");
    expect(error?.textContent).toContain("this file changed on disk since it was opened");
    expect(error?.querySelector('[data-action="file-edit-reload"]')?.textContent).toBe("Reload file");
    expect(document.querySelector<HTMLTextAreaElement>("[data-file-editor]")?.value).toBe("two\n");
    await act(async () => root.unmount());
  });

  test("asks to confirm a delete, shows the deleting spinner, and keeps the preview on error", async () => {
    const root = createRoot(document.getElementById("root")!);
    const render = (overrides: Partial<typeof editorDefaults>) => (
      <FileViewer
        preview={{
          path: "notes.txt",
          kind: "text",
          text: "one\n",
          truncated: false,
          sha256: "a".repeat(64),
          editable: true,
        }}
        editor={withEditor({ editable: true, deletable: true, ...overrides })}
        {...editorHandlers}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () => root.render(render({ confirmingDelete: true })));
    expect(document.querySelector(".file-viewer__confirm-text")?.textContent).toBe(
      "Delete this file?",
    );
    expect(document.querySelector('[data-action="file-delete-confirm"]')?.textContent).toBe(
      "Delete",
    );
    expect(document.querySelector('[data-action="file-delete-cancel"]')).not.toBeNull();
    expect(document.querySelector('[data-action="file-delete"]')).toBeNull();

    await act(async () => root.render(render({ deleting: true })));
    const confirm = document.querySelector<HTMLButtonElement>(
      '[data-action="file-delete-confirm"]',
    )!;
    expect(confirm.disabled).toBe(true);
    expect(confirm.textContent).toContain("Deleting...");
    expect(confirm.querySelector("[data-spinner]")).not.toBeNull();
    expect(document.querySelector<HTMLButtonElement>('[data-action="file-delete-cancel"]')?.disabled).toBe(
      true,
    );

    await act(async () =>
      root.render(
        render({ deleteError: true, error: "this file changed on disk since it was opened" }),
      ),
    );
    expect(document.querySelector("[data-file-delete-error]")?.textContent).toContain(
      "this file changed on disk since it was opened",
    );
    expect(document.querySelector('[data-action="file-delete-confirm"]')?.textContent).toBe(
      "Delete",
    );
    await act(async () => root.unmount());
  });
});

describe("file viewer pdf and notebook previews", () => {
  test("renders a PDF in an iframe and explains a truncated PDF", async () => {
    const root = createRoot(document.getElementById("root")!);
    const render = (preview: Parameters<typeof FileViewer>[0]["preview"]) => (
      <FileViewer
        preview={preview}
        editor={editorDefaults}
        {...editorHandlers}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () =>
      root.render(
        render({
          path: "docs/report.pdf",
          kind: "pdf",
          mime_type: "application/pdf",
          data_url: "data:application/pdf;base64,JVBERi0=",
          bytes: 2048,
          truncated: false,
        }),
      ),
    );
    const frame = document.querySelector<HTMLIFrameElement>("[data-file-pdf]");
    expect(frame).not.toBeNull();
    expect(frame?.getAttribute("src")).toBe("data:application/pdf;base64,JVBERi0=");
    expect(document.querySelector("[data-file-meta]")?.textContent).toBe("2 KB");
    expect(document.querySelector('[data-action="file-copy"]')).toBeNull();

    await act(async () =>
      root.render(
        render({
          path: "docs/large.pdf",
          kind: "pdf",
          mime_type: "application/pdf",
          bytes: 2 * 1024 * 1024,
          truncated: true,
        }),
      ),
    );
    expect(document.querySelector("[data-file-pdf]")).toBeNull();
    expect(document.querySelector("[data-file-notice]")?.textContent).toContain(
      "Preview limited to 512 KB",
    );
    expect(document.querySelector("[data-file-notice]")?.textContent).toContain("2 MB");
    await act(async () => root.unmount());
  });

  test("renders notebook cells and toggles to the raw JSON source", async () => {
    const notebook = JSON.stringify({
      cells: [
        { cell_type: "markdown", source: ["# Heading\n", "body"] },
        {
          cell_type: "code",
          execution_count: 4,
          source: ["print('hi')"],
          outputs: [{ output_type: "stream", text: "hi\n" }],
        },
      ],
      metadata: { language_info: { name: "python" } },
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <FileViewer
          preview={{
            path: "analysis/demo.ipynb",
            kind: "text",
            text: notebook,
            truncated: false,
          }}
          editor={editorDefaults}
          {...editorHandlers}
          onClose={() => {}}
          onReload={() => {}}
        />,
      );
    });
    expect(document.querySelector("[data-file-notebook]")).not.toBeNull();
    expect(document.querySelectorAll("[data-notebook-cell]")).toHaveLength(2);
    expect(
      document.querySelector('[data-notebook-cell="markdown"] h1')?.textContent,
    ).toBe("Heading");
    expect(document.querySelector('[data-notebook-output="text"]')?.textContent).toContain(
      "hi",
    );
    expect(document.querySelector("[data-file-meta]")?.textContent).toBe("2 cells");
    expect(document.querySelectorAll(".notebook-cell__index")).toHaveLength(1);
    expect(document.querySelector(".notebook-cell__index")?.textContent).toBe("In [4]");
    expect(document.querySelector("[data-file-lines]")).toBeNull();

    const toggle = document.querySelector<HTMLButtonElement>(
      '[data-action="file-notebook-toggle"]',
    )!;
    await act(async () => click(toggle));
    expect(document.querySelector("[data-file-notebook]")).toBeNull();
    expect(document.querySelector("[data-file-lines]")?.textContent).toContain("cells");
    await act(async () => root.unmount());
  });

  test("recovers a truncated notebook and hides the toggle for unparseable JSON", async () => {
    const truncated = `{"cells":[{"cell_type":"markdown","source":["# Kept"]},{"cell_type":"code","source":["x = "${"y".repeat(200)}`;
    const root = createRoot(document.getElementById("root")!);
    const render = (path: string, text: string, truncatedFlag: boolean) => (
      <FileViewer
        preview={{ path, kind: "text", text, truncated: truncatedFlag }}
        editor={editorDefaults}
        {...editorHandlers}
        onClose={() => {}}
        onReload={() => {}}
      />
    );
    await act(async () => root.render(render("analysis/big.ipynb", truncated, true)));
    expect(document.querySelectorAll("[data-notebook-cell]")).toHaveLength(1);
    expect(document.querySelector("[data-file-notice]")?.textContent).toContain(
      "first 256 KiB of this notebook",
    );

    await act(async () => root.render(render("analysis/broken.ipynb", "not json", false)));
    expect(document.querySelector("[data-file-notebook]")).toBeNull();
    expect(document.querySelector('[data-action="file-notebook-toggle"]')).toBeNull();
    expect(document.querySelector("[data-file-lines]")?.textContent).toContain("not json");
    await act(async () => root.unmount());
  });
});
