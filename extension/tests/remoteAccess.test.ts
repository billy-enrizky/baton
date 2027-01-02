import { describe, expect, test } from "bun:test";
import {
  INITIAL_REMOTE_ACCESS,
  beginRemoteAction,
  beginRemoteLoad,
  isRemoteActionCurrent,
  isRemoteLoadCurrent,
  parseRemoteRevoke,
  parseRemoteStatus,
  remoteAccessView,
  remoteActionDone,
  remoteActionErrorMessage,
  remoteActionFailed,
  remoteCodeCountdown,
  remoteCodeLive,
  remoteLoadFail,
  remoteLoadOk,
  resetRemoteAccess,
  type RemoteAccessState,
} from "../src/workspace/remoteAccess";

const STATUS_ON = {
  enabled: true,
  bind: "0.0.0.0",
  port: 7788,
  urls: ["http://192.168.1.42:7788"],
  host: "studio",
  version: "0.4.425",
  protocol: 1,
  commit: "57519db7e",
  code_expires_at: "2027-01-02T13:05:00.000Z",
  pairing_url:
    "baton://connect?url=http%3A%2F%2F192.168.1.42%3A7788&code=ABCD2345",
  code: "ABCD2345",
  devices: [
    {
      id: "grant-1",
      device: "iPhone",
      label: "mobile: iPhone",
      state: "active",
      scopes: ["read", "operate", "approve"],
      issued_at: "2027-01-02T12:00:00.000Z",
      expires_at: "2027-02-01T12:00:00.000Z",
      last_seen_at: "2027-01-02T12:55:00.000Z",
    },
  ],
};

function loaded(): RemoteAccessState {
  const read = beginRemoteLoad(INITIAL_REMOTE_ACCESS);
  return remoteLoadOk(read.state, read.requestId, parseRemoteStatus(STATUS_ON));
}

