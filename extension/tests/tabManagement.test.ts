import { describe, expect, test } from "bun:test";
import { normalizeTabUrl } from "../src/workspace/browser";

describe("tab navigation targets", () => {
  test("adds https to a bare host and keeps the path", () => {
    expect(normalizeTabUrl("example.com")).toBe("https://example.com/");
    expect(normalizeTabUrl("  example.com/docs?q=1  ")).toBe("https://example.com/docs?q=1");
  });

  test("keeps an explicit http or https url and its port", () => {
    expect(normalizeTabUrl("http://127.0.0.1:8123/fixture")).toBe(
      "http://127.0.0.1:8123/fixture",
    );
    expect(normalizeTabUrl("HTTPS://Example.com/A")).toBe("https://example.com/A");
  });

  test("treats a host with a port as a host, not a scheme", () => {
    expect(normalizeTabUrl("localhost:3000")).toBe("https://localhost:3000/");
    expect(normalizeTabUrl("example.com:8080/x")).toBe("https://example.com:8080/x");
  });

  test("refuses script, data, file, and other non web schemes", () => {
    expect(normalizeTabUrl("javascript:alert(1)")).toBeNull();
    expect(normalizeTabUrl("data:text/html,<h1>x</h1>")).toBeNull();
    expect(normalizeTabUrl("file:///etc/passwd")).toBeNull();
    expect(normalizeTabUrl("mailto:someone@example.com")).toBeNull();
    expect(normalizeTabUrl("chrome://settings")).toBeNull();
    expect(normalizeTabUrl("ftp://example.com")).toBeNull();
  });

  test("refuses empty and unparseable input", () => {
    expect(normalizeTabUrl("")).toBeNull();
    expect(normalizeTabUrl("   ")).toBeNull();
    expect(normalizeTabUrl("hello world")).toBeNull();
    expect(normalizeTabUrl("https://")).toBeNull();
  });
});
