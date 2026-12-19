import { useEffect, useMemo, useState } from "react";
import { InfoTip } from "./InfoTip";
import {
  SPRANDOM_PRESETS,
  SPR_OP_MAX,
  SPR_OP_MIN,
  SPR_QD,
  computeSprandom,
  formatMib,
  littlesLaw,
  type SprandomSettings,
} from "../sprandomMath";

export interface SprandomCalculatorProps {
  /** Logical test file size in MiB (the row's size, or the profile's size_mb). */
  sizeMb: number;
  /** Controlled value. When omitted the component keeps its own state from defaultValue. */
  value?: SprandomSettings;
  defaultValue?: SprandomSettings;
  /** Called with the new settings on every valid edit. Invalid drafts are not reported. */
  onChange?: (next: SprandomSettings) => void;
  /** Host writes for the endurance readout, GiB. Empty leaves the endurance card blank. */
  hostWriteGb?: number;
  /** Optional measured pass, from a finished SPRandom pass at QD32, for the Little's-law check. */
  measuredIops?: number;
  measuredMeanLatencyMs?: number;
  /** Compact mode drops the explanation block (used inline in the BenchEditor table). */
  compact?: boolean;
}

const DEFAULT_VALUE: SprandomSettings = { op: 0.07, regions: 4, cacheMb: 0 };

function parseNumber(text: string): number {
  const t = text.trim();
  if (t === "") return NaN;
  return Number(t);
}

/** Text input that keeps the user's draft (for example "0.") until it parses to the controlled value. */
function DraftNumber({
  label,
  value,
  onValue,
  tip,
  unit,
  inputMode = "decimal",
  placeholder,
}: {
  label: string;
  value: number;
  onValue: (n: number) => void;
  tip: { title: string; text: string; detail?: string };
  unit?: string;
  inputMode?: "decimal" | "numeric";
  placeholder?: string;
}) {
  const [draft, setDraft] = useState(() => (Number.isFinite(value) ? String(value) : ""));
  // Keep the draft while it still parses to the controlled value (so "0." survives); otherwise show the value.
  useEffect(() => {
    setDraft((prev) => (parseNumber(prev) === value ? prev : Number.isFinite(value) ? String(value) : ""));
  }, [value]);
  const parsed = parseNumber(draft);
  const bad = draft.trim() !== "" && Number.isNaN(parsed);
  return (
    <label className="spr-field">
      <span className="spr-field-label">
        {label}
        <InfoTip title={tip.title} text={tip.text} detail={tip.detail} />
      </span>
      <span className="spr-field-input">
        <input
          type="text"
          inputMode={inputMode}
          aria-invalid={bad || undefined}
          value={draft}
          placeholder={placeholder}
          onChange={(e) => {
            const next = e.target.value;
            setDraft(next);
            const n = parseNumber(next);
            if (!Number.isNaN(n)) onValue(n);
          }}
        />
        {unit && <span className="spr-unit">{unit}</span>}
      </span>
    </label>
  );
}