describe("remote access state machine", () => {
  test("starts idle with no spinner, status, or error", () => {
    expect(remoteAccessView(INITIAL_REMOTE_ACCESS)).toEqual({
      loading: false,
      loadingFirst: false,
      loadError: null,
      status: null,
      busy: false,
      running: null,
      revoking: null,
      actionError: null,
      failedAction: null,
      failedTarget: null,
    });
    expect(isRemoteLoadCurrent(INITIAL_REMOTE_ACCESS, 1)).toBe(false);
    expect(isRemoteActionCurrent(INITIAL_REMOTE_ACCESS, 1)).toBe(false);
  });

  test("one status read lands its snapshot and a stale reply is dropped", () => {
    const first = beginRemoteLoad(INITIAL_REMOTE_ACCESS);
    expect(first.requestId).toBe(1);
    expect(remoteAccessView(first.state).loadingFirst).toBe(true);
    expect(isRemoteLoadCurrent(first.state, 1)).toBe(true);

    const second = beginRemoteLoad(first.state);
    expect(second.requestId).toBe(2);
    expect(isRemoteLoadCurrent(second.state, 1)).toBe(false);

    const stale = remoteLoadOk(second.state, 1, parseRemoteStatus({ enabled: false }));
    expect(stale).toBe(second.state);

    const landed = remoteLoadOk(second.state, 2, parseRemoteStatus(STATUS_ON));
    expect(landed.phase).toBe("ready");
    expect(landed.status?.enabled).toBe(true);
    expect(landed.status?.devices.length).toBe(1);
    expect(remoteAccessView(landed).loading).toBe(false);
    expect(remoteAccessView(landed).loadingFirst).toBe(false);
  });

  test("a failed status read keeps the last snapshot and Try again re-reads", () => {
    const state = loaded();
    const refresh = beginRemoteLoad(state);
    expect(remoteAccessView(refresh.state).loading).toBe(true);
    expect(remoteAccessView(refresh.state).status).not.toBeNull();
    const failed = remoteLoadFail(refresh.state, refresh.requestId, "native host timed out");
    expect(remoteAccessView(failed).loadError).toBe("native host timed out");
    expect(remoteAccessView(failed).status?.enabled).toBe(true);
    const retry = beginRemoteLoad(failed);
    expect(remoteAccessView(retry.state).loadError).toBeNull();
    expect(remoteAccessView(retry.state).loading).toBe(true);
  });

  test("an action needs a loaded status and only one runs at a time", () => {
    expect(beginRemoteAction(INITIAL_REMOTE_ACCESS, "enable").started).toBe(false);
    const state = loaded();
    const enable = beginRemoteAction(state, "enable");
    expect(enable.started).toBe(true);
    expect(enable.requestId).toBe(1);
    const view = remoteAccessView(enable.state);
    expect(view.busy).toBe(true);
    expect(view.running).toBe("enable");
    expect(beginRemoteAction(enable.state, "disable").started).toBe(false);
    expect(beginRemoteAction(enable.state, "pair").started).toBe(false);
    expect(beginRemoteAction(enable.state, "revoke", "grant-1").started).toBe(false);
  });

  test("starting an action invalidates a status read still in flight", () => {
    const state = loaded();
    const refresh = beginRemoteLoad(state);
    const enable = beginRemoteAction(refresh.state, "disable");
    expect(enable.started).toBe(true);
    expect(isRemoteLoadCurrent(enable.state, refresh.requestId)).toBe(false);
    expect(remoteAccessView(enable.state).loadError).toBeNull();
  });

  test("a settled enable lands the returned status with its code and devices", () => {
    const state = loaded();
    const enable = beginRemoteAction(state, "enable");
    const result = parseRemoteStatus({ ...STATUS_ON, enabled: true });
    const done = remoteActionDone(enable.state, enable.requestId!, {
      kind: "status",
      status: result,
    });
    expect(remoteAccessView(done).busy).toBe(false);
    expect(done.status?.pairingUrl).toContain("baton://connect");
    expect(done.status?.code).toBe("ABCD2345");
    expect(done.status?.devices.length).toBe(1);
  });

  test("a stale action reply never lands after a newer action starts", () => {
    const state = loaded();
    const enable = beginRemoteAction(state, "enable");
    const failed = remoteActionFailed(enable.state, enable.requestId!, "boom");
    const pair = beginRemoteAction(failed, "pair");
    expect(pair.requestId).toBe(enable.requestId! + 1);
    const stale = remoteActionDone(pair.state, enable.requestId!, {
      kind: "status",
      status: parseRemoteStatus(STATUS_ON),
    });
    expect(stale).toBe(pair.state);
    expect(isRemoteActionCurrent(pair.state, pair.requestId!)).toBe(true);
  });

  test("revoke keeps its row busy and replaces the device list on settle", () => {
    const state = loaded();
    const revoke = beginRemoteAction(state, "revoke", "grant-1");
    expect(revoke.started).toBe(true);
    expect(remoteAccessView(revoke.state).revoking).toBe("grant-1");
    const done = remoteActionDone(revoke.state, revoke.requestId!, {
      kind: "revoked",
      id: "grant-1",
      devices: [],
    });
    expect(remoteAccessView(done).revoking).toBeNull();
    expect(done.status?.devices).toEqual([]);
    expect(done.status?.enabled).toBe(true);
    expect(beginRemoteAction(state, "revoke").started).toBe(false);
  });

  test("a failed action becomes a plain error with Try again for the same action", () => {
    const state = loaded();
    const revoke = beginRemoteAction(state, "revoke", "grant-1");
    const failed = remoteActionFailed(revoke.state, revoke.requestId!, "no paired device matches that id");
    const view = remoteAccessView(failed);
    expect(view.busy).toBe(false);
    expect(view.revoking).toBeNull();
    expect(view.actionError).toBe("no paired device matches that id");
    expect(view.failedAction).toBe("revoke");
    expect(view.failedTarget).toBe("grant-1");
    const retry = beginRemoteAction(failed, "revoke", "grant-1");
    expect(retry.started).toBe(true);
    expect(remoteAccessView(retry.state).actionError).toBeNull();
    expect(remoteAccessView(retry.state).failedAction).toBeNull();
  });

  test("reset drops an in-flight read and action and late replies paint nothing", () => {
    const state = loaded();
    const refresh = beginRemoteLoad(state);
    const reset = resetRemoteAccess(refresh.state);
    expect(reset.status).toBeNull();
    expect(reset.phase).toBe("idle");
    expect(isRemoteLoadCurrent(reset, refresh.requestId)).toBe(false);
    expect(remoteLoadOk(reset, refresh.requestId, parseRemoteStatus(STATUS_ON))).toBe(reset);
    expect(resetRemoteAccess(INITIAL_REMOTE_ACCESS)).toBe(INITIAL_REMOTE_ACCESS);
  });
});

