import { useId } from "react";
import { ENGINE_LIMITS, engineProfilePatch, type NativeEngine, type Profile } from "../benchProfile";
import { InfoTip } from "./InfoTip";
import { BENCH_HELP } from "../benchHelp/benchHelp";

type Props = {
  profile: Profile;
  onChange: (next: Profile) => void;
  disabled: boolean;
  /** When true, omits affinity/CPU-pinning/sync controls that are shown separately, or shows all when false. */
  compact?: boolean;
  /** The setup wizard selects the engine with cards, so omit the duplicate selector. */
  selectedNativeEngine?: NativeEngine;
};

function NumField({
  v,
  onChange,
  min = 0,
  w = 54,
  ph = "",
  disabled,
}: {
  v: number | undefined;
  onChange: (n: number | undefined) => void;
  min?: number;
  w?: number;
  ph?: string;
  disabled: boolean;
}) {
  return (
    <input
      className="be-in mono"
      style={{ width: w }}
      type="number"
      min={min}
      placeholder={ph}
      disabled={disabled}
      value={v ?? ""}
      onChange={(e) => {
        const raw = e.target.value.trim();
        onChange(raw === "" ? undefined : Math.max(min, Number(raw) || 0));
      }}
    />
  );
}

/**
 * Shared engine, pinning, polling, batching, clock, and OS-scheduling tuning controls.
 * Used in the Benchmark setup wizard; the selected drive's profile supplies the values.
 */
