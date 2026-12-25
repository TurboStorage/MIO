import { demandPlots } from "../../src/ptsCharts.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { consumerWorkloads, bursts, recoveryRows, mix } from "../../src/benchmarks/consumer/workloads.ts";
import { parseProfileJson, toConfig, exportFio, stepRefusal } from "../../src/benchProfile.ts";
import { PTS_BENCHMARKS } from "../../src/benchmarks/pts-standard.ts";
import { standardProfile, missingFields } from "../../src/ptsCompliance.ts";
import { bufferDemand, writeCurve, rollingFloor, latencyCurve, stallBounds, recoveryCurve, firstObserved } from "../../src/consumerMetrics.ts";

test("consumer profiles survive JSON import and reach native configuration", () => {
  assert.equal(consumerWorkloads.length,16);
  for (const p of consumerWorkloads) {
    const round = parseProfileJson(JSON.stringify(p));
    assert.ok(round,p.id);
    assert.deepEqual(toConfig(round,"","").tests,JSON.parse(JSON.stringify(toConfig(p,"","").tests)));
    assert.equal(toConfig(round,"","").no_retest,true);
    if (p.rows.some(r => r.streams || r.dist?.startsWith("shuffle:"))) assert.throws(() => exportFio(p,"/tmp/test","linux"), /require MapIO/);
  }
  const profile = structuredClone(consumerWorkloads.find(p => p.id === "consumer-load"));
  const s = profile.rows[1].streams;
  assert.equal(s[1].rate_mbps,10);
  s[1].rate_mbps = -1;
  assert.equal(parseProfileJson(JSON.stringify(profile)),null);
});

test("seeded bursts, byte weighting and explicit reclamation", () => {
  const sample = seed => bursts(1,100,5,10,10,seed).map(r => [r.stopVal,r.delay_s]);
  assert.deepEqual(sample(42),sample(42));
  assert.notDeepEqual(sample(42),sample(41));
  assert.equal(sample(42)[0][1],0);
  assert.deepEqual(mix("a",[4,16],[50,50],0,true).size_mix.map(s => s.pct),[80,20]);
  const rows = recoveryRows([0,15],4096,1024,true,50,5);
  assert.deepEqual(rows.map(r => r.step_kind ?? "io"),["io","idle","trim","io","io","idle","trim","io"]);
  assert.equal(rows[2].trim_opt_in,false);
  assert.equal(rows[2].trim_pct,50);
  assert.equal(rows.at(-1).delay_s,15);
  assert.match(stepRefusal(rows[2],{}),/opt-in/);
});

test("consumer charts separate decimal MB/s, bytes/s and latency counts", () => {
  const r = {series:[1e6,2e6,4e6,0],series_ms:500,ops_w:8,ops_r:0};
  assert.deepEqual(writeCurve(r).at(-1),{x:.0035,y:0});
  assert.equal(rollingFloor(r,1),1.5);
  assert.equal(rollingFloor(r,10),null);
  const queue = bufferDemand(r,2);
  assert.equal(queue.peakMiB,1e6/1048576);
  assert.equal(queue.endMiB,queue.peakMiB);
  assert.deepEqual(writeCurve({...r,ops_r:1}),[]);
  const hist = Array(192).fill(0);
  hist[112] = 3;
  assert.equal(stallBounds(hist,10),"3");
  assert.equal(stallBounds(hist,50),"0");
  const spec = consumerWorkloads.find(p => p.id === "consumer-load").rows[1];
  const load = {test_spec:spec,stream_results:[{ops_r:2000,lat:{p99_us:42}},{ops_w:10,mbps:7}]};
  assert.deepEqual(latencyCurve([load]),[{x:7,y:42}]);
  load.stream_results[0].ops_r = 2;
  assert.deepEqual(latencyCurve([load]),[]);
  const b = {outcome:"recovered_then_dropped",idle_s:60,recovered_bytes:2e9,recovered_vs_fill_cache:.95};
  const points = recoveryCurve([b,{...b,hot_s:1},{...b,outcome:"stopped"}]);
  assert.equal(points.length,1);
  assert.equal(firstObserved(points,.9),60);
  assert.equal(firstObserved(points,1),undefined);
});

test("demand plots require complete measurement windows for CPU bars", () => {
  const levels = [1,2,4,6,8,16,32];
  const points = levels.flatMap(tc => levels.map(qd => ({tc,qd,toio:tc*qd,iops:500*tc*qd,art_us:50})));
  const r = {pts_oio_curve:points,measurement_window:[1,5],
    rounds:Array.from({length:5},() => points.map(p => ({iops:p.iops,sys_cpu_pct:42}))),
    series:[{name:"DIRTH pre-conditioning",samples:[{elapsed_s:60,iops:500}]}]};
  const html = demandPlots(r).join("");
  assert.match(html,/TC32, QD32: 42 % CPU/);
  assert.match(html,/Demand variation at TC32/);
  assert.match(html,/Demand intensity/);
  assert.doesNotMatch(html,/NaN|undefined/);
  r.rounds.pop();
  assert.match(demandPlots(r).join(""),/No complete five-round CPU series/);
});

test("strict PTS restores class-specific settings and clears all short cuts and format changes", () => {
  assert.equal(PTS_BENCHMARKS.length,18);
  for (const b of PTS_BENCHMARKS) {
    const p = standardProfile({...b.pts,active_range_gib:1,cell_secs:2,lba_format:0,wipc_cap_secs:1,report_fields:{operator:"Test"}},true);
    assert.equal(p.write_through,false);
    assert.equal(p.pts.strict,true);
    assert.equal(p.pts.cell_secs,undefined);
    assert.equal(p.pts.active_range_gib,undefined);
    assert.equal(p.pts.lba_format,undefined);
    assert.equal(p.pts.wipc_cap_secs,undefined);
    assert.ok(!missingFields(p.pts.report_fields).includes("operator"));
    assert.deepEqual(parseProfileJson(JSON.stringify(p))?.pts,p.pts);
  }
});
