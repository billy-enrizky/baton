import { LoadingLine } from "./Spinner";

/// First paint while the boot `status` probe is still settling. One centered
/// spinner and one plain sentence; no workspace chrome and no jargon.
export function BootSurface() {
  return (
    <section className="workspace-boot" data-boot-surface>
      <LoadingLine className="workspace-boot__line">Starting Baton</LoadingLine>
    </section>
  );
}