export default function TuningControls({ profile, onChange, disabled, selectedNativeEngine }: Props) {
  const set = (patch: Partial<Profile>) => onChange({ ...profile, ...patch });
  const setTuning = (patch: Partial<NonNullable<Profile["tuning"]>>) =>
    set({ tuning: { ...(profile.tuning ?? {}), ...patch } });
  const affinityId = useId();
  const activeEngine = selectedNativeEngine ?? ((profile.tuning?.engine as string) === "default" ? "native" : (profile.tuning?.engine ?? "native"));
  const isLibaio = activeEngine === "libaio";
  const isPreadv2 = activeEngine === "preadv2";
  const isIoring = activeEngine === "ioring";
  const isPassthrough = activeEngine === "passthrough";
  const supportsRegistered = isIoring;
  const supportsPoll = !isLibaio && !isPreadv2;
  const supportsBatching = !isLibaio && !isPreadv2;
  const supportsSyncQ1 = !isLibaio;

  return (
    <div className="be-tuning-controls">
      <div className="be-row" style={{ flexWrap: "wrap", gap: "var(--sp-3)" }}>
        <label htmlFor={affinityId} title="Worker CPU placement. Record this setting when comparing runs. DiskSpd: round robin = its default (-ag, group-aware round robin); none = -n; auto = no equivalent (MapIO picks the CPUs and the result records them); spread, P/E and processor-group modes: none verified. fio: round robin = cpus_allowed + cpus_allowed_policy=split; none = no cpus_allowed; auto and the other modes: none verified.">
          Affinity <InfoTip {...BENCH_HELP.affinity} />
          <select
            id={affinityId}
            value={profile.affinity ?? "auto"}
            onChange={(e) => set({ affinity: e.target.value as Profile["affinity"] })}
            disabled={disabled}
          >
            <option value="auto">Auto (one L3 cache domain)</option>
            <option value="none">None (OS)</option>
            <option value="round_robin">Round-robin</option>
            <option value="spread_cores">Spread cores</option>
            <option value="l3_local">L3 local</option>
            <option value="p_first">P cores first</option>
            <option value="e_first">E cores first</option>
            <option value="groups">Spread processor groups</option>
          </select>
        </label>
        <label title="First logical CPU for pinning modes. DiskSpd: no direct equivalent; fio: no direct equivalent.">
          Start CPU
          <NumField v={profile.affinity_start} onChange={(n) => set({ affinity_start: n })} min={0} w={46} ph="0" disabled={disabled} />
        </label>
        <label title="Explicit CPU list; overrides the affinity mode. DiskSpd: -a#,# (explicit list); fio: cpus_allowed=list.">
          CPU list
          <input
            className="be-in"
            style={{ width: 92 }}
            placeholder="e.g. 0,1,2,3"
            disabled={disabled}
            value={(profile.affinity_list ?? []).join(",")}
            onChange={(e) => {
              const list = e.target.value
                .split(/[,\s]+/)
                .map((s) => Number(s.trim()))
                .filter((n) => Number.isInteger(n) && n >= 0);
              set({ affinity_list: list.length ? list : undefined });
            }}
          />
        </label>
        {supportsSyncQ1 && (
          <label className="be-chk" title="Blocking positional I/O at QD1 instead of asynchronous completion. DiskSpd: none (always overlapped I/O); fio: ioengine=psync (sync engine at QD1).">
            <input type="checkbox" checked={!!profile.sync_q1} onChange={(e) => set({ sync_q1: e.target.checked, sync_q1_auto: undefined })} disabled={disabled} /> Sync Q1
          </label>
        )}
        {!isLibaio && (
          <label className="be-chk" title="Stamp each completion entry individually instead of once per batch. DiskSpd: no equivalent; fio: no equivalent (MapIO timing detail).">
            <input type="checkbox" checked={!!profile.per_entry_stamp} onChange={(e) => set({ per_entry_stamp: e.target.checked })} disabled={disabled} /> Per-entry stamp
          </label>
        )}
      </div>

      <div className="be-row" style={{ flexWrap: "wrap", gap: "var(--sp-3)", marginTop: "var(--sp-2)" }}>
        {!selectedNativeEngine && <label title="I/O engine: Native (IOCP / io_uring), IoRing (Windows 11 22H2+), NVMe passthrough (raw NVMe only), or the Linux-only libaio and preadv2 engines. DiskSpd: none (it always uses overlapped I/O); fio: ioengine= (windowsaio, io_uring, libaio, pvsync2 for preadv2, io_uring_cmd with cmd_type=nvme for passthrough on Linux); IoRing has no fio equivalent.">
          Engine
          <select
            value={(profile.tuning?.engine as string) === "default" ? "native" : (profile.tuning?.engine ?? "native")}
            onChange={(e) => {
              // engineProfilePatch clears the RWF flags when the engine leaves preadv2 and turns Sync Q1 on for preadv2 (io_knobs.rs).
              onChange(engineProfilePatch(profile, e.target.value as NativeEngine));
            }}
            disabled={disabled}
          >
            <option value="native">Native (IOCP / io_uring)</option>
            <option value="ioring">IoRing (Windows)</option>
            <option value="passthrough">NVMe passthrough (raw)</option>
            <option value="libaio" title="Linux only">Libaio (Linux only)</option>
            <option value="preadv2" title="Linux only">preadv2 (Linux only)</option>
          </select>
        </label>}
        {(isLibaio || isPreadv2) && (
          <span style={{ fontSize: "var(--fs-sm)", opacity: 0.8 }} title="Linux only. Mirrors the refusal rules in src-tauri/src/bench/io_knobs.rs.">
            {isLibaio ? ENGINE_LIMITS.libaio : ENGINE_LIMITS.preadv2}
          </span>
        )}
        {isPreadv2 && (
          <>
            <label className="be-chk" title="RWF_HIPRI: polled-completion hint to the kernel. DiskSpd: none; fio: pvsync2 hipri=1.">
              <input type="checkbox" checked={!!profile.tuning?.rwf_hipri} onChange={(e) => setTuning({ rwf_hipri: e.target.checked })} disabled={disabled} /> RWF hipri
            </label>
            <label className="be-chk" title="RWF_DSYNC: per-request data sync. DiskSpd: none; fio: no per-request equivalent (the fio export says so).">
              <input type="checkbox" checked={!!profile.tuning?.rwf_dsync} onChange={(e) => setTuning({ rwf_dsync: e.target.checked })} disabled={disabled} /> RWF dsync
            </label>
            {/* io_knobs.rs: "RWF_NOWAIT on buffered I/O returns EAGAIN ... turn unbuffered on with it, or turn RWF_NOWAIT off." */}
            <label className="be-chk" title={profile.unbuffered ? "RWF_NOWAIT. DiskSpd: none; fio: pvsync2 nowait=1." : "RWF_NOWAIT needs unbuffered I/O (io_knobs.rs): turn No file cache on to use it. DiskSpd: none; fio: pvsync2 nowait=1."}>
              <input type="checkbox" checked={!!profile.tuning?.rwf_nowait} onChange={(e) => setTuning({ rwf_nowait: e.target.checked })} disabled={disabled || (!profile.unbuffered && !profile.tuning?.rwf_nowait)} /> RWF nowait
            </label>
          </>
        )}
        {supportsRegistered && (
          <label className="be-chk" title="Register request buffers and file with the engine (io_uring fixed buffers/files, or IoRing registration). Refused on IOCP. DiskSpd: none; fio: fixedbufs=1 and registerfiles=1 (io_uring).">
            <input type="checkbox" checked={!!profile.tuning?.registered} onChange={(e) => setTuning({ registered: e.target.checked })} disabled={disabled} /> Registered
          </label>
        )}
        {supportsPoll && (
          <label title="Completion polling: spin (busy poll, both systems); iopoll and sqpoll are Linux io_uring setups. DiskSpd: none; fio: hipri=1 (IOPOLL), sqthread_poll=1 (SQPOLL), io_uring only; spin has no direct fio equivalent.">
            Poll
            <select value={profile.tuning?.poll ?? "none"} onChange={(e) => setTuning({ poll: e.target.value as "none" | "spin" | "iopoll" | "sqpoll" })} disabled={disabled}>
              <option value="none">None</option>
              <option value="spin">Spin (both)</option>
              {!isPassthrough && <option value="iopoll">IOPOLL (Linux)</option>}
              {!isPassthrough && <option value="sqpoll">SQPOLL (Linux)</option>}
            </select>
          </label>
        )}
        {supportsBatching && (
          <label title="Requests submitted per call. Empty = no batching. Must not exceed QD. DiskSpd: none; fio: iodepth_batch_submit.">
            Submit batch
            <NumField v={profile.tuning?.submit_batch} onChange={(n) => setTuning({ submit_batch: n || undefined })} min={0} w={46} ph="0" disabled={disabled} />
          </label>
        )}
        <label title="Minimum completions returned by one wait. Empty = 1. DiskSpd: none; fio: iodepth_batch_complete_min.">
          Reap min
          <NumField v={profile.tuning?.reap_min} onChange={(n) => setTuning({ reap_min: n || undefined })} min={0} w={46} ph="1" disabled={disabled} />
        </label>
        <label title="Maximum completions returned by one wait. Empty = 64. DiskSpd: none; fio: iodepth_batch_complete_max.">
          Reap max
          <NumField v={profile.tuning?.reap_max} onChange={(n) => setTuning({ reap_max: n || undefined })} min={0} w={46} ph="64" disabled={disabled} />
        </label>
      </div>

      <div className="be-row" style={{ flexWrap: "wrap", gap: "var(--sp-3)", marginTop: "var(--sp-2)" }}>
        <label title="Completion loop: lookaside resubmits each completed request; batch resubmits all before waiting. A profile that does not set it runs batch (the engine default); the built-in tests set lookaside. DiskSpd: no direct switch; fio: no direct switch, nearest is iodepth_batch_submit / iodepth_batch_complete (batching).">
          Loop
          <select value={profile.tuning?.loop_mode ?? "batch"} onChange={(e) => setTuning({ loop_mode: e.target.value as "batch" | "lookaside" })} disabled={disabled}>
            <option value="lookaside">Lookaside</option>
            <option value="batch">Batch</option>
          </select>
        </label>
        <label title="Per-request accounting: full (hist + OIO) or lean (counters only). DiskSpd: -L turns latency stats on; fio: always records clat (disable_clat turns it off).">
          Stats
          <select value={profile.tuning?.stats ?? "full"} onChange={(e) => setTuning({ stats: e.target.value as "full" | "lean" })} disabled={disabled}>
            <option value="full">Full</option>
            <option value="lean">Lean</option>
          </select>
        </label>
        <label title="Clock read: per submit or batch turnaround. DiskSpd: no direct equivalent; fio: no direct equivalent.">
          Clock
          <select value={profile.tuning?.clock ?? "submit"} onChange={(e) => setTuning({ clock: e.target.value as "submit" | "batch" })} disabled={disabled}>
            <option value="submit">Per submit</option>
            <option value="batch">Batch</option>
          </select>
        </label>
        <label title="Worker thread OS priority. DiskSpd: none (process priority is set outside); fio: nice / prio.">
          Priority
          <select value={profile.tuning?.priority ?? "normal"} onChange={(e) => setTuning({ priority: e.target.value as "normal" | "above_normal" | "highest" })} disabled={disabled}>
            <option value="normal">Normal</option>
            <option value="above_normal">Above normal</option>
            <option value="highest">Highest</option>
          </select>
        </label>
        <label title="File open flags: MapIO default or compatibility mode with no access hint. Compatibility (diskspd) opens files the way DiskSpd does. DiskSpd: -Sh (FILE_FLAG_NO_BUFFERING + FILE_FLAG_WRITE_THROUGH); fio: direct=1 (+ sync=1 for write-through).">
          Open
          <select value={profile.tuning?.open ?? "mapio"} onChange={(e) => setTuning({ open: e.target.value as "mapio" | "diskspd" })} disabled={disabled}>
            <option value="mapio">MapIO</option>
            <option value="diskspd">Compatibility</option>
          </select>
        </label>
        <label className="be-chk" title="Record worker CPU cycles via QueryThreadCycleTime. DiskSpd: no equivalent; fio: no equivalent.">
          <input type="checkbox" checked={!!profile.tuning?.cycles} onChange={(e) => setTuning({ cycles: e.target.checked })} disabled={disabled} /> Cycles
        </label>
        <label className="be-chk" title="Allocate the whole test file before the fill (fallocate on Linux; SetFileValidData on Windows, which needs SeManageVolumePrivilege). Off = size only. The fill still writes every byte. Needs the profile's TRIM / preallocation opt-in (set in the setup wizard); without it the setting is not sent. DiskSpd: no switch (-c creates the file); fio: fallocate= (posix/native).">
          <input type="checkbox" checked={!!profile.tuning?.prealloc} onChange={(e) => setTuning({ prealloc: e.target.checked || undefined })} disabled={disabled || (profile.trim_prealloc_opt_in !== true && !profile.tuning?.prealloc)} /> Prealloc
        </label>
      </div>
    </div>
  );
}
