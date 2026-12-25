import { calibrationMiB } from "../consumerMetrics";
import { shuffled, encryptionProfile } from "../benchmarks/consumer/workloads";
import { useState } from "react";
import { base, KB, row } from "../benchmarks/kit";
import { bursts, concurrent, gaps, mix, recoveryRows, loadSweep, rates } from "../benchmarks/consumer/workloads";
import type { Profile, Row } from "../benchProfile";
import type { WorkloadStream } from "../types";

const burstOptions = [
  ["Small updates",16,1,60], ["Desktop",256,5,30], ["Photos",1024,2,30], ["Copies",5120,10,10],
  ["Game",10240,5,10], ["Project",25600,30,5], ["Pressure (seconds)",30,10,10], ["Variable",100,1,10],
] as const;
const initial = { count: 10, lo: 5120, hi: 5120, min: 10, max: 10, seed: 1, stress: 4096, share: 100, overrun: 0, probe: 1024, trim: 0, delay: 0, qd: 1, threads: 1, window: 64, size: 4096, block: 1024, limit: 0 };
const blocks = [4,8,16,32,64,128,256,512,1024,2048,4096];

export function ConsumerBuilder({ change, disabled }: { change: (p: Profile) => void; disabled: boolean }) {
  const [kind, setKind] = useState("Transfer");
  const [opts, update] = useState(initial);
  const [timed, setTimed] = useState(false);
  const [idle, setIdle] = useState(gaps.Quick.join(", "));
  const [probe, setProbe] = useState<Parameters<typeof recoveryRows>[6]>("write");
  const [restress, setRestress] = useState(true);
  const [access, setAccess] = useState("shuffle");
  const [shuffle,setShuffle] = useState(false);
  const [repeats,setRepeats] = useState(1);
  const [fillLevels,setFillLevels] = useState("");
  const [ballast,setBallast] = useState(0);
  const [settle,setSettle] = useState(0);
  const [source,setSource] = useState("");
  const [encSize,setEncSize] = useState(256);
  const [encSeq,setEncSeq] = useState(true);
  const [compareTrim, setCompareTrim] = useState(false);
  const [depthScope,setDepthScope] = useState("each");
  const globalDepth = depthScope === "total";
  const [flush,setFlush] = useState("off");
  const [interval,setInterval] = useState(100);
  const periodic = kind === "Transfer" && flush !== "off";
  const [byBytes, setByBytes] = useState(false);
  const [shares, setShares] = useState("30,15,20,20,15");
  const [caps, setCaps] = useState(rates.join(", "));
  const [error, setError] = useState("");
  const field = (key: keyof typeof initial, label: string, min = 1, max = 4294967295) =>
    <label>{label} <input className="be-in" type="number" min={min} max={max} style={{width: 90}} value={opts[key]}
      onChange={e => update({...opts, [key]: Number(e.target.value)})}/></label>;
  const stress = Math.ceil(opts.stress * opts.share / 100) + opts.overrun;
  const parse = (s: string) => s.split(",").map(t => t.trim() === "" ? NaN : Number(t));
  const good = (a: number[]) => a.every(n => Number.isSafeInteger(n) && n >= 0 && n <= 4294967295);
  function build() {
    const o = opts;
    const fail = (text: string) => setError(text);
    if (!good(Object.values(o)) || !o.qd || !o.threads || o.qd > 4 || o.threads > 4) return fail("Use whole numbers and QD and stream counts from 1 to 4.");
    if (kind === "Encryption") {
      if (!Number.isSafeInteger(encSize) || encSize < 8 || encSize > 1048576 || encSize*1024 % o.block || !Number.isInteger(repeats) || repeats < 1 || repeats > 100)
        return fail("Choose 8–1048576 MiB divisible by the block size and 1–100 passes.");
      if (o.limit && 7*encSize*repeats > o.limit*1024) return fail("Encryption rows exceed the planning budget.");
      change(encryptionProfile(encSize,o.block,encSeq,repeats,shuffle ? o.seed : undefined));
      setError("");
      return;
    }
    if (globalDepth && kind !== "Read under load" && o.qd % o.threads) return fail("To split aggregate QD equally, use a multiple of the number of workers.");
    if (periodic && (!Number.isSafeInteger(interval) || interval < 1 || interval > 4294967295 || o.qd !== 1 || depthScope === "shared"))
      return fail("Periodic flush needs QD1 per worker, no shared pool and a positive whole interval.");
    const levels = kind === "Transfer" && fillLevels.trim() ? parse(fillLevels) : [];
    if (!good(levels) || levels.some((n,i) => n > 95 || (i > 0 && n <= levels[i-1])) || (levels.length && (!Number.isSafeInteger(ballast) || ballast < 1 || o.threads !== 1)))
      return fail("Use increasing fill targets through 95%, one worker and a separate positive ballast budget.");
    if (!Number.isInteger(repeats) || repeats < 1 || repeats > 100 || !good([settle])) return fail("Use 1–100 passes and a whole nonnegative settling time.");
    let rows: Row[];
    let span = 8192;
    if (kind === "Bursts") {
      if (!o.lo || o.hi < o.lo || o.max < o.min || !o.count || o.count > 1000) return fail("Use ascending ranges, positive sizes and 1–1000 bursts.");
      rows = bursts(o.lo,o.hi,o.min,o.max,o.count,o.seed,timed);
    } else if (kind === "Recovery") {
      const list = shuffle ? shuffled(parse(idle), o.seed) : parse(idle);
      if (!good(list) || list.length > 1000 || !o.probe || !stress || !o.share || o.share > 100 || o.trim > 100) return fail("Check the idle list, stress, probe size and percentages.");
      if (o.trim && probe !== "write") return fail("Use a write probe after TRIM so reads never sample discarded data.");
      rows = recoveryRows(list,stress,o.probe,restress,o.trim,o.delay,probe);
      if (o.trim && compareTrim) rows = [
        ...recoveryRows(list,stress,o.probe,true).map(r => ({...r,name:"Retained · "+r.name})),
        ...rows.map(r => ({...r,name:"Reclaimed · "+r.name})),
      ];
      rows = rows.map(r => r.pre ? {...r,delay_s:settle} : r);
      span = Math.max(stress,o.probe);
    } else if (kind === "Read under load" || kind === "Rate search") {
      const list = parse(caps);
      if (!good(list) || list.length > 1000 || list.some(n => n > 1e9)) return fail("Enter comma-separated MB/s caps, with zero for unlimited.");
      const ratesToRun = shuffle ? shuffled(list, o.seed) : list;
      rows = kind === "Rate search" ? ratesToRun.map(n => row({name:n ? n+" MB/s" : "Unlimited", seq:true, bs:1024*KB, read:0, rate_mbps:n || undefined, secs:10})) : loadSweep(ratesToRun);
    } else if (kind === "Size mix") {
      const values = parse(shares);
      if (!good(values) || values.length !== 5 || values.reduce((a,b) => a+b,0) !== 100) return fail("Enter five nonnegative whole percentages totaling 100.");
      rows = [mix("Mixed size writes", [4,16,64,128,1024], values, 0, byBytes)];
    } else {
      if (!o.size || !o.window || (access === "sequential" && o.window > 100)) return fail("Enter a positive transfer size and valid locality parameter.");
      const seq = kind === "Transfer";
      if (o.size * 1024 % (o.threads * o.block)) return fail("Choose a transfer divisible by the number of streams and block size.");
      span = Math.max(o.size, o.threads * 1024);
      rows = [row({ name: seq ? "Consumer transfer" : access + ":" + o.window, seq, bs: o.block * KB, read: 0,
        stop: "bytes", stopVal: o.size, split_bytes: true, file_count: o.threads, dist: seq ? undefined : access + ":" + o.window })];
    }
    if (kind !== "Read under load") rows = rows.map(r => r.step_kind || (kind === "Recovery" && !r.pre) ? r :
      { ...r, qd: globalDepth ? o.qd/o.threads : o.qd, threads: o.threads,
        shared_qd: depthScope === "shared" ? o.qd : undefined,
        flush_bytes: periodic && flush === "MiB" ? interval * 1048576 : undefined,
        flush_ms: periodic && flush === "ms" ? interval : undefined,
        fsync_at_close: periodic || undefined });
    const passes = ["Transfer","Rate search","Size mix","Locality","Read under load"].includes(kind) ? repeats : 1;
    if (levels.length && passes > 1) return fail("A fullness sweep takes one base row. Run it once per level.");
    const explicitPasses = passes > 1 && rows.every(r => r.stop === "bytes");
    if (explicitPasses) rows = Array.from({length:passes},() => rows.map(r => ({...r,id:row().id}))).flat();
    const planned = Math.max(1,levels.length) * (explicitPasses ? 1 : passes) * rows.reduce((n,r) => n + (r.stop === "bytes" && !r.read ? r.stopVal ?? 0 : 0),0);
    if (o.limit && (rows.some(r => !r.step_kind && r.read < 100 && r.stop !== "bytes") || planned > o.limit * 1024)) return fail("Write target exceeds the budget or includes time-based writes. Change the settings or remove the planning limit.");
    setError("");
    change(base("Consumer · " + kind, rows, { lane: "consumer", seed: o.seed, size_mb: span, no_retest: true, gap_ms: 0,
      repeat: explicitPasses ? 1 : passes, headline_policy: "median",
      ...(levels.length ? {sweep:{kind:"fullness" as const, levels_pct:levels, max_fill_gib:ballast}} : {}),
      ...(periodic ? { sync_q1: true, tuning: { loop_mode: "batch" as const } } : {}),
      summary: "Synthetic consumer workload. " + planned.toLocaleString() + " MiB of byte-targeted writes, excluding preparation, timed activity and in-flight overshoot." }));
  }
  return <details className="be-card"><summary>Consumer workload builder · transfers, bursts and recovery</summary>
    <fieldset disabled={disabled} style={{border:0,padding:0,minWidth:0}}>
      <div className="be-bar">
        <label>Workload <select value={kind} onChange={e => {setKind(e.target.value); setError("");}}>
          {["Transfer","Locality","Size mix","Encryption","Bursts","Recovery","Read under load","Rate search"].map(t => <option key={t}>{t}</option>)}
        </select></label>
        {kind !== "Read under load" && kind !== "Encryption" && <>
          <label>Depth scope <select value={depthScope} onChange={e => setDepthScope(e.target.value)}>
            <option value="each">Per worker</option><option value="total">Aggregate · equal split</option><option value="shared">Aggregate · dynamic</option>
          </select></label>
          {field("qd","QD",1,4)}{field("threads","Workers",1,4)}
          <span>Up to QD{depthScope !== "each" ? opts.qd : opts.qd * opts.threads}{kind === "Recovery" ? " during stress" : ""}</span>
        </>}
        {field("seed","Seed",0)}
        {!["Bursts","Recovery"].includes(kind) && <label>Passes per row <input type="number" min={1} max={100} value={repeats} onChange={e => setRepeats(Number(e.target.value))}/></label>}
        {["Encryption","Recovery","Rate search","Read under load"].includes(kind) && <label><input type="checkbox" checked={shuffle} onChange={e => setShuffle(e.target.checked)}/>Shuffle conditions by seed</label>}
      </div>
      <div className="be-bar">
        {kind === "Encryption" && <>
          <label>MiB per row <input className="be-in" type="number" min={8} value={encSize} onChange={e=>setEncSize(Number(e.target.value))}/></label>
          <label>Request KiB <select value={opts.block} onChange={e=>update({...opts,block:Number(e.target.value)})}>{blocks.map(n=><option key={n}>{n}</option>)}</select></label>
          <label>Access <select value={encSeq ? "seq" : "rnd"} onChange={e=>setEncSeq(e.target.value==="seq")}><option value="seq">Sequential</option><option value="rnd">Random overwrite</option></select></label>
          <p>Plain control → two AES-XTS modes, two AES-GCM modes and ChaCha20-Poly1305 → plain control. One blocking QD1 writer on a disposable file. {7*encSize*repeats} MiB of measured traffic plus file preparation.</p>
          <p className="dim">XTS uses 4 KiB data units. Authenticated records include a 12-byte nonce and 16-byte tag per request. No drive keys or system settings change.</p>
        </>}
        {(kind === "Transfer" || kind === "Locality") && <>
          <label>Block KiB <select value={opts.block} onChange={e => update({...opts,block:Number(e.target.value)})}>{blocks.map(b => <option key={b}>{b}</option>)}</select></label>
          <select aria-label="Transfer size preset" value="" onChange={e => update({...opts,size:Number(e.target.value)})}><option disabled value="">Transfer size</option>
            {[256,1024,4096,10240,25600,51200,102400].map(n => <option key={n} value={n}>{n} MiB</option>)}</select>
          {field("size","Total MiB")}
          {kind === "Transfer" && <>
            <label>Volume fill % <input placeholder="Optional · 0, 50, 90" value={fillLevels} onChange={e => setFillLevels(e.target.value)}/></label>
            {fillLevels.trim() && <label>Ballast limit GiB <input type="number" min={1} value={ballast} onChange={e => setBallast(Number(e.target.value))}/></label>}
            <label>Flush per worker <select value={flush} onChange={e => setFlush(e.target.value)}>
              <option value="off">Off</option><option value="MiB">Every N MiB</option><option value="ms">Every N ms</option>
            </select></label>
            {periodic && <><label>Interval <input type="number" min={1} value={interval} onChange={e => setInterval(Number(e.target.value))}/></label>
              <span>Blocking QD1. Flush on the first completed write at or past the interval, plus a final flush.</span></>}
          </>}
          {kind === "Locality" && <><select aria-label="Pattern" value={access} onChange={e => {setAccess(e.target.value);update({...opts,window:64});}}>
            <option value="shuffle">Shuffle windows</option><option value="chunk">Random chunks</option><option value="sequential">Mixed</option>
          </select>{field("window",access === "sequential" ? "Sequential %" : "Window MiB")}</>}
        </>}
        {kind === "Bursts" && <>
          <select aria-label="Burst preset" value="" onChange={e => {
            const [name,lo,min,count] = burstOptions[Number(e.target.value)];
            setTimed(name.startsWith("Pressure"));
            update({...opts,lo,min,count,hi:name === "Variable" ? 10240 : lo,max:name === "Variable" ? 60 : min});
          }}><option disabled value="">Burst preset</option>{burstOptions.map(([name],i) => <option key={name} value={i}>{name}</option>)}</select>
          <label><input type="checkbox" checked={timed} onChange={e => setTimed(e.target.checked)}/>Time-based</label>
          {field("lo",timed ? "Min s" : "Min MiB")}{field("hi",timed ? "Max s" : "Max MiB")}{field("min","Min idle s",0)}{field("max","Max idle s",0)}{field("count","Bursts",1,1000)}
        </>}
        {kind === "Size mix" && <>
          <label>Shares for 4, 16, 64, 128, 1024 KiB <input value={shares} onChange={e => setShares(e.target.value)}/></label>
          <label><input type="checkbox" checked={byBytes} onChange={e => setByBytes(e.target.checked)}/>By bytes</label>
          <span>Rounded to whole operation percentages. Review the resulting mix below. Small shares may round to zero.</span>
        </>}
        {(kind === "Read under load" || kind === "Rate search") && <label>Writer MB/s · 0 unlimited <input value={caps} size={36} onChange={e => setCaps(e.target.value)}/></label>}
        {kind === "Recovery" && <>
          <label>Calibrate from Drive Profile JSON <input type="file" accept=".json" onChange={async e => {
            const file = e.target.files?.[0];
            if (!file) return;
            try {
              const mib = calibrationMiB(JSON.parse(await file.text()));
              update(prev => ({...prev,stress:mib}));
              setSource(file.name+" · "+mib+" MiB at first drop. Check drive and occupancy before applying.");
              setError("");
            } catch (err) { setSource(""); setError(String(err)); }
          }}/></label>
          {source && <span>{source}</span>}
          {field("stress","Reference cache MiB")}{field("share","Pressure %",1,100)}{field("overrun","Extra MiB",0)}
          <label>QD1 probe <select value={probe} onChange={e => setProbe(e.target.value as typeof probe)}>
            {Object.entries({write:"1 MiB write",read:"4 KiB read",assets:"128 KiB read",copy:"1 MiB read",small:"4 KiB write",mixed:"4 KiB 70/30"}).map(([k,v]) => <option key={k} value={k}>{v}</option>)}
          </select></label>
          {probe === "write" && field("probe","Probe MiB")}
          <select aria-label="Idle preset" value="" onChange={e => setIdle(e.target.value)}><option value="" disabled>Idle preset</option>{Object.entries(gaps).map(([k,v]) => <option key={k} value={v.join(", ")}>{k}</option>)}</select>
          <label>Idle seconds <input value={idle} onChange={e => setIdle(e.target.value)}/></label>
          <label><input type="checkbox" checked={restress || !!opts.trim} disabled={!!opts.trim} onChange={e => setRestress(e.target.checked)}/>Repeat stress before each probe</label>
          {(restress || !!opts.trim) && <label>Rest before each stress (s) <input type="number" min={0} value={settle} onChange={e => setSettle(Number(e.target.value))}/></label>}
          {field("trim","TRIM % of span",0,100)}{!!opts.trim && field("delay","Delay before TRIM (s)",0)}
          {!!opts.trim && <label><input type="checkbox" checked={compareTrim} onChange={e => setCompareTrim(e.target.checked)}/>Run retained-data controls first (adds writes)</label>}
          <span>{stress} MiB per stress phase. Each TRIM step needs separate opt-in. Repeated stress does not guarantee identical cache state. Use Drive Profile for drop detection.</span>
        </>}
      </div>
      <div className="be-bar">{field("limit","Planned write limit GiB",0)}
        <span>0 disables the planning check. Excludes preparation and later edits.</span>
        <button type="button" onClick={build}>Replace profile with editable rows</button>
      </div>
      {error && <p role="alert">{error}</p>}
    </fieldset>
  </details>;
}

