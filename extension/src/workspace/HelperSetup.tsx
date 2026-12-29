import { useEffect, useState } from "react";
import { helperPlatform, type HelperPlatform } from "./helperInstall";
import { BusyLabel, Spinner } from "./Spinner";

export type HelperSetupProps = {
  detail: string;
  checking: boolean;
  onRetry: () => void;
};

type UserAgentDataLike = {
  getHighEntropyValues?: (hints: string[]) => Promise<{ architecture?: string }>;
};

async function detectPlatform(): Promise<HelperPlatform> {
  let architecture: string | null = null;
  const data = (
    typeof navigator === "undefined"
      ? undefined
      : (navigator as Navigator & { userAgentData?: UserAgentDataLike }).userAgentData
  ) as UserAgentDataLike | undefined;
  if (data?.getHighEntropyValues) {
    try {
      const values = await data.getHighEntropyValues(["architecture"]);
      architecture = values.architecture ?? null;
    } catch {
      architecture = null;
    }
  }
  return helperPlatform({
    userAgent: typeof navigator === "undefined" ? "" : navigator.userAgent,
    platform: typeof navigator === "undefined" ? "" : navigator.platform,
    architecture,
  });
}

async function writeClipboard(text: string): Promise<boolean> {
  try {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to the textarea path.
  }
  try {
    if (typeof document !== "undefined") {
      const area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.append(area);
      area.select();
      const copied = document.execCommand?.("copy") ?? false;
      area.remove();
      return copied;
    }
  } catch {
    // Nothing else to try; the user can select the command.
  }
  return false;
}

/// Cold-start screen when the Baton Helper app is not installed yet. It names
/// the installer for this computer, shows the three steps, offers a copyable
/// one-line install command, keeps the terminal fallback and raw error behind
/// disclosures, and lets the workspace keep polling in the background.
export function HelperSetup({ detail, checking, onRetry }: HelperSetupProps) {
  const [platform, setPlatform] = useState<HelperPlatform>(() =>
    helperPlatform({
      userAgent: typeof navigator === "undefined" ? "" : navigator.userAgent,
      platform: typeof navigator === "undefined" ? "" : navigator.platform,
    }),
  );
  const [copied, setCopied] = useState(false);
  const [copying, setCopying] = useState(false);
  const [detectingPlatform, setDetectingPlatform] = useState(true);

  useEffect(() => {
    let active = true;
    void detectPlatform().then((next) => {
      if (!active) return;
      setPlatform(next);
      setDetectingPlatform(false);
    });
    return () => {
      active = false;
    };
  }, []);

  const extensionId =
    typeof chrome !== "undefined" && chrome.runtime?.id
      ? chrome.runtime.id
      : "<extension-id>";
  const windows = platform.os === "windows";
  const openShellStep = windows
    ? "Open PowerShell: press the Windows key, type PowerShell, then press Enter. Paste the command and press Enter."
    : platform.os === "macos"
      ? "Open Terminal: press Command and Space, type Terminal, then press Return. Paste the command and press Return."
      : "Open Terminal, paste the command, and press Return.";
  const installCommand = windows
    ? `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/billy-enrizky/baton/main/install-helper.ps1))) -ExtensionId ${extensionId}`
    : `curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install-helper.sh | sh -s -- --extension-id ${extensionId}`;
  const cliCommand = windows
    ? "irm https://raw.githubusercontent.com/billy-enrizky/baton/main/install.ps1 | iex"
    : "curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh";
  const hostCommand = windows
    ? `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/billy-enrizky/baton/main/extension/native/install.ps1))) -ExtensionId ${extensionId} -BatonBin (Get-Command baton).Source`
    : `curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/extension/native/install.sh | sh -s -- --extension-id ${extensionId} --baton-bin "$(command -v baton)"`;

  async function copyInstallCommand() {
    if (copying) return;
    setCopying(true);
    try {
      const copiedNow = await writeClipboard(installCommand);
      if (copiedNow) setCopied(true);
    } finally {
      setCopying(false);
    }
  }

  return (
    <section
      className="helper-setup"
      data-helper-setup
      data-helper-platform={platform.asset ?? ""}
      aria-labelledby="helper-setup-heading"
    >
      <header className="helper-setup__intro">
        <h2 id="helper-setup-heading">Set up Baton Helper</h2>
      </header>
      <p className="helper-setup__lead">
        Baton needs a helper app on this computer.
      </p>
      <ol className="helper-setup__steps" data-helper-steps>
        <li>Copy the command below.</li>
        <li>{openShellStep}</li>
        <li>Come back here. This page connects on its own.</li>
      </ol>
      <div className="helper-setup__command" data-helper-command>
        <code>{installCommand}</code>
      </div>
      <div className="helper-setup__actions">
        <button
          type="button"
          className="helper-setup__primary"
          data-action="copy-helper-command"
          onClick={() => void copyInstallCommand()}
          aria-live="polite"
          disabled={copying}
          aria-busy={copying || undefined}
        >
          {copying ? (
            <BusyLabel>Copying...</BusyLabel>
          ) : copied ? (
            "Copied"
          ) : (
            "Copy install command"
          )}
        </button>
        {platform.installerAvailable ? (
          <a
            className="helper-setup__download"
            data-action="download-helper"
            href={platform.downloadUrl}
            target="_blank"
            rel="noopener noreferrer"
          >
            Download installer
          </a>
        ) : null}
        {detectingPlatform ? <Spinner label="Detecting this computer" /> : null}
        <button
          type="button"
          className="helper-setup__retry"
          data-action="retry-helper"
          onClick={onRetry}
          disabled={checking}
          aria-busy={checking || undefined}
        >
          {checking ? <BusyLabel>Checking...</BusyLabel> : "Try again"}
        </button>
      </div>
      <details className="helper-setup__disclosure" data-helper-terminal>
        <summary>Terminal setup</summary>
        <div className="helper-setup__commands">
          {windows ? null : <code>brew install billy-enrizky/baton/baton</code>}
          <code>{cliCommand}</code>
          <code>{hostCommand}</code>
        </div>
      </details>
      <details className="helper-setup__disclosure" data-helper-details>
        <summary>Technical details</summary>
        <pre className="helper-setup__detail" data-helper-detail>
          {detail}
        </pre>
      </details>
    </section>
  );
}
