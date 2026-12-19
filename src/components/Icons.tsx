import type { SVGProps } from "react";
import type { LaneId } from "../navigation";

type IconProps = SVGProps<SVGSVGElement> & { size?: number };

function Svg({ size = 18, children, ...props }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.75}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...props}
    >
      {children}
    </svg>
  );
}

export function LiveIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M3 12h4l2.5-6.5L13.5 18l2.5-6h5" />
    </Svg>
  );
}

export function FilesIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M3 7a2 2 0 0 1 2-2h4.5l2 2H19a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z" />
      <path d="M8 13h8" />
    </Svg>
  );
}

export function DrivesIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <rect x="3" y="5" width="18" height="14" rx="2.5" />
      <path d="M3 13h18" />
      <circle cx="7.5" cy="16" r="1" fill="currentColor" stroke="none" />
      <path d="M12 16h5" />
    </Svg>
  );
}

export function BenchmarkIcon(props: IconProps) {
  return (
    <Svg {...props}>
      {/* Glyph spans y 3.4 to 17.5 in the 24 box; shifted 1.5 units so its center sits on the target center (12). */}
      <g transform="translate(0 1.5)">
        <path d="M4.6 17.5a9 9 0 1 1 14.8 0" />
        <path d="M12 13l4.2-4.2" />
        <circle cx="12" cy="13.5" r="1.5" fill="currentColor" stroke="none" />
        <path d="M7.5 17.5h9" />
      </g>
    </Svg>
  );
}

export function ResultsIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M4 19h16" />
      <rect x="6" y="11" width="3" height="8" rx="1" />
      <rect x="11" y="7" width="3" height="12" rx="1" />
      <rect x="16" y="4" width="3" height="15" rx="1" />
    </Svg>
  );
}

export function SearchIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="11" cy="11" r="6.5" />
      <path d="M20 20l-4.2-4.2" />
    </Svg>
  );
}

export function SettingsIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </Svg>
  );
}

export function CellIcon(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2L12 3z" />
    </Svg>
  );
}

export function InfoIcon(props: IconProps) {
  return (
    <Svg size={13} {...props}>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 16v-4" />
      <circle cx="12" cy="8.5" r="0.7" fill="currentColor" stroke="none" />
    </Svg>
  );
}

/** Camera-style frame with a lens, for the top bar Screenshot button. */
export function ScreenshotIcon(props: IconProps) {
  return (
    <Svg size={14} {...props}>
      <path d="M4 8h3l1.5-2.5h7L17 8h3v11H4z" />
      <circle cx="12" cy="13" r="3.5" />
    </Svg>
  );
}

export function DownloadIcon(props: IconProps) {
  return (
    <Svg size={14} {...props}>
      <path d="M12 4.5v11" />
      <path d="M8 11.5l4 4 4-4" />
      <path d="M4 19.5h16" />
    </Svg>
  );
}

/* Action icons for close, remove, move, drag and duplicate buttons. One shared set so every such button matches.
   Default 20 px: buttons that hold one should be at least 32 px square (the glyph is 20 px inside it). */
export function CloseIcon(props: IconProps) {
  return (
    <Svg size={20} className="ico-close" {...props}>
      <path d="M6.5 6.5l11 11M17.5 6.5l-11 11" />
    </Svg>
  );
}

export function MoveUpIcon(props: IconProps) {
  return (
    <Svg size={20} className="ico-move" {...props}>
      <path d="M12 19V5" />
      <path d="M6.5 10.5L12 5l5.5 5.5" />
    </Svg>
  );
}

export function MoveDownIcon(props: IconProps) {
  return (
    <Svg size={20} className="ico-move" {...props}>
      <path d="M12 5v14" />
      <path d="M6.5 13.5L12 19l5.5-5.5" />
    </Svg>
  );
}

export function GripIcon(props: IconProps) {
  return (
    <Svg size={16} className="ico-grip" {...props}>
      <circle cx="9" cy="6" r="1.3" fill="currentColor" stroke="none" />
      <circle cx="15" cy="6" r="1.3" fill="currentColor" stroke="none" />
      <circle cx="9" cy="12" r="1.3" fill="currentColor" stroke="none" />
      <circle cx="15" cy="12" r="1.3" fill="currentColor" stroke="none" />
      <circle cx="9" cy="18" r="1.3" fill="currentColor" stroke="none" />
      <circle cx="15" cy="18" r="1.3" fill="currentColor" stroke="none" />
    </Svg>
  );
}

/* Per-row knobs (sliders). An SVG so it sits on the same centre line as the other row icons. */
export function GearIcon(props: IconProps) {
  return (
    <Svg size={16} className="ico-gear" {...props}>
      <path d="M4 7h10M18 7h2M4 17h2M10 17h10" />
      <circle cx="16" cy="7" r="2" />
      <circle cx="8" cy="17" r="2" />
    </Svg>
  );
}

export function DuplicateIcon(props: IconProps) {
  return (
    <Svg size={20} className="ico-dup" {...props}>
      <rect x="8.5" y="8.5" width="11" height="11" rx="2" />
      <path d="M15.5 8.5V6.5a2 2 0 0 0-2-2h-7a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2" />
    </Svg>
  );
}

export function SlidersIcon(props: IconProps) {
  return (
    <Svg size={15} {...props}>
      <path d="M4 7h16M4 17h16" />
      <circle cx="9" cy="7" r="2" fill="var(--bg-solid)" />
      <circle cx="15" cy="17" r="2" fill="var(--bg-solid)" />
    </Svg>
  );
}

export function LaneIcon({ id, size = 18 }: { id: LaneId; size?: number }) {
  switch (id) {
    case "live": return <LiveIcon size={size} />;
    case "files": return <FilesIcon size={size} />;
    case "drives": return <DrivesIcon size={size} />;
    case "benchmark": return <BenchmarkIcon size={size} />;
    case "results": return <ResultsIcon size={size} />;
  }
}
