import type { RankKind, Rankings } from "../types";
import { baseName } from "../format";
import { downloadCsv } from "../exportCsv";
import { KINDS, SCOPE_LABEL, useAllRankings, RankRows, PanelProps } from "./rankings/shared";

/** Full view: all four rankings side by side, fetched in one batched backend call. */
export function RankingsView(p: Omit<PanelProps, "tab" | "onTab" | "onOpenFull">) {
  const { data, err } = useAllRankings(p.scope, p.focus, 25);
  return (
    // Two equal columns. Drives has only a few rows, so it shares the right column under Programs
    // rather than leaving a half-empty cell of its own.
    <div className="rank-full">
      {[KINDS.slice(0, 2), KINDS.slice(2, 4)].map((col, ci) => (
        <div key={ci} className="rank-stack">
          {col.map(([k, l]) => (
            <RankColumn key={k} kind={k} label={l} data={data[k]} err={err} {...p} />
          ))}
        </div>
      ))}
    </div>
  );
}

function RankColumn({
  kind,
  label,
  data,
  err,
  ...p
}: { kind: RankKind; label: string; data: Rankings | null; err: string | null } & Omit<PanelProps, "tab" | "onTab" | "onOpenFull">) {
  const rows = data?.rows ?? [];
  return (
    <section className={kind === "drives" ? "rank-col rank-col-strip" : "rank-col"}>
      <header>
        <b>{label}</b>
        <span className="dim">
          {SCOPE_LABEL[p.scope]}
          {p.focus ? ` · in ${baseName(p.focus)}` : ""}
          {err && data ? ` · ${err.slice(0, 60)}` : ""}
        </span>
        <button
          className="btn end-mini"
          style={{ marginLeft: "auto" }}
          title={`Export ${label} rankings to CSV`}
          disabled={rows.length === 0}
          onClick={() =>
            downloadCsv(
              `mapio-rankings-${kind}-${p.scope}`,
              ["rank", "key", "read_bytes", "write_bytes", "total_bytes", "ops", "read_bps", "write_bps"],
              rows.map((r) => [r.rank, r.k, r.rb, r.wb, r.rb + r.wb, r.ops, Math.round(r.hr), Math.round(r.hw)]),
            )
          }
        >
          CSV
        </button>
      </header>
      <div className="rhead" aria-hidden>
        <span>#</span>
        <span>Δ</span>
        <span />
        <span>{label}</span>
        <span className="rhead-r">Total</span>
        <span className="rhead-c rbar-w">R/W</span>
        <span className="rhead-r rops">Ops</span>
        <span className="rhead-c rspark">Trend</span>
        <span className="rhead-r">Speed</span>
      </div>
      <div className="rank-scroll">
        <RankRows data={data} err={err} kind={kind} compact={false} onPath={p.onPath} onProc={p.onProc} onContext={p.onContext} />
      </div>
    </section>
  );
}
