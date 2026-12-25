import type { Profile } from "../benchProfile";
import { PTS_BENCHMARKS, ptsQdTc, ptsRoundRows } from "../benchmarks/pts-standard";
import { reportFields, missingFields, standardProfile } from "../ptsCompliance";

export function PtsControls({ profile, change, disabled }: {profile: Profile; change: (p: Profile) => void; disabled: boolean}) {
  const plan = profile.pts!;
  const sweep = plan.test === "composite_block_size" || plan.test === "dirth";
  const [qd,tc] = ptsQdTc(plan);
  const setPlan = (patch: Partial<typeof plan>) => {
    const pts = { ...plan, ...patch };
    change({ ...profile, pts, rows: ptsRoundRows(pts) });
  };
  const fields = plan.report_fields ?? {};
  const missing = missingFields(fields);
  return <fieldset disabled={disabled} style={{ border: 0, padding: 0, minWidth: 0 }}>
    <div className="be-bar">
      <label>Procedure <select value={plan.test} onChange={e => change(standardProfile({ ...plan, test: e.target.value as typeof plan.test }, !!plan.strict))}>
        {PTS_BENCHMARKS.filter(b => b.pts?.class === "client").map(b => <option key={b.id} value={b.pts!.test}>{b.name.split(": SNIA")[0]}</option>)}
      </select></label>
      <label>Class <select value={plan.class ?? "enterprise"} onChange={e => change(standardProfile({ ...plan, class: e.target.value as typeof plan.class }, !!plan.strict))}>
        <option value="client">Client · {sweep ? 100 : 75}% · WCE</option><option value="enterprise">Enterprise · 100% · WCD</option>
      </select></label>
      <label className="be-chk"><input type="checkbox" checked={!!plan.strict} onChange={e => change(standardProfile(plan, e.target.checked))}/>Strict PTS preflight</label>
    </div>
    <div className="be-bar">
      <span>{sweep ? "Preconditioning" : "Workload"} · QD{qd} × {tc} workers</span>
      {!sweep && plan.test !== "latency" && <label>Outstanding per worker <select value={plan.qd ?? ""} onChange={e => setPlan({qd:Number(e.target.value) || undefined})}>
        <option value="">Recommended</option>{[1,2,3,4,8,16,32,64,128].map(n => <option key={n}>{n}</option>)}
      </select></label>}
      {["iops","wsat","host_idle_recovery"].includes(plan.test) && <label>Workers <select value={plan.threads ?? ""} onChange={e => setPlan({threads:Number(e.target.value) || undefined})}>
        <option value="">Recommended</option>{[1,2,3,4,8,16,32].map(n => <option key={n}>{n}</option>)}
      </select></label>}
      {plan.test === "dirth" && <>
        <label>Access KiB <select value={(plan.access_bs ?? 8192)/1024} onChange={e => setPlan({access_bs:Number(e.target.value)*1024})}>{[4,8,16,32,64,128].map(n => <option key={n}>{n}</option>)}</select></label>
        <label>Read % <select value={plan.access_read_pct ?? 65} onChange={e => setPlan({access_read_pct:Number(e.target.value)})}>{[0,5,30,35,50,65,70,95,100].map(n => <option key={n}>{n}</option>)}</select></label>
      </>}
      {["iops","latency","throughput_128k","throughput_1024k"].includes(plan.test) && <label className="be-chk"><input type="checkbox" checked={!!plan.continue_past_max} onChange={e => setPlan({continue_past_max:e.target.checked})}/>Continue past round 25 until steady state</label>}
    </div>
    <p>Changing procedure, class or strict mode restores the standard settings. Raw runs erase all data and require separate confirmation.</p>
    {plan.strict && <p role="status">Physical target only. MapIO checks the plan, sector support and cache state before purge. Review recorded departures and report completeness after the run.
      {plan.class === "client" && plan.test === "dirth" ? " DIRTH disables the device cache after preconditioning and attempts to restore the original setting on exit." : ""}
      {profile.write_through || profile.pattern !== "random" || profile.burst_protocol || profile.dev_skip_quiet_gate ? " Blocked by custom I/O settings. Restore the standard settings." : ""}
    </p>}
    <details><summary>Section 5 report information · {missing.length} required fields unfilled</summary>
      <p className="dim">Saved with the profile and report. Use N/A where appropriate. The engine supplies device identity, capacity and specification version.</p>
      <div className="be-bar">{Object.entries(reportFields).map(([key,label]) => <label key={key}>{label} <input className="be-in" maxLength={256} value={fields[key] ?? ""}
        onChange={e => change({ ...profile, pts: { ...plan, report_fields: { ...fields, [key]: e.target.value } } })}/></label>)}</div>
    </details>
  </fieldset>;
}
