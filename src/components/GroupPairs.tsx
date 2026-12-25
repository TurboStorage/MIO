import { useMemo, useState } from "react";
import {groupCode, groupWindows, type GroupRecord} from "../groupEvidence";
import type { BenchRun } from "../types";
import type { ImportedRun } from "../charts/contracts";

export function GroupPairs({runs,imported}:{runs:BenchRun[];imported:ImportedRun[]}) {
  const [first,setFirst]=useState("");
  const [second,setSecond]=useState("");
  const members=useMemo(()=>{
    const records:Array<{key:string;name:string;data:GroupRecord}>=[];
    for(const r of runs) if(r.cell && !r.fixture_only) records.push({key:"saved-"+r.id,name:r.label,data:r});
    for(const [i,r] of imported.entries()) if(r.tool==="mapio" && r.group?.cell) {
      records.push({key:"import-"+i+"-"+(r.source_digest??r.source_file),name:r.source_file,data:r.group});
    }
    return records;
  },[runs,imported]);
  if(!members.length) return null;
  const a=members.find(r=>r.key===first)??members[0];
  const paired=members.filter(r=>r.data.cell?.host===a.data.cell?.host && r.data.cell?.member!==a.data.cell?.member);
  const b=paired.find(r=>r.key===second)??paired[0];
  const rows=b ? groupWindows(a.data,b.data):[];
  const issue=rows.some(row=>row.issue);
  const option=(r:typeof a)=><option key={r.key} value={r.key}>{groupCode(r.data.cell!.member)} · {r.name}</option>;
  return <section className="dk-box" aria-label="Group read timing" style={{minWidth:0}}>
    <h3>Group read · {groupCode(a.data.cell!.host)}</h3>
    <div className="br-row" style={{flexWrap:"wrap"}}>
      <label style={{maxWidth:"100%"}}>First device <select className="be-in" style={{maxWidth:"100%"}} value={a.key} onChange={e=>{setFirst(e.target.value);setSecond("");}}>{members.map(option)}</select></label>
      {b && <label style={{maxWidth:"100%"}}>Second device <select className="be-in" style={{maxWidth:"100%"}} value={b.key} onChange={e=>setSecond(e.target.value)}>{paired.map(option)}</select></label>}
    </div>
    {!b ? <p>Import the full run JSON from a second device in this group to compare measurement windows.</p> : <>
      <p role="status">{issue ? "Check the flagged windows before comparing." : "The reported windows line up."} Verify that both system clocks were synchronized. Rates stay per device and are never summed across hosts. Imported results are unranked.</p>
      <div tabIndex={0} role="region" aria-label="Measured time on both devices" style={{maxHeight:220,overflow:"auto"}}>
        {rows.map(row=><div key={row.index} style={{paddingBlock:5}}>
          <strong>Row {row.index}</strong> · {row.gap!=null && <>{row.gap.toLocaleString()} ms apart · {row.overlap?.toLocaleString()} ms overlap </>}{row.issue}
        </div>)}
      </div>
    </>}
  </section>;
}