export function StreamFields({r, change, disabled}: {r: Row; change: (patch: Partial<Row>) => void; disabled: boolean}) {
  if (!r.streams) return null;
  const streams = r.streams;
  function apply(next: WorkloadStream[]) {
    if (!next.length || next.some(s => s.threads < 1 || s.qd < 1)) return;
    const {threads, qd, bs, seq, read} = concurrent(r.name,next);
    change({streams:next, threads, qd, bs, seq, read});
  }
  function edit(index: number, patch: Partial<WorkloadStream>) {
    apply(streams.map((s,i) => i === index ? {...s,...patch} : s));
  }
  return <fieldset disabled={disabled}><legend>Concurrent streams · aggregate QD{streams.reduce((sum,s) => sum+s.qd*s.threads,0)}</legend>
    <label>Shared depth limit <input type="number" min={1} placeholder="Off" value={r.shared_qd ?? ""} onChange={e => change({shared_qd:e.target.value ? Number(e.target.value) : undefined})}/></label>
    {streams.map((s,i) => <div className="be-bar" key={i}><label>Stream <input value={s.name} onChange={e => edit(i,{name:e.target.value})}/></label>
      <button type="button" disabled={streams.length <= 1} onClick={() => apply(streams.filter((_,j) => j !== i))}>Remove</button>
      <label>Block KiB <select value={s.bs/KB} onChange={e => edit(i,{bs:Number(e.target.value)*KB})}>{blocks.map(b => <option key={b}>{b}</option>)}</select></label>
      <label><input type="checkbox" checked={s.seq} onChange={e => edit(i,{seq:e.target.checked})}/>Sequential</label>
      {(["qd","threads","read_pct","rate_mbps"] as const).map(key => <label key={key}>{{qd:"QD",threads:"Workers",read_pct:"Read %",rate_mbps:"MB/s"}[key]}
        <input type="number" style={{width:78}} value={s[key] ?? ""}
          min={key === "read_pct" ? 0 : 1} max={key === "read_pct" ? 100 : undefined} placeholder="Free"
          onChange={e => edit(i,{[key]:e.target.value === "" && key === "rate_mbps" ? undefined : Number(e.target.value)})}/></label>)}
    </div>)}
    <button type="button" onClick={() => apply([...streams,{name:"Stream "+(streams.length+1),bs:128*KB,qd:1,threads:1,read_pct:0,seq:true}])}>Add stream</button>
    <span>Stream fields take precedence over the row summary.</span>
  </fieldset>;
}
