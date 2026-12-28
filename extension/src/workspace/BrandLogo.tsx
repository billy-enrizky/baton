/// Small inline brand marks for harnesses and gateways. Every mark is local
/// SVG drawn with the current text color or its brand accent; there are no
/// remote images, emoji, or decorative icons. Unknown ids fall back to a
/// neutral ring with the id's first letter.

const ACCENTS: Record<string, string> = {
  claude: "#d97757",
  codex: "#10a37f",
  grok: "#8b8b93",
  opencode: "#e5e5e5",
  antigravity: "#4285f4",
  bedrock: "#ff9900",
  vertex: "#4285f4",
  azure: "#0078d4",
  gateway: "#8b5cf6",
  vercel: "#111111",
  litellm: "#8b5cf6",
};

export type BrandLogoProps = {
  id: string;
  size?: number;
  className?: string;
};

function mark(id: string) {
  switch (id) {
    case "claude":
      return (
        <g stroke={ACCENTS.claude} strokeWidth="1.7" strokeLinecap="round">
          <path d="M8 2.2v11.6" />
          <path d="M3 5l10 6" />
          <path d="M13 5 3 11" />
          <path d="M5.4 2.6 10.6 13.4" />
          <path d="M10.6 2.6 5.4 13.4" />
        </g>
      );
    case "codex":
      return (
        <g fill="none" stroke={ACCENTS.codex} strokeWidth="1.5">
          <path d="M8 1.6 13.6 4.8v6.4L8 14.4 2.4 11.2V4.8L8 1.6Z" />
          <path d="M8 5.2 10.6 6.7v3L8 11.2 5.4 9.7v-3L8 5.2Z" />
        </g>
      );
    case "cursor":
      return (
        <path
          d="M3.6 1.8 13 8l-4.8 1.1L6.6 14 3.6 1.8Z"
          fill="currentColor"
          stroke="currentColor"
          strokeWidth="0.8"
          strokeLinejoin="miter"
        />
      );
    case "grok":
      return (
        <g fill="none" stroke="currentColor" strokeWidth="1.5">
          <rect x="2.2" y="2.2" width="11.6" height="11.6" rx="3" />
          <path d="M5 11 11 5" />
        </g>
      );
    case "opencode":
      return (
        <g fill="none" stroke="currentColor" strokeWidth="1.5">
          <rect x="2.6" y="3" width="10.8" height="10" rx="2" />
          <path d="M5.4 6h5.2M5.4 10h5.2" />
        </g>
      );
    case "antigravity":
      return (
        <g>
          <rect x="2.4" y="2.4" width="5" height="5" fill="#4285f4" />
          <rect x="8.6" y="2.4" width="5" height="5" fill="#ea4335" />
          <rect x="2.4" y="8.6" width="5" height="5" fill="#fbbc05" />
          <rect x="8.6" y="8.6" width="5" height="5" fill="#34a853" />
        </g>
      );
    case "bedrock":
      return (
        <g fill="none" stroke={ACCENTS.bedrock} strokeWidth="1.5" strokeLinejoin="miter">
          <path d="M2.4 5 8 2l5.6 3v6L8 14l-5.6-3V5Z" />
          <path d="M5.2 7h5.6" />
        </g>
      );
    case "vertex":
      return (
        <g>
          <path d="M3.6 11.6 8 4.4l4.4 7.2" fill="none" stroke={ACCENTS.vertex} strokeWidth="1.4" />
          <circle cx="3.6" cy="11.8" r="1.9" fill="#4285f4" />
          <circle cx="8" cy="4.2" r="1.9" fill="#34a853" />
          <circle cx="12.4" cy="11.8" r="1.9" fill="#ea4335" />
        </g>
      );
    case "azure":
      return (
        <path d="M2 10.8 8 2.4l6 8.4-6-2.2-6 2.2Z" fill={ACCENTS.azure} />
      );
    case "vercel":
      return <path d="M8 2.6 14.4 13.4H1.6L8 2.6Z" fill="currentColor" />;
    case "gateway":
    case "litellm":
      return (
        <g fill="none" stroke={ACCENTS.litellm} strokeWidth="1.6" strokeLinecap="square">
          <path d="M5 3 2 8l3 5" />
          <path d="M11 3l3 5-3 5" />
          <path d="M6.4 8h3.2" />
        </g>
      );
    default:
      return (
        <g>
          <rect
            x="2.4"
            y="2.4"
            width="11.2"
            height="11.2"
            rx="3"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <text
            x="8"
            y="11.2"
            textAnchor="middle"
            fontSize="7.5"
            fontWeight="600"
            fill="currentColor"
          >
            {id.slice(0, 1).toUpperCase()}
          </text>
        </g>
      );
  }
}

export function BrandLogo({ id, size = 14, className }: BrandLogoProps) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      aria-hidden="true"
      focusable="false"
      data-brand-logo={id}
    >
      {mark(id)}
    </svg>
  );
}
