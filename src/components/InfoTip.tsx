import { useId, useState } from "react";
import { InfoIcon } from "./Icons";

export function InfoTip({
  title,
  text,
  detail,
  sources,
  showSources = false,
  align = "center",
}: {
  title?: string;
  text: string;
  detail?: string;
  /** Review metadata: where each claim comes from. Rendered only when showSources is set. */
  sources?: readonly string[];
  showSources?: boolean;
  align?: "left" | "center" | "right";
}) {
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <span
      className={`info-tip-wrap align-${align}`}
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => setOpen(false)}
    >
      <button
        type="button"
        className="info-tip-btn"
        aria-label={title ? `Info: ${title}` : "More information"}
        aria-describedby={open ? id : undefined}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          setOpen((v) => !v);
        }}
      >
        <InfoIcon />
      </button>
      {open && (
        <span id={id} role="tooltip" className="info-tip-pop glass strong">
          {title && <strong className="info-tip-title">{title}</strong>}
          <span className="info-tip-body">{text}</span>
          {detail && <span className="info-tip-detail">{detail}</span>}
          {showSources && sources && sources.length > 0 && (
            <span className="info-tip-src">Review: {sources.join("; ")}</span>
          )}
        </span>
      )}
    </span>
  );
}
