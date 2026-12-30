import { MediaViewer } from "./MediaViewer";
import { fileBaseName } from "./fileView";

export type ImageViewerProps = {
  path: string;
  src: string;
  width: number;
  height: number;
  onClose: () => void;
};

/// Full-window pan/zoom viewer for an image in the Files panel.
export function ImageViewer({ path, src, width, height, onClose }: ImageViewerProps) {
  const safeWidth = Math.max(1, width);
  const safeHeight = Math.max(1, height);
  return (
    <MediaViewer
      kind="image"
      title={fileBaseName(path)}
      ariaLabel="Image viewer"
      closeLabel="Close image viewer"
      contentSize={{ width: safeWidth, height: safeHeight }}
      onClose={onClose}
    >
      <img
        className="media-viewer__image"
        data-image-content
        src={src}
        alt={path}
        width={safeWidth}
        height={safeHeight}
        draggable={false}
      />
    </MediaViewer>
  );
}
