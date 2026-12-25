import { test } from "node:test";
import assert from "node:assert/strict";
import { groupPlan } from "../../src/groupPlan.ts";
import { benchmark } from "../../src/benchmarks/prosumer/locality-response-fingerprint.ts";
import { groupWindows } from "../../src/groupEvidence.ts";

test("the same preset opened on independent machines pairs without sharing editor IDs", () => {
  const guest = structuredClone(benchmark);
  guest.rows.forEach((r,i) => { r.id = "other-machine-" + i; });
  const digestInput = groupPlan(benchmark);
  assert.ok(digestInput);
  assert.ok(digestInput === groupPlan(guest), "Local row IDs changed the pairing digest");
  assert.notEqual(digestInput, groupPlan({ ...guest, name:"Different profile" }));
  assert.notEqual(digestInput, groupPlan({ ...guest, rows:guest.rows.toReversed() }));
  guest.rows[0].qd++;
  assert.notEqual(digestInput, groupPlan(guest));
});

test("generated steps and write-capable overrides cannot join a file read", () => {
  for (const engine of ["diskspd","fio-windowsaio","elbencho"]) assert.equal(groupPlan(benchmark,engine), "");
  assert.equal(groupPlan(benchmark,"iocp"), groupPlan(benchmark,"io_uring"));
  for (const override of [{sprandom:true},{start_control:{name:"signal"}},{verify:"on_read"},{pts:{}}, {sweep:{}}, {verify:"write_then_verify"}, {trim_prealloc_opt_in:true}])
    assert.equal(groupPlan({...benchmark,...override}), "");
  for (const override of [{pre:true},{trim_opt_in:true},{replay_trace:"trace"},{read:70},{engine:"dstorage"}])
    assert.equal(groupPlan({...benchmark,rows:[{...benchmark.rows[0],...override}]}), "");
});

test("group comparison checks both edges and accepts exactly 100 ms", () => {
  function member(id, start, end) {
    return {cell:{host:7,member:id},status:"completed",results:[{bs:4096,threads:1,qd:1,seq:true,read_pct:100,start_ms:start,end_ms:end,secs:(end-start)/1000}]};
  }
  const compare = (start,end)=>groupWindows(member(1,1000,6000),member(2,start,end))[0];
  assert.equal(compare(1100,6100).issue,"");
  assert.equal(compare(1101,6100).issue,"Different windows");
  assert.equal(compare(1100,6101).issue,"Different windows");
  assert.equal(compare(6000,11000).issue,"No overlap");
});
