// Offline profile preparation from one-second samples or a Drive Profile JSON.
// No device access or target selection. Output files are created exclusively.
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { base, row } from "../src/benchmarks/kit.ts";
import { calibrationMiB } from "../src/consumerMetrics.ts";
import { gaps, recoveryRows, shuffled, encryptionProfile } from "../src/benchmarks/consumer/workloads.ts";
import { toConfig } from "../src/benchProfile.ts";

const nonnegative = n => typeof n === "number" && Number.isFinite(n) && n >= 0;
export function fromSamples(input) {
  if (!Array.isArray(input) || !input.length) throw Error("Expected a chronological array of one-second samples.");
  const rows = [];
  let idle = 0;
  for (const [i,s] of input.entries()) {
    if (![s.r_bps,s.w_bps,s.r_iops,s.w_iops,s.qd_avg,s.seq_pct].every(nonnegative) || s.seq_pct > 100)
      throw Error("Invalid workload sample "+(i+1));
    const ops = s.r_iops+s.w_iops, bytes = s.r_bps+s.w_bps;
    if (!bytes && !ops) { idle++; continue; }
    if (!bytes || !ops || (s.w_bps>0)!==(s.w_iops>0) || (s.r_bps>0)!==(s.r_iops>0)) throw Error("Missing directional bytes or operation counts in sample "+(i+1));
    const bs = 2**Math.max(12,Math.min(22,Math.round(Math.log2(bytes/ops))));
    const qd = Math.max(1,Math.min(4,Math.round(s.qd_avg)));
    const seq = Math.round(s.seq_pct);
    const read = !s.w_iops ? 100 : !s.r_iops ? 0 : Math.min(99,Math.max(1,Math.round(100*s.r_iops/ops)));
    const rate = bytes/1e6;
    if (!(rate>0 && rate<=1e9)) throw Error("Invalid byte rate");
    const prior = rows.at(-1);
    const dist = seq > 0 && seq < 100 ? "sequential:"+seq : undefined;
    if (prior && !idle && prior.qd === qd && prior.bs === bs && prior.read === read && prior.seq === (seq===100) && prior.dist === dist && prior.rate_mbps === rate) {
      prior.secs++;
    } else {
      rows.push(row({name:"Capture second "+(i+1),secs:1,bs,qd,seq:seq===100,dist,read,rate_mbps:rate,delay_s:idle}));
    }
    idle = 0;
  }
  if (!rows.length) throw Error("No I/O in capture");
  return base("Calibrated consumer activity",rows,{lane:"consumer",gap_ms:0,no_retest:true,
    summary:"One-second workload model. Preserves leading and intervening idle seconds and offered byte rate. QD clamped to 1–4, request sizes rounded to powers of two from 4 KiB to 4 MiB. Phase setup and the final idle tail are excluded."});
}

export function independentPlans(report,seed) {
  const cache = calibrationMiB(report);
  if (report.config?.qd !== 1 || report.config?.bs !== 1048576) throw Error("Use a QD1 1 MiB Drive Profile for this protocol.");
  const pressure = Math.ceil(cache*1.1);
  return shuffled(gaps.Standard,seed).map(idle=>{
    const tests = recoveryRows([idle],pressure,1024,true);
    tests[0].delay_s=300;
    return base("Independent recovery "+idle+" s",tests,{lane:"consumer",gap_ms:0,no_retest:true,
      size_mb:Math.max(pressure,1024),seed,summary:"Run separately at matched occupancy and temperature. After file preparation, rest 300 s and write 110% of the measured cache. Confirm depletion from the stress trace before comparing the 1 GiB probes."});
  });
}

if (process.argv[1] && import.meta.url===pathToFileURL(process.argv[1]).href) {
  const [mode,file,outDir] = process.argv.slice(2);
  if (!outDir || !["samples","recovery","cipher-fixture"].includes(mode)) throw Error("Use samples|recovery|cipher-fixture input.json output-directory");
  const data = mode==="cipher-fixture" ? null : JSON.parse(readFileSync(file,"utf8").replace(/^\uFEFF/,""));
  const profiles = mode==="recovery" ? independentPlans(data,42) : mode==="samples" ? [fromSamples(data)] : [toConfig(encryptionProfile(128,128,true,3,42),"","Encryption validation")];
  mkdirSync(outDir,{recursive:true});
  profiles.forEach((p,i)=>writeFileSync(join(outDir,mode+"-"+(i+1)+".json"),JSON.stringify(p,null,2),{flag:"wx"}));
  console.log("Created "+profiles.length+" files. No workload started.");
}
