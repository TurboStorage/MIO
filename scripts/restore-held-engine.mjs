import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
const path='src-tauri/src/bench.rs';
const base=execFileSync('git',['show',`6c5d16f:${path}`],{encoding:'utf8'}).replaceAll('\r\n','\n');
let cur=readFileSync(path,'utf8').replaceAll('\r\n','\n');
function restore(start,end){const a=base.indexOf(start),b=base.indexOf(end,a),x=cur.indexOf(start),y=cur.indexOf(end,x);if([a,b,x,y].some(n=>n<0))throw Error(start);cur=cur.slice(0,x)+base.slice(a,b)+cur.slice(y);}
restore('    pub struct Port {\n        pub file: File,\n        pub ring:', '    pub fn thread_times() -> Option<(u64, u64)> {');
cur=cur.replace('    pub fn submission_error(_p: &Port) -> Option<u32> { None }\n','');
cur=cur.replace('    if let Some(code) = sys::submission_error(&port) { return Err(format!("SPRandom io_uring submit failed (error {code})")); }\n','');
cur=cur.replaceAll('                if let Some(code) = sys::submission_error(port) { sh.io_error(format!("io_uring submit failed (error {code})")); failed = true; }\n','');
writeFileSync(path,cur);
