import { describe, expect, test } from "bun:test";
import {
  attachmentKindForName,
  attachmentSupport,
  splitAttachmentMarkers,
  withAttachmentMarkers,
} from "../src/workspace/attachments";

describe("composer attachments", () => {
  test("names decide the attachment kind", () => {
    expect(attachmentKindForName("shot.PNG")).toBe("image");
    expect(attachmentKindForName("photo.jpeg")).toBe("image");
    expect(attachmentKindForName("report.pdf")).toBe("file");
    expect(attachmentKindForName("notes.txt")).toBe("file");
  });

  test("matches the host's single-harness attachment rules", () => {
    expect(attachmentSupport({ id: "codex", kind: "builtin" }, "file")).toBe(true);
    expect(attachmentSupport({ id: "claude", kind: "builtin" }, "file")).toBe(true);
    expect(attachmentSupport({ id: "opencode", kind: "builtin" }, "file")).toBe(true);
    expect(attachmentSupport({ id: "cursor", kind: "builtin" }, "file")).toBe(false);
    expect(attachmentSupport({ id: "cursor", kind: "builtin" }, "image")).toBe(true);
    expect(attachmentSupport({ id: "grok", kind: "builtin" }, "image")).toBe(true);
    expect(attachmentSupport({ id: "antigravity", kind: "builtin" }, "image")).toBe(true);
    expect(attachmentSupport({ id: "my-agent", kind: "configured" }, "image")).toBe(true);
    expect(attachmentSupport({ id: "my-agent", kind: "configured" }, "file")).toBe(false);
    expect(attachmentSupport(undefined, "image")).toBe(false);
  });

  test("appends markers and splits them back out", () => {
    const attachments = [
      { path: "/home/x/attachments/upload-1-shot.png", name: "shot.png", kind: "image" as const },
      { path: "/home/x/attachments/upload-2-report.pdf", name: "report.pdf", kind: "file" as const },
    ];
    const outbound = withAttachmentMarkers("read these\n", attachments);
    expect(outbound).toBe(
      "read these\n[image: /home/x/attachments/upload-1-shot.png]\n[file: /home/x/attachments/upload-2-report.pdf]",
    );
    const split = splitAttachmentMarkers(outbound);
    expect(split.text).toBe("read these");
    expect(split.attachments).toEqual([
      { path: "/home/x/attachments/upload-1-shot.png", name: "upload-1-shot.png", kind: "image" },
      { path: "/home/x/attachments/upload-2-report.pdf", name: "upload-2-report.pdf", kind: "file" },
    ]);
    const uploaded = splitAttachmentMarkers(
      "see this\n[file: /home/x/attachments/upload-0123456789abcdef0123456789abcdef-report.pdf]",
    );
    expect(uploaded.attachments[0]?.name).toBe("report.pdf");
  });

  test("leaves inline marker prose alone and handles empty attachments", () => {
    expect(withAttachmentMarkers("plain", [])).toBe("plain");
    const inline = "the log says [image: /tmp/x.png] inline";
    const split = splitAttachmentMarkers(inline);
    expect(split.text).toBe(inline);
    expect(split.attachments).toEqual([]);
    const only = withAttachmentMarkers("  ", [
      { path: "/tmp/only.txt", name: "only.txt", kind: "file" },
    ]);
    expect(only).toBe("[file: /tmp/only.txt]");
    expect(splitAttachmentMarkers(only).text).toBe("");
  });
});
