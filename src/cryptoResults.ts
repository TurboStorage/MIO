import type { BenchResult } from "./types";
import { cipherLabels } from "./benchmarks/consumer/workloads";
import { repeatStats } from "./consumerMetrics";

export function cipherResults(results: BenchResult[]) {
  const encrypted = results.filter(r => r.test_spec?.cipher);
  if (!encrypted.length) return null;
  const first = encrypted[0];
  const same = (r:BenchResult) => r.bs === first.bs && r.seq === first.seq && r.qd === 1 && r.threads === 1 &&
    r.ops_w > 0 && !r.ops_r && r.bytes_w === first.bytes_w && !r.errors_tolerated;
  const controls = results.filter(r => !r.test_spec?.cipher && /^Plain control · (before|after)$/.test(r.name) && same(r));
  const before = controls.filter(r=>r.name.endsWith("before"));
  const after = controls.filter(r=>r.name.endsWith("after"));
  const median = (rows:BenchResult[]) => repeatStats(rows.map(r=>r.mbps))?.median ?? rows[0]?.mbps ?? 0;
  const pair = before.length > 0 && before.length === after.length
    && results.indexOf(controls[0]) < results.indexOf(first) && results.indexOf(controls[controls.length-1]) > results.indexOf(encrypted[encrypted.length-1]);
  const baseline = pair ? (median(before) + median(after))/2e6 : 0;
  const drift = baseline > 0 ? Math.abs(median(before)-median(after))/1e6/baseline*100 : null;
  const groups = new Map<string,BenchResult[]>();
  for (const r of results.filter(r => r.test_spec?.cipher || controls.includes(r))) {
    const key = [r.test_spec?.cipher || r.name,r.bs,r.seq,r.bytes_w].join("/");
    if (!groups.has(key)) groups.set(key,[]);
    groups.get(key)!.push(r);
  }
  const rows = Array.from(groups.values()).map(group => {
    const sorted = [...group].sort((a,b)=>a.mbps-b.mbps);
    const r = sorted[Math.floor(group.length/2)];
    const cipher = r.test_spec?.cipher;
    const record = cipher && !cipher.startsWith("xts");
    const useful = r.bytes_w - (record ? r.ops_w*28 : 0);
    const speed = median(group)/1e6;
    const rate = r.bytes_w ? speed * useful/r.bytes_w : 0;
    const transform = r.cipher_ns && r.cipher_ns > 0 ? r.cipher_ns / 1e9 : null;
    const stats = repeatStats(group.flatMap(v=>v.pass_mbps?.length ? v.pass_mbps : [v.mbps]));
    return {name:cipher ? cipherLabels[cipher] : r.name,rate, physical:speed,
      penalty:baseline && same(r) && cipher ? (1-rate/baseline)*100 : null,
      share:transform && r.secs > 0 ? 100*transform/r.secs : null,
      cryptoRate:transform ? useful/1e6/transform : null,
      latency:r.lat_avg_us,cv:stats?.cv,ops:r.ops_w, passes:stats?.count ?? r.passes};
  });
  return {drift,rows,valid:encrypted.every(same),short:results.some(r => r.flags?.some(f=>["too_few_ios","quiet_gate_failed","partial","throttled"].includes(f)))};
}
