import type { BenchResult } from "../types";
import { cipherResults } from "../cryptoResults";
import { ChartExport } from "./ChartExport";

const format = (v?:number|null) => v == null ? "—" : v.toFixed(1);
export function EncryptionReport({results}:{results:BenchResult[]}) {
  const data = cipherResults(results);
  if (!data) return null;
  const peak = Math.max(1,...data.rows.map(r=>r.rate));
  const labels = ["Mode","Payload MB/s","File MB/s","vs plain · loss %","Cipher MB/s","Cipher time %","Write µs","CV %","I/Os","Passes"];
  return <section className="dk-box" aria-label="Host encryption performance">
    <div className="be-bar"><strong>Host encryption · payload throughput</strong>
      <ChartExport title="Host encryption" formats={["png"]} rows={()=>({headers:labels,rows:data.rows.map(r=>[r.name,r.rate,r.physical,r.penalty,r.cryptoRate,r.share,r.latency,r.cv,r.ops,r.passes])})}/>
    </div>
    <p className="small">Plain control drift {format(data.drift)}% · one blocking writer · file bandwidth includes all metadata inside each request</p>
    {(data.short || !data.valid || data.drift == null || data.drift > 5) && <p role="status">Exploratory run. Check sample counts, matching controls, background load and drift before comparing modes.</p>}
    <div style={{overflowX:"auto"}}><table className="bn-table">
      <thead><tr>{labels.map(h=><th key={h}>{h}</th>)}</tr></thead>
      <tbody>{data.rows.map((r,i)=><tr key={i}>
        <td>{r.name}</td><td style={{minWidth:118,textAlign:"right"}}>{format(r.rate)}
          <div style={{height:4,background:"var(--write)",width:(r.rate/peak*100)+"%"}}/></td>
        {[r.physical,r.penalty,r.cryptoRate,r.share,r.latency,r.cv].map((v,j)=><td key={j}>{format(v)}</td>)}<td>{r.ops}</td><td>{r.passes}</td>
      </tr>)}</tbody>
    </table></div>
    <p className="dim small">XTS uses 4 KiB data units. GCM and ChaCha20-Poly1305 reserve 28 bytes per request for the nonce and tag.
    Rates are medians across rounds. Loss compares with the mean of the two control medians. Timing uses the middle pass by speed. Cipher MB/s uses only time spent encrypting. Write latency starts after encryption.
    These are application-level writes on the current volume. The test does not switch BitLocker, LUKS or controller encryption.</p>
  </section>;
}