describe("remote access payload parsing", () => {
  test("reads the host status snapshot and drops unknown fields", () => {
    const status = parseRemoteStatus({ ...STATUS_ON, secret: "leak", extra: 1 });
    expect(status.enabled).toBe(true);
    expect(status.port).toBe(7788);
    expect(status.urls).toEqual(["http://192.168.1.42:7788"]);
    expect(status.code).toBe("ABCD2345");
    expect(status.pairingUrl).toBe(
      "baton://connect?url=http%3A%2F%2F192.168.1.42%3A7788&code=ABCD2345",
    );
    expect(status.codeExpiresAt).toBe("2027-01-02T13:05:00.000Z");
    expect(status.devices[0]).toEqual({
      id: "grant-1",
      device: "iPhone",
      label: "mobile: iPhone",
      scopes: ["read", "operate", "approve"],
      state: "active",
      issuedAt: "2027-01-02T12:00:00.000Z",
      expiresAt: "2027-02-01T12:00:00.000Z",
      lastSeenAt: "2027-01-02T12:55:00.000Z",
    });
    expect("secret" in status).toBe(false);
  });

  test("a disabled or malformed payload reads as an inert off snapshot", () => {
    const status = parseRemoteStatus({ enabled: false, urls: "nope", devices: [1, null] });
    expect(status.enabled).toBe(false);
    expect(status.port).toBeNull();
    expect(status.urls).toEqual([]);
    expect(status.code).toBeNull();
    expect(status.pairingUrl).toBeNull();
    expect(status.devices).toEqual([]);
    expect(parseRemoteStatus(null).enabled).toBe(false);
  });

  test("reads the revoke reply and refuses an unconfirmed one", () => {
    const revoked = parseRemoteRevoke({ id: "grant-1", revoked: true, devices: [] });
    expect(revoked).toEqual({ kind: "revoked", id: "grant-1", devices: [] });
    expect(parseRemoteRevoke({ id: "grant-1", revoked: false })).toBeNull();
    expect(parseRemoteRevoke(null)).toBeNull();
  });

  test("pairing code liveness follows the expiry instant", () => {
    const status = parseRemoteStatus(STATUS_ON);
    const expires = Date.parse("2027-01-02T13:05:00.000Z");
    expect(remoteCodeLive(status, expires - 1000)).toBe(true);
    expect(remoteCodeLive(status, expires)).toBe(false);
    expect(remoteCodeLive(status, expires + 1000)).toBe(false);
    expect(remoteCodeCountdown(status, expires - 299_000)).toBe("4:59");
    expect(remoteCodeCountdown(status, expires - 65_000)).toBe("1:05");
    expect(remoteCodeCountdown(status, expires)).toBeNull();
    expect(remoteCodeLive(parseRemoteStatus({ enabled: true }), 0)).toBe(false);
  });

  test("a blank failure message falls back to a plain sentence", () => {
    expect(remoteActionErrorMessage("")).toBe("Something went wrong.");
    expect(remoteActionErrorMessage("no paired device matches that id")).toBe(
      "no paired device matches that id",
    );
  });
});
