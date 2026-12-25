// Offline evidence review. Reads a saved BenchRun or PtsReport from a local JSON file.
// No Tauri process, device access, external calls, or automatic publication.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const required = ["test_date","report_date","operator","system","board","cpu","dram","adapter","interposer","storage","peripherals","os","filesystem","software","manufacturer","interface","form_factor","media"];
const hasText = v => typeof v === "string" && !!v.trim();
const pos = n => Number.isFinite(n) && n > 0;
const seriesCount = (r, name) => r.series?.find(s=>s.name===name)?.samples?.length ?? 0;

export function review(input) {
  const r = input?.pts ?? input;
  if (!hasText(r?.test) || !Array.isArray(r.deviations) || !Array.isArray(r.rounds)) throw Error("A MapIO PTS report is required.");
  const checks = [];
  const check = (clause, label, ok, detail = "") => checks.push({clause,label,status:ok == null ? "review" : ok ? "pass" : "fail",detail});
  const client = r.class === "PTS-C";
  const sweep = /Composite|DIRTH/.test(r.test);
  const dirth = /DIRTH/.test(r.test);
  const ch = /^IOPS/.test(r.test) ? 7 : /^Throughput/.test(r.test) ? 8 : /^Latency/.test(r.test) ? 9 :
    /^Write Saturation/.test(r.test) ? 10 : /^Host Idle/.test(r.test) ? 11 : /^Cross Stimulus/.test(r.test) ? 12 : dirth ? 14 : sweep ? 13 : null;
  check("1","Version, drive class and procedure identified",!!ch && /2\.0\.2/.test(r.standard) && (client || r.class === "PTS-E"));
  check("1.1","Direct I/O and whole device target",r.unbuffered === true && pos(r.user_capacity_bytes) && r.target_bytes === r.user_capacity_bytes);
  check("3.2","Purge record",hasText(r.purge?.method),r.purge?.method ?? "Missing purge evidence");
  check("3.4","Class-specific address range",r.active_range_pct === (client && !sweep ? 75 : 100));
  check("3.5","Data pattern",input.config?.pattern == null ? null : input.config.pattern === "random","Verify the input configuration against the run manifest.");
  check("3.6","Outstanding I/O and workers",pos(r.qd) && pos(r.threads));
  check("3.7","Volatile write cache and host write-through",r.write_cache_enabled === client && r.write_through === false);
  const missing = required.filter(k => !hasText(r.report_fields?.[k]));
  check("5.1–5.4","Operator, hardware, software, device and dates",!missing.length && [r.purge?.model,r.purge?.firmware,r.purge?.identify_serial].every(hasText),missing.join(", "));
  check("6","Tool and platform evidence",null,"Review RNG, alignment, timing continuity, driver and CPU limits independently.");
  check("4","No unexecuted cells",Array.isArray(r.not_run) && !r.not_run.length);
  if ([7,8,9,13,14].includes(ch)) {
    check(ch+".2","Sequential preconditioning byte count",pos(r.user_capacity_bytes) && r.wipc_bytes_written >= r.user_capacity_bytes*2);
    const [start,end] = r.measurement_window ?? [];
    const cells = {7:56,8:2,9:9,13:49,14:49}[ch];
    check("2.1.24 / 4","Five-round window and convergence",start >= 1 && end-start === 4 && end <= r.rounds.length &&
      r.rounds.slice(start-1,end).every(round=>round.length === cells) && !!r.tracked?.length && r.tracked.every(t => t.window?.steady === true &&
      Number.isFinite(t.window.range_pct) && t.window.range_pct <= 20 && Math.abs(t.window.slope_pct) <= 10));
    check(ch+".2","Standard cell time",r.cell_secs === 60);
  }
  if (ch === 7 || ch === 9) {
    const sizes = ch === 7 ? [1048576,131072,65536,32768,16384,8192,4096,512] : [8192,4096,512];
    const reads = ch === 7 ? [100,95,65,50,35,5,0] : [100,65,0];
    const expected = reads.flatMap(p => sizes.map(b => [p,b]));
    check(ch+".2","Full ordered read and block-size matrix",!!r.rounds.length && r.rounds.every(row=>row.length === expected.length && expected.every(([p,b],i)=>row[i].read_pct === p && row[i].bs === b)));
    if (ch === 9) check("9.1","One outstanding request",r.qd === 1 && r.threads === 1);
  }
  if (ch === 8) {
    const bytes = r.test.includes("128") ? 131072 : 1048576;
    check("8.2","Both throughput directions",!!r.rounds.length && r.rounds.every(row=>row.length === 2 && row.every((c,i)=>c.bs === bytes && c.read_pct === (i ? 0 : 100))));
  }
  if (ch === 10) {
    const written = r.wsat_minute_bytes ?? [];
    check("10.2","WSAT stop and cumulative bytes",hasText(r.wsat_stop) && written.length > 0 && written.at(-1) === r.wsat_bytes_written);
    check("10.3.3","Time, TGBW and drive-write plot inputs",written.length > 1 && written.length === r.wsat_minutes?.length && written.every((n,i)=>pos(n) && (!i || n >= written[i-1])));
  }
  if (ch === 11) {
    check("11.2","Preconditioning minutes",seriesCount(r,"HIR pre-conditioning") > 0);
    for (const ws of ["WS1","WS2","WS3","WS5","WS10"]) check("11.2",ws+" cycles and baseline",seriesCount(r,ws+" write bursts") === 360 && seriesCount(r,ws+" return to baseline") === 360);
  }
  if (ch === 12) {
    check("12.2","8 h, 6 h and 8 h minute series",[480,360,480].every((n,i)=>r.series?.[i]?.samples?.length >= n));
    check("12.3","Segment maxima and recovery timing",r.xsr_segments?.length === 3 && Number.isFinite(r.bw_recovery_secs));
  }
  if (sweep) {
    const tc = [32,16,8,6,4,2,1];
    const pairs = tc.flatMap(t=>tc.map(q=>[t,q])).sort((a,b)=>b[0]*b[1]-a[0]*a[1] || b[0]-a[0]);
    check(ch+".2","All 49 demand points in order",r.pts_oio_curve?.length === 49 && pairs.every(([t,q],i)=>r.pts_oio_curve[i].tc===t && r.pts_oio_curve[i].qd===q));
    check(ch+".3","System CPU coverage",!!r.rounds.length && r.rounds.every(row=>row.every(c=>Number.isFinite(c.sys_cpu_pct))) &&
      !!r.series?.length && r.series.every(s=>s.samples.every(m=>Number.isFinite(m.sys_cpu_pct))));
    check(ch+".3","Three response histograms and markers",r.pts_iops_markers?.length === 3 && r.pts_histograms?.length === 3 && r.pts_histograms.every(h=>h.bins?.length>0));
    if (dirth && client) check("14.3.3.1.1","Client cache transition",r.sweep_cache_disabled === true);
  }
  check("All","Engine departures",!r.deviations.length,r.deviations.join(" / "));
  check(ch===14?"14.4":ch+".3","Publication review",null,"Inspect the exported report, headers, confidence data and individual plots. Passing checks do not certify compliance.");
  const count = status => checks.filter(c=>c.status===status).length;
  return {test:r.test,standard:r.standard,driveClass:r.class,strict:!!r.strict,verdict:count("fail")?"departures or missing evidence":"manual review required",pass:count("pass"),fail:count("fail"),review:count("review"),checks};
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (!process.argv[2]) throw Error("Usage: node scripts/pts-evidence.mjs saved-run.json");
  const results = process.argv.slice(2).map(path=>review(JSON.parse(readFileSync(path,"utf8").replace(/^\uFEFF/,""))));
  console.log(JSON.stringify(results,null,2));
  if (results.some(r=>r.fail)) process.exitCode=1;
}
