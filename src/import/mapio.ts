import { mkRow, mkRun } from "./common";

// Only import measured data. Never replay the saved target, job settings or paths.
export function parseMapio(text: string, file: string) {
  const invalid = (why: string): never => { throw new Error(file + ": " + why); };
  let raw: unknown;
  try { raw = JSON.parse(text.replace(/^\ufeff/, "")); }
  catch { return invalid("Invalid MapIO JSON"); }
  const object = (x: unknown): Record<string, unknown> =>
    x && typeof x === "object" && !Array.isArray(x) ? x as Record<string, unknown> : invalid("Invalid MapIO record");
  const number = (x: unknown, integer = false, min = 0) =>
    typeof x === "number" && Number.isFinite(x) && x >= min && (!integer || Number.isSafeInteger(x))
      ? x : invalid("Invalid measurement or workload field");
  const run = object(raw);
  if (run.schema_version !== 3 || run.format_version !== 2) return invalid("Unsupported MapIO result version");
  if (!Array.isArray(run.results) || typeof run.status !== "string" || typeof run.app_version !== "string")
    return invalid("Missing MapIO results, version or outcome");
  const notes = ["MapIO outcome: " + run.status, "Unranked summary. Original target, settings and time series are not loaded."];
  if (run.fixture_only) notes.push("Synthetic fixture. No performance measurement.");
  const rows = run.results.map((value, i) => {
    const r = object(value);
    if (typeof r.name !== "string" || typeof r.seq !== "boolean" || !Array.isArray(r.hist) ||
        (r.flags != null && (!Array.isArray(r.flags) || r.flags.some(x => typeof x !== "string"))))
      return invalid("Invalid MapIO row " + (i + 1));
    if (Array.isArray(r.flags) && r.flags.length) notes.push("Row " + (i + 1) + ": " + r.flags.join(", "));
    const read = number(r.read_pct, true);
    if (read > 100) return invalid("Invalid read percentage");
    const latency = (x: unknown) => x == null ? undefined : number(x);
    return mkRow({ name: r.name, seq: r.seq, bs: number(r.bs,true,1), qd: number(r.qd,true,1),
      threads: number(r.threads,true,1), read_pct: read, iops: number(r.iops), mbps: number(r.mbps),
      ios: number(number(r.ops_r,true) + number(r.ops_w,true),true), hist: r.hist.map(x => number(x,true)),
      p50_us: latency(r.p50_us), p99_us: latency(r.p99_us), p999_us: latency(r.p999_us) });
  });
  const imported=mkRun("mapio", run.app_version, file, rows, notes, number(run.when,true));
  if(run.cell!=null) {
    const c=object(run.cell);
    const host=number(c.host,true), member=number(c.member,true);
    if(host>=2**48 || member>=2**48)return invalid("Invalid group identity");
    imported.group={
      cell:{host,member,launch_ms:number(c.launch_ms,true)},
      status:run.fixture_only?"fixture":run.status,
      durable_outcome:run.durable_outcome==null?undefined:run.durable_outcome==="complete"?"complete":"incomplete",
      results:run.results.map((value,i)=>{
        const record=object(value);
        const {bs,qd,threads,seq,read_pct}=rows[i];
        return {bs,qd,threads,seq,read_pct,secs:number(record.secs),
          start_ms:record.start_ms==null?undefined:number(record.start_ms,true),
          end_ms:record.end_ms==null?undefined:number(record.end_ms,true)};
      }),
    };
  }
  return imported;
}
