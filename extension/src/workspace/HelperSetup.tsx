import { useEffect, useState } from "react";
import { helperPlatform, type HelperPlatform } from "./helperInstall";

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

/// Cold-start screen when the Baton Helper app is not installed yet. It names
/// the installer for this computer, keeps the terminal fallback and raw error
/// behind disclosures, and lets the workspace keep polling in the background.
export function HelperSetup({ detail, checking, onRetry }: HelperSetupProps) {
  const [platform, setPlatform] = useState<HelperPlatform>(() =>
    helperPlatform({
      userAgent: typeof navigator === "undefined" ? "" : navigator.userAgent,
      platform: typeof navigator === "undefined" ? "" : navigator.platform,
    }),
  );

  useEffect(() => {
    let active = true;
    void detectPlatform().then((next) => {
      if (active) setPlatform(next);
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
  const cliCommand = windows
    ? "irm https://raw.githubusercontent.com/billy-enrizky/baton/main/install.ps1 | iex"
    : "curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh";
  const hostCommand = windows
    ? `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/billy-enrizky/baton/main/extension/native/install.ps1))) -ExtensionId ${extensionId} -BatonBin (Get-Command baton).Source`
    : `curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/extension/native/install.sh | sh -s -- --extension-id ${extensionId} --baton-bin "$(command -v baton)"`;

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
        Baton needs a helper app on this computer. Download the installer for{" "}
        {platform.label}, open it, and this page connects on its own.
      </p>
      <div className="helper-setup__actions">
        <a
          className="helper-setup__download"
          data-action="download-helper"
          href={platform.downloadUrl}
          target="_blank"
          rel="noopener noreferrer"
        >
          Download Baton Helper
        </a>
        <button
          type="button"
          className="helper-setup__retry"
          data-action="retry-helper"
          onClick={onRetry}
          disabled={checking}
        >
          {checking ? "Checking..." : "Try again"}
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
