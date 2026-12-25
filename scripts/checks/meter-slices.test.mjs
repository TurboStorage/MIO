import assert from "node:assert/strict";
import {test} from "node:test";
import { slices, sliceRows } from "../../src/meterSlices.ts";

test("queue averages ignore missing seconds and do not silently become maxima",()=>{
 const readings=[{t:0,v:2},{t:1,v:8},{t:2,v:NaN},{t:4,v:0},{t:7,v:1}];
 const mean=slices(readings,r=>r.v,"mean",4),peak=slices(readings,r=>r.v,"peak",4);
 assert.deepEqual(mean.v,[5,NaN,0,1]);
 assert.deepEqual(peak.v,[8,NaN,0,1]);
 assert.deepEqual(sliceRows(mean,peak,"Mean","Peak").rows,[[0,2,5,8],[2,2,null,null],[4,2,0,0],[6,2,1,1]]);
});
test("the first point survives a long interval and the tail uses its real width",()=>{
 const meter=slices([{t:17,v:3},{t:1000017,v:4}],r=>r.v,"peak",3);
 assert.equal(meter.v.length,3);
 assert.equal(meter.v[0],3);
 assert.deepEqual(sliceRows(meter,meter,"Read","Write").rows[2],[666668,333333,4,4]);
});