export function SprandomCalculator({
  sizeMb,
  value,
  defaultValue = DEFAULT_VALUE,
  onChange,
  hostWriteGb,
  measuredIops,
  measuredMeanLatencyMs,
  compact = false,
}: SprandomCalculatorProps) {
  const [inner, setInner] = useState<SprandomSettings>(defaultValue);
  const settings = value ?? inner;
  const { op, regions, cacheMb } = settings;

  const update = (patch: Partial<SprandomSettings>) => {
    const next = { ...settings, ...patch };
    if (value === undefined) setInner(next);
    onChange?.(next);
  };

  const readout = useMemo(
    () => computeSprandom(sizeMb, { op, regions, cacheMb }, hostWriteGb),
    [sizeMb, op, regions, cacheMb, hostWriteGb],
  );

  const littleCheck = useMemo(() => {
    if (measuredIops === undefined || measuredMeanLatencyMs === undefined) return null;
    if (!(measuredIops > 0) || !(measuredMeanLatencyMs > 0)) return null;
    return littlesLaw(measuredIops, measuredMeanLatencyMs, SPR_QD);
  }, [measuredIops, measuredMeanLatencyMs]);

  const opPct = op * 100;
  const activePreset = SPRANDOM_PRESETS.find((p) => Math.abs(p.op - op) < 1e-9)?.id ?? null;
  const warnings = readout.issues;

  return (
    <section className="spr-calc" aria-label="SPRandom configurator and calculator">
      <header className="spr-calc-head">
        <strong>SPRandom configurator</strong>
        <InfoTip
          title="What SPRandom is"
          text="SPRandom is a preconditioning pass using 4 KiB random writes and a modeled distribution of region validity. It does not prove that the drive reached steady state."
          detail="It is the fio sprandom model (SanDisk). Writes are write operations: the runner needs raw-disk serial confirmation for a physical target and refuses existing-file targets, verify, and external engines."
          align="left"
        />
      </header>

      <div className="spr-presets" role="group" aria-label="Drive-class presets">
        {SPRANDOM_PRESETS.map((p) => (
          <button
            key={p.id}
            type="button"
            className={`spr-preset${activePreset === p.id ? " active" : ""}`}
            aria-pressed={activePreset === p.id}
            title={p.note}
            onClick={() => update({ op: p.op })}
          >
            {p.label}
          </button>
        ))}
      </div>

      <div className="spr-inputs">
        <DraftNumber
          label="OP ratio"
          value={Number.isFinite(opPct) ? Number(opPct.toFixed(4)) : NaN}
          onValue={(pct) => update({ op: pct / 100 })}
          unit="%"
          placeholder="7"
          tip={{
            title: "OP ratio (over-provisioning)",
            text: `Spare flash the controller keeps outside the logical capacity, as a percent of it. Engine range ${(SPR_OP_MIN * 100).toFixed(0)} % to ${(SPR_OP_MAX * 100).toFixed(0)} %.`,
            detail: "Lower spare area means higher steady-state write amplification (WAF = 0.5 / OP + 0.7 in the model). Check the drive's spec sheet; enterprise drives commonly show 28 %.",
          }}
        />
        <DraftNumber
          label="Regions"
          value={regions}
          onValue={(n) => update({ regions: n })}
          inputMode="numeric"
          placeholder="4"
          tip={{
            title: "Regions",
            text: "The physical span is split into this many equal regions. Each region gets its own rewrite probability, which builds the validity gradient.",
            detail: "More regions give a smoother gradient and smaller windows. At least 1; the runner refuses anything else. A region below 4 KiB is floored to one slot.",
          }}
        />
        <DraftNumber
          label="Cache MiB"
          value={cacheMb}
          onValue={(n) => update({ cacheMb: n })}
          unit="MiB"
          placeholder="0"
          tip={{
            title: "Cache window",
            text: "A nonzero cache size defers invalidating writes by one region, following the SPRandom cache setting.",
            detail: "The engine refuses a value larger than one modeled region. This value is not a limit on MapIO's memory allocation.",
          }}
        />
      </div>

      <div className="spr-readouts" role="list">
        <Readout
          label="Physical Span"
          value={readout.valid ? formatMib(readout.physicalMb) : "-"}
          tip={{ title: "Physical span", text: "Logical test file plus spare area: logical x (1 + OP). The precondition covers the logical file once per pass." }}
        />
        <Readout
          label="Estimated WAF"
          value={readout.valid ? readout.waf.toFixed(2) : "-"}
          tip={{ title: "Steady-state WAF", text: "Model write amplification = 0.5 / OP + 0.7. It is a model estimate, not a measured NAND counter." }}
        />
        <Readout
          label="GC Block Validity %"
          value={readout.valid ? `${readout.gcValidityPct.toFixed(1)} %` : "-"}
          tip={{ title: "GC block validity", text: "Share of blocks still holding valid data when garbage collection picks them, = (1 - 1 / WAF) x 100." }}
        />
        <Readout
          label="Region Size"
          value={readout.valid ? formatMib(readout.regionMb) : "-"}
          tip={{ title: "Region size", text: "Modeled physical span divided by the region count. The cache value may not exceed this." }}
        />
        <Readout
          label="Overwrite Fraction"
          value={readout.valid ? `${readout.overwriteFractionPct.toFixed(1)} %` : "-"}
          tip={{ title: "Overwrite fraction", text: "Extra writes beyond one full logical pass, from re-queued invalid blocks. A model estimate." }}
        />
        <Readout
          label="Est. Endurance Write"
          value={readout.enduranceWriteGb === null ? "enter host writes" : `${readout.enduranceWriteGb.toFixed(0)} GiB`}
          tip={{ title: "Estimated endurance write", text: "Host writes x WAF: the NAND program amount the model predicts for that host write volume." }}
        />
      </div>

      {readout.cacheTooLarge && (
        <p className="spr-banner spr-banner-error" role="alert">
          Cache is larger than one region ({formatMib(readout.regionMb)}). The engine refuses this row. Lower the cache or use fewer regions.
        </p>
      )}
      {!readout.cacheTooLarge && readout.cacheAtRegion && (
        <p className="spr-banner spr-banner-warn" role="status">
          Cache equals one modeled region; the engine accepts this value.
        </p>
      )}
      {warnings
        .filter((i) => i.code !== "cache-above-region" && i.code !== "cache-equals-region")
        .map((i) => (
          <p key={i.code} className={`spr-banner spr-banner-${i.level === "error" ? "error" : "warn"}`} role={i.level === "error" ? "alert" : "status"}>
            {i.text}
          </p>
        ))}

      <p className="spr-coverage">
        Logical test file: {formatMib(readout.logicalMb)}. The pass uses QD{SPR_QD}; completed coverage is not measured here.
        Units: MiB for sizes, GiB for host writes, percent for OP and validity.
      </p>

      {littleCheck && (
        <p className={`spr-banner ${littleCheck.pass ? "spr-banner-ok" : "spr-banner-warn"}`} role="status">
          Little&apos;s law: IOPS x mean latency = QD {littleCheck.observedQd.toFixed(1)} against QD{SPR_QD} ({littleCheck.deviationPct >= 0 ? "+" : ""}
          {littleCheck.deviationPct.toFixed(1)} %).{" "}
          {littleCheck.pass ? "Load applied." : "Load not applied as planned; rerun the pass."}
        </p>
      )}

      {!compact && (
        <div className="spr-explain">
          <h4>When and why to use SPRandom</h4>
          <p>
            SPRandom can be used as a modeled preconditioning pass before a benchmark. Measure steady state separately; the pass alone does not establish it.
          </p>
        </div>
      )}
    </section>
  );
}

function Readout({ label, value, tip }: { label: string; value: string; tip: { title: string; text: string } }) {
  return (
    <div className="spr-readout" role="listitem">
      <span className="spr-readout-label">
        {label}
        <InfoTip title={tip.title} text={tip.text} />
      </span>
      <strong className="spr-readout-value">{value}</strong>
    </div>
  );
}
