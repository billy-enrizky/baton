import { useEffect, useMemo, useRef, useState } from "react";
import { BusyLabel, LoadingLine } from "./Spinner";
import { encodeQr, qrSvgPath, qrSvgSize } from "./qr";
import {
  remoteCodeCountdown,
  remoteCodeLive,
  remoteActionErrorMessage,
  type RemoteAccessView,
  type RemoteDevice,
} from "./remoteAccess";
import { transportDetailMessage } from "./hostHealth";

export type RemoteAccessPanelProps = {
  view: RemoteAccessView;
  onEnable: () => void;
  onDisable: () => void;
  onPair: () => void;
  onRevoke: (id: string) => void;
  onRetryLoad: () => void;
  onRetryAction: () => void;
};

type CopyTarget = "code" | "link";

/// Settings > Remote access: one toggle, the pairing QR and code, and the
/// paired phones with Revoke. Every loading state carries a spinner and
/// `aria-busy`, and every failure stays inline with Try again.
export function RemoteAccessPanel({
  view,
  onEnable,
  onDisable,
  onPair,
  onRevoke,
  onRetryLoad,
  onRetryAction,
}: RemoteAccessPanelProps) {
  const status = view.status;
  const [now, setNow] = useState(() => Date.now());
  const liveCode = status !== null && remoteCodeLive(status, now);

  useEffect(() => {
    setNow(Date.now());
  }, [status?.code, status?.pairingUrl, status?.codeExpiresAt]);

  useEffect(() => {
    if (!liveCode) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [liveCode]);

  const [copyState, setCopyState] = useState<{
    target: CopyTarget;
    state: "copied" | "failed";
  } | null>(null);
  const copyTimer = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  function copy(target: CopyTarget, text: string) {
    setCopyState(null);
    if (!navigator.clipboard) {
      setCopyState({ target, state: "failed" });
      return;
    }
    void navigator.clipboard
      .writeText(text)
      .then(() => setCopyState({ target, state: "copied" }))
      .catch(() => setCopyState({ target, state: "failed" }));
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => {
      setCopyState(null);
      copyTimer.current = null;
    }, 1500);
  }

  const pairingUrl = status?.pairingUrl ?? "";
  const qr = useMemo(() => {
    if (!liveCode || pairingUrl.length === 0) return null;
    try {
      const matrix = encodeQr(pairingUrl);
      const size = qrSvgSize(matrix);
      return { size, path: qrSvgPath(matrix) };
    } catch {
      return null;
    }
  }, [liveCode, pairingUrl]);

  const busy = view.busy;
  const running = view.running;
  const countdown =
    status !== null && liveCode ? remoteCodeCountdown(status, now) : null;
  const copyLabel = (target: CopyTarget, idle: string) =>
    copyState?.target === target
      ? copyState.state === "copied"
        ? "Copied"
        : "Could not copy"
      : idle;

  return (
    <div
      className="remote-access"
      data-remote-access=""
      data-remote-state={status === null ? "unknown" : status.enabled ? "on" : "off"}
    >
      <h3
        id="settings-remote"
        title="Plain HTTP on your local network. Anyone on this network who scans the code can control this computer while remote access is on."
      >
        Remote access
      </h3>
      {view.loadingFirst ? (
        <div data-remote-loading="">
          <LoadingLine className="workspace__detail">
            Loading remote access...
          </LoadingLine>
        </div>
      ) : null}
      {view.loadError ? (
        <div
          className="session-error session-error--row remote-access__error"
          role="alert"
          data-remote-load-error=""
        >
          <span>{transportDetailMessage(view.loadError)}</span>
          <button
            type="button"
            className="session-error__retry"
            data-action="retry-remote-load"
            onClick={onRetryLoad}
          >
            Try again
          </button>
        </div>
      ) : null}
      {status === null ? null : status.enabled ? (
        <>
          <p className="workspace__detail" data-remote-pairing-copy="">
            Scan this code with the Baton mobile app on the same Wi-Fi.
          </p>
          {qr && status.code ? (
            <div className="remote-access__code">
              <svg
                className="remote-access__qr"
                data-remote-qr=""
                role="img"
                aria-label="Pairing QR code"
                viewBox={`0 0 ${qr.size} ${qr.size}`}
              >
                <rect
                  className="remote-access__qr-background"
                  width={qr.size}
                  height={qr.size}
                />
                <path className="remote-access__qr-modules" d={qr.path} />
              </svg>
              <div className="remote-access__code-text">
                <p className="remote-access__code-line">
                  <span className="remote-access__code-label">Code</span>
                  <code className="remote-access__code-value" data-remote-code="">
                    {status.code}
                  </code>
                </p>
                {countdown ? (
                  <p className="workspace__detail" data-remote-code-expiry="">
                    Code expires in {countdown}
                  </p>
                ) : null}
                <p className="remote-access__url-line">
                  <code className="remote-access__url-value" data-remote-link="">
                    {status.pairingUrl}
                  </code>
                </p>
                <div className="remote-access__actions">
                  <button
                    type="button"
                    data-action="remote-copy-code"
                    onClick={() => copy("code", status.code ?? "")}
                  >
                    {copyLabel("code", "Copy code")}
                  </button>
                  <button
                    type="button"
                    data-action="remote-copy-link"
                    onClick={() => copy("link", status.pairingUrl ?? "")}
                  >
                    {copyLabel("link", "Copy link")}
                  </button>
                  <button
                    type="button"
                    data-action="remote-pair"
                    disabled={busy}
                    aria-busy={running === "pair" || undefined}
                    onClick={onPair}
                  >
                    {running === "pair" ? (
                      <BusyLabel>Making code...</BusyLabel>
                    ) : (
                      "New code"
                    )}
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <div className="remote-access__stale">
              <p className="workspace__detail" data-remote-code-expired="">
                The code expired.
              </p>
              <button
                type="button"
                data-action="remote-pair"
                disabled={busy}
                aria-busy={running === "pair" || undefined}
                onClick={onPair}
              >
                {running === "pair" ? (
                  <BusyLabel>Making code...</BusyLabel>
                ) : (
                  "Show new code"
                )}
              </button>
            </div>
          )}
          {status.urls.length > 0 ? (
            <p className="workspace__detail remote-access__endpoint">
              <code data-remote-endpoint="">{status.urls[0]}</code>
            </p>
          ) : null}
          <div className="remote-access__footer">
            <button
              type="button"
              data-action="remote-disable"
              disabled={busy}
              aria-busy={running === "disable" || undefined}
              onClick={onDisable}
            >
              {running === "disable" ? (
                <BusyLabel>Turning off...</BusyLabel>
              ) : (
                "Turn off remote access"
              )}
            </button>
          </div>
          <h4 className="remote-access__devices-heading">Phones</h4>
          {status.devices.length === 0 ? (
            <p className="workspace__detail" data-remote-devices-empty="">
              No phones paired yet.
            </p>
          ) : (
            <ul className="remote-access__devices" data-remote-devices="">
              {status.devices.map((device) => (
                <DeviceRow
                  key={device.id}
                  device={device}
                  busy={busy}
                  revoking={view.revoking === device.id}
                  onRevoke={onRevoke}
                />
              ))}
            </ul>
          )}
        </>
      ) : (
        <>
          <p className="workspace__detail" data-remote-off-copy="">
            Control this computer from the Baton mobile app on the same Wi-Fi.
          </p>
          <button
            type="button"
            className="remote-access__enable"
            data-action="remote-enable"
            disabled={busy}
            aria-busy={running === "enable" || undefined}
            onClick={onEnable}
          >
            {running === "enable" ? (
              <BusyLabel>Turning on...</BusyLabel>
            ) : (
              "Turn on remote access"
            )}
          </button>
        </>
      )}
      {view.actionError ? (
        <div
          className="session-error session-error--row remote-access__error"
          role="alert"
          data-remote-action-error=""
        >
          <span>{remoteActionErrorMessage(transportDetailMessage(view.actionError))}</span>
          {view.failedAction ? (
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-remote-action"
              onClick={onRetryAction}
            >
              Try again
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

function DeviceRow({
  device,
  busy,
  revoking,
  onRevoke,
}: {
  device: RemoteDevice;
  busy: boolean;
  revoking: boolean;
  onRevoke: (id: string) => void;
}) {
  const lastSeen = device.lastSeenAt ? shortWhen(device.lastSeenAt) : null;
  return (
    <li className="remote-access__device" data-remote-device={device.id}>
      <span className="remote-access__device-name">{device.device}</span>
      {lastSeen ? (
        <span className="workspace__detail remote-access__device-seen">
          Last used {lastSeen}
        </span>
      ) : null}
      <button
        type="button"
        data-action="remote-revoke"
        data-revoke-id={device.id}
        disabled={busy}
        aria-busy={revoking || undefined}
        onClick={() => onRevoke(device.id)}
      >
        {revoking ? <BusyLabel>Revoking...</BusyLabel> : "Revoke"}
      </button>
    </li>
  );
}

/// A plain short time for a device row: the date when it is not today.
function shortWhen(iso: string): string | null {
  const when = Date.parse(iso);
  if (!Number.isFinite(when)) return null;
  const date = new Date(when);
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  if (sameDay) {
    const hours = date.getHours();
    const minutes = date.getMinutes();
    const minuteText = minutes < 10 ? `0${minutes}` : String(minutes);
    return `${hours}:${minuteText}`;
  }
  return `${date.getMonth() + 1}/${date.getDate()}`;
}
