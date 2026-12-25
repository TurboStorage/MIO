import test from "node:test";
import assert from "node:assert/strict";
import { encryptionProfile, shuffled } from "../../src/benchmarks/consumer/workloads.ts";
import { parseProfileJson, toConfig, exportFio } from "../../src/benchProfile.ts";
import { cipherResults } from "../../src/cryptoResults.ts";
import { calibrationMiB, rateAssessment, recoveryEstimates, repeatStats } from "../../src/consumerMetrics.ts";
import { review } from "../pts-evidence.mjs";
import { fromSamples, independentPlans } from "../consumer-study.mjs";

test("calibrated studies preserve idle gaps and isolate recovery conditions",()=>{
  const sample = {r_bps:4096,w_bps:16384,r_iops:1,w_iops:1,qd_avg:10,seq_pct:70};
  const idle = {r_bps:0,w_bps:0,r_iops:0,w_iops:0,qd_avg:0,seq_pct:0};
  const p = fromSamples([sample,sample,idle,idle,sample]);
  assert.equal(p.rows.length,2);
  assert.equal(p.rows[0].secs,2);
  assert.equal(p.rows[1].delay_s,2);
  assert.equal(p.rows[1].read,50);
  assert.equal(p.rows[1].qd,4);
  assert.equal(p.rows[1].dist,"sequential:70");
  assert.ok(parseProfileJson(JSON.stringify(p)));
  const plans = independentPlans({config:{qd:1,bs:1048576}, fills:[{fill:1,first_drop_gb:2,bytes:4e9}],
    drop_thermals:[{fill:1,at_gb:2,temp_at_drop_c:41,attribution:"no NVMe thermal-throttle counter rise at drop"}]},42);
  assert.equal(plans.length,9);
  assert.equal(new Set(plans.map(p=>p.rows[1].delay_s)).size,9);
  assert.ok(plans.every(p=>p.rows[0].pre && p.rows[0].delay_s===300 && parseProfileJson(JSON.stringify(p))));
});

test("periodic flush and shared limits round trip and refuse unsupported exports",()=>{
  const base = encryptionProfile().rows[0];
  for (const patch of [{flush_ms:100},{flush_bytes:8388608},{shared_qd:3,threads:2,qd:3}]) {
    const p = {...encryptionProfile(),sync_q1:!patch.shared_qd,rows:[{...base,...patch}]};
    const saved = parseProfileJson(JSON.stringify(p));
    assert.ok(saved);
    assert.throws(()=>exportFio(saved,"x","linux"),/native engine/);
    for(const [k,v] of Object.entries(patch)) assert.equal(toConfig(saved,"","").tests[0][k],v);
  }
});

test("encryption is file-only native work with independent rounds and matching controls", () => {
  const p = encryptionProfile(64, 4, false, 3, 12);
  const restored = parseProfileJson(JSON.stringify(p));
  assert.ok(restored);
  const cfg = toConfig(restored,"","");
  assert.equal(cfg.tests.length,21);
  assert.equal(cfg.repeat,1);
  assert.equal(new Set(p.rows.map(r=>r.id)).size,21);
  assert.equal(cfg.sync_q1,true);
  assert.equal(cfg.tests.filter(r=>r.cipher).length,15);
  assert.equal(cfg.tests.filter(r=>r.cipher==="xts256").length,3);
  assert.throws(()=>exportFio(p,"x","linux"),/Encryption/);
  const results = cfg.tests.map((r,i)=>({...r,test_spec:r,ops_w:16384,ops_r:0,passes:1,bytes_w:67108864,secs:1,
    mbps:67108864,cipher_ns:r.cipher?100000000:null,pass_mbps:[67108864],lat_avg_us:11,flags:i===3?["quiet_gate_failed"]:[]}));
  const data = cipherResults(results);
  assert.equal(data.rows.length,7);
  assert.equal(data.rows[0].passes,3);
  assert.equal(data.short,true);
  assert.equal(data.drift,0);
  assert.equal(data.rows.find(s=>s.name==="AES-GCM 256").rate,(67108864-28*16384)/1e6);
  assert.equal(data.rows.find(s=>s.name==="AES-XTS 128").share,10);
  assert.equal(cipherResults(results.slice(1)).drift,null);
  p.rows[2].read=100;
  assert.equal(parseProfileJson(JSON.stringify(p)),null);
});

test("calibrated recovery needs evidence, estimates stay in measured bounds",()=>{
  const report = {fills:[{fill:1,bytes:4e9,first_drop_gb:1.5}],
    drop_thermals:[{fill:1,at_gb:1.5,temp_at_drop_c:44,attribution:"no NVMe thermal-throttle counter rise at drop"}]};
  assert.equal(calibrationMiB(report),1431);
  report.drop_thermals[0].temp_at_drop_c=73;
  assert.throws(()=>calibrationMiB(report),/thermal/);
  const p = recoveryEstimates([{x:15,y:6,fraction:.6},{x:5,y:2,fraction:.2},{x:25,y:9,fraction:.9}]);
  assert.equal(p.times[0],12.5);
  assert.equal(p.times[1],25);
  assert.equal(p.times[2],null);
  assert.equal(p.intervals[0].gbps,.4);
  assert.equal(repeatStats([1,3,5,7]).median,4);
  assert.deepEqual(shuffled([1,2,3,4],41),shuffled([1,2,3,4],41));
});

test("rate detection stops at the first failing rate",()=>{
  const rows = [100,200,300].map(rate=>({seq:true,ops_w:10,ops_r:0,bytes_w:rate*4e6,secs:4,max_us:500,bs:1048576,
    series:[rate*1e6,rate*1e6,rate*1e6,rate*1e6],series_ms:1000,test_spec:{rate_mbps:rate}}));
  assert.equal(rateAssessment(rows).best,300);
  rows[1].max_us=101000;
  assert.equal(rateAssessment(rows).best,100);
});

test("PTS review never awards compliance from an empty deviations array",()=>{
  const r = review({standard:"SNIA SSS PTS 2.0.2",test:"IOPS",class:"PTS-C",rounds:[],deviations:[],not_run:[]});
  assert.ok(r.fail > 0 && r.review > 0);
  assert.equal(r.checks.find(c=>c.clause==="3.2").status,"fail");
});
