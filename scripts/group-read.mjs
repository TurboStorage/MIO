// Each operator starts one local participant. No remote commands, paths or profiles.
import { mkdirSync, readFileSync, writeFileSync, linkSync, unlinkSync, lstatSync, realpathSync } from 'node:fs';
import { createHash, randomUUID } from 'node:crypto';
import { join, resolve, dirname, basename } from 'node:path';
import { pathToFileURL } from 'node:url';
import { spawn } from 'node:child_process';
import { setTimeout as delay } from 'node:timers/promises';

function check(ok, message) { if (!ok) throw Error(message); }
const hash = data => createHash('sha256').update(data).digest('hex');
const mono = () => Number(process.hrtime.bigint() / 1000000n);
const profile = {drive:'', size_mb:16, secs:5, label:'Group file read', repeat:1, unbuffered:false,
  write_through:false, tests:[{name:'4 KiB read',bs:4096,qd:1,threads:1,seq:true,read_pct:100,ramp:0,secs:5}]};
const config = JSON.stringify(profile);
function publish(dir, key, value) {
  const tmp = join(dir, randomUUID()+'.part');
  writeFileSync(tmp, JSON.stringify(value), {flag:'wx',mode:0o600});
  try { linkSync(tmp, join(dir,key+'.json')); } finally { unlinkSync(tmp); }
}
function load(dir, key) {
  const file = join(dir,key+'.json');
  try {
    const st=lstatSync(file);
    check(st.isFile() && st.size<=32768, 'Invalid or oversized participant record');
    return JSON.parse(readFileSync(file,'utf8'));
  } catch(e) { if(e.code==='ENOENT') return undefined; throw e; }
}
function roster(names) {
  check(Array.isArray(names) && names.length>=2 && names.length<=32 && new Set(names).size===names.length &&
    names.every(s=>typeof s==='string' && /^[a-z][a-z0-9-]{0,23}$/.test(s)), 'Use 2 to 32 distinct lowercase aliases');
  return names;
}
function validate(plan, id) {
  check(plan && plan.id===id && /^[a-f0-9-]{36}$/.test(id) && plan.profile===hash(config), 'Unknown session or profile');
  roster(plan.hosts);
  check(Number.isSafeInteger(plan.expires) && plan.expires>Date.now() && plan.expires<=Date.now()+305000, 'Expired or invalid session');
  return plan;
}
async function wait(read, ms) {
  const limit=mono()+ms;
  do { const value=read(); if(value) return value; await delay(100); } while(mono()<limit);
  throw Error('Missing participants or release signal');
}
export function result(run) {
  const r=run.results?.[0];
  check(run.durable_outcome==='complete' && run.status==='completed' && Array.isArray(run.results) && run.results.length===1 &&
    r.bs===4096 && r.qd===1 && r.threads===1 && r.seq===true && r.read_pct===100 &&
    r.ops_w===0 && r.bytes_w===0 && r.ops_r>0 && r.ops_r*4096===r.bytes_r &&
    Number.isSafeInteger(r.start_ms) && Number.isSafeInteger(r.end_ms) && r.end_ms>r.start_ms &&
    Number.isFinite(r.secs) && r.secs>0, 'Incomplete or unexpected workload');
  // No raw trace, metadata, identifiers or paths cross the machine boundary.
  return {start:r.start_ms,end:r.end_ms,seconds:r.secs,reads:r.ops_r,bytes:r.bytes_r,
    flags:Array.isArray(r.flags)?r.flags.length:null,lowCount:Array.isArray(r.too_few_ios)?r.too_few_ios.length>0:null};
}
export function summarize(rows, start) {
  check(rows.length>=2 && rows.every(r=>r && [r.start,r.end,r.bytes,r.reads,r.launch].every(Number.isSafeInteger) &&
    r.start>=start-100 && r.end>r.start && r.reads>0 && r.bytes===4096*r.reads && Number.isFinite(r.seconds) && r.seconds>0),
    'Invalid host result');
  const spread=Math.max(...rows.map(r=>r.start))-Math.min(...rows.map(r=>r.start));
  const overlap=Math.max(0,Math.min(...rows.map(r=>r.end))-Math.max(...rows.map(r=>r.start)));
  const warnings=[];
  if (spread>100 || overlap<4900 || rows.some(r=>Math.abs(r.launch-start)>100)) warnings.push('window-mismatch');
  if (rows.some(r=>Math.abs(r.end-r.start-r.seconds*1000)>100 || Math.abs(r.seconds-5)>0.1)) warnings.push('duration-mismatch');
  if (rows.some(r=>Math.abs(r.clockStepMs??0)>100)) warnings.push('clock-step');
  if (rows.some(r=>r.flags!==0 || r.lowCount!==false)) warnings.push('inspect-local-validity');
  return {status:warnings.length?'review':'aligned-by-reported-time',spreadMs:spread,overlapMs:overlap,warnings,hosts:rows};
}
async function lead(dir,hosts) {
  roster(hosts);
  const id=randomUUID(), expires=Date.now()+300000;
  mkdirSync(dir,{mode:0o700});
  publish(dir,'session',{id,expires,hosts,profile:hash(config)});
  console.log('Session',id);
  const all=key=>hosts.map(h=>load(dir,key+'-'+h));
  const entries=await wait(()=>{const v=all('ready');return v.every(Boolean)&&v;},240000);
  check(entries.every((r,i)=>r.id===id && r.alias===hosts[i] && r.profile===hash(config)), 'Participant mismatch');
  const start=Date.now()+5000;
  publish(dir,'start',{id,start});
  const rows=await wait(()=>{const v=all('done');return v.every(Boolean)&&v;},45000).catch(()=>all('done'));
  if (!rows.every((r,i)=>r?.id===id && r.alias===hosts[i] && r.ok===true)) {
    const participants=hosts.map((alias,i)=>({alias,state:rows[i]?.id!==id || rows[i]?.alias!==alias ?
      'missing':rows[i].ok===true?'completed':'failed'}));
    publish(dir,'summary',{status:'incomplete',participants});
    throw Error('Incomplete session. Inspect participant logs.');
  }
  const summary=summarize(rows.map(({alias,launch,clockStepMs,sha256,start,end,seconds,reads,bytes,flags,lowCount})=>{
    check(/^[0-9a-f]{64}$/.test(sha256) && Number.isSafeInteger(clockStepMs) &&
      (flags==null || Number.isSafeInteger(flags)) && (lowCount==null || typeof lowCount==='boolean'), 'Invalid evidence fields');
    return {alias,launch,clockStepMs,sha256,start,end,seconds,reads,bytes,flags,lowCount};
  }),start);
  publish(dir,'summary',summary);
  console.log('Spread (ms)',summary.spreadMs,'Overlap (ms)',summary.overlapMs,summary.warnings);
}
async function joinRead(dir,[id,alias,exe,file,out]) {
  const plan=validate(load(dir,'session'),id);
  check(plan.hosts.includes(alias),'Unknown participant');
  check(!load(dir,'start'),'Session already started');
  const target=realpathSync(file), binary=realpathSync(exe);
  const stat=lstatSync(target);
  check(stat.isFile() && stat.size===16777216 && lstatSync(binary).isFile(),'Select an existing 16 MiB file and a local CLI');
  const local=join(realpathSync(dirname(resolve(out))),basename(resolve(out)));
  check(!local.toLowerCase().startsWith(realpathSync(dir).toLowerCase()),'Keep private results outside the shared session');
  mkdirSync(local,{mode:0o700});
  const cfg=join(local,'profile.json'), raw=join(local,'result.json');
  writeFileSync(cfg,config,{flag:'wx',mode:0o600});
  publish(dir,'ready-'+alias,{id,alias,profile:hash(config)});
  try {
    const signal=await wait(()=>load(dir,'start'),Math.min(245000,plan.expires-Date.now()));
    const wall=Date.now(), tick=mono(), left=signal.start-wall, due=tick+left;
    check(signal.id===id && Number.isSafeInteger(signal.start) && left>=250 && left<=10000 && signal.start<plan.expires,'Invalid start time');
    while (due>mono()) await delay(Math.max(1,Math.min(200,due-mono())));
    const launch=Date.now(), tick0=mono();
    check(Math.abs(launch-signal.start)<=100,'Clock changed or late start (ms) '+(launch-signal.start));
    await new Promise((ok,fail)=>{
      const child=spawn(binary,['--config',cfg,'--existing-file',target,'--out',raw],
        {shell:false,stdio:'ignore',windowsHide:true,cwd:local,timeout:30000,killSignal:'SIGKILL'});
      child.once('error',fail);
      child.once('close',code=>code===0?ok():fail(Error('CLI failed or timed out')));
    });
    const clockStepMs=(Date.now()-launch)-(mono()-tick0);
    const after=lstatSync(target);
    check(after.size===stat.size && after.mtimeMs===stat.mtimeMs && after.ino===stat.ino,'Input changed');
    check(lstatSync(raw).size<=67108864,'Result too large');
    const body=readFileSync(raw);
    publish(dir,'done-'+alias,{id,alias,ok:true,launch,clockStepMs,sha256:hash(body),...result(JSON.parse(body))});
  } catch(e) { publish(dir,'done-'+alias,{id,alias,ok:false}); throw e; }
}
if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href===import.meta.url) {
  const [op,dir,...args]=process.argv.slice(2);
  if(op==='lead') await lead(dir,args);
  else if(op==='join' && args.length===5) await joinRead(dir,args);
  else throw Error('Use lead NEW_FOLDER ALIAS ALIAS ... or join FOLDER SESSION ALIAS LOCAL_CLI INPUT_FILE NEW_PRIVATE_FOLDER');
}
