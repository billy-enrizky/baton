/// Helper update state. `ping` carries the host protocol and version, and
/// `update-check` reports whether a newer helper is published. Settings shows
/// a quiet update row only when the extension needs a newer helper or the
/// host reports an available, replaceable update.

export type HostPing = {
  pong?: boolean;
  version?: string;
  protocol?: number;
  commit?: string;
};

/// The host protocol this extension speaks. Raise it when a command or reply
/// changes in a way an older helper cannot serve, so Settings can ask for an
/// update instead of failing a request.
export const HOST_PROTOCOL_REQUIRED = 1;

export type HostUpdateInfo = {
  version: string | null;
  protocol: number | null;
};

export type UpdateCheckResult = {
  ok: boolean;
  current: string;
  latest: string | null;
  available: boolean;
  mode: string;
  feed: string | null;
  eligible: boolean;
  message: string;
};

export type UpdateBannerState = {
  kind: "none" | "available" | "protocol";
  message: string;
  actionLabel: string | null;
};

export function parseHostPing(value: unknown): HostUpdateInfo {
  if (!value || typeof value !== "object") {
    return { version: null, protocol: null };
  }
  const record = value as Record<string, unknown>;
  return {
    version: typeof record.version === "string" ? record.version : null,
    protocol: typeof record.protocol === "number" ? record.protocol : null,
  };
}

export function hostUpdateState(
  host: HostUpdateInfo,
  check: UpdateCheckResult | null,
): UpdateBannerState {
  if (host.protocol !== null && host.protocol < HOST_PROTOCOL_REQUIRED) {
    return {
      kind: "protocol",
      message: "This page needs a newer Baton Helper.",
      actionLabel: "Update helper",
    };
  }
  if (check?.available && check.eligible) {
    return {
      kind: "available",
      message: check.latest
        ? `Baton Helper ${check.latest} is available.`
        : "A newer Baton Helper is available.",
      actionLabel: "Update helper",
    };
  }
  return { kind: "none", message: "", actionLabel: null };
}

export function updateAppliedMessage(result: {
  updated?: boolean;
  message?: string;
}): string {
  if (typeof result.message === "string" && result.message) {
    return result.message;
  }
  return result.updated
    ? "Baton Helper updated. Restart Baton to use the new version."
    : "Baton Helper is already up to date.";
}
