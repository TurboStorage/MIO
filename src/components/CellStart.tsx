import type { CellRun } from "../types";
import {selectedPeer} from "../groupPlan";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useEffectEvent, useRef, useState } from "react";

type Session = {code:string; peers:string[]; chosen:string|null; remaining_ms:number|null; missing:number};
type Action = "host" | "find" | "join" | "release" | "close" | "poll";
const send = (action:Action, plan:string, selection="") =>
  invoke<Session|null>("cell_action", { action, selection, plan });
const label = (id:string) => id.match(/.{4}/g)?.join(" ") ?? id;

export default function CellStart({plan, start, blocked, children}:{
  plan:string;start:(identity:CellRun)=>void;blocked:boolean;children:React.ReactNode;
}) {
  const [preferred]=useState(selectedPeer);
  const [role,setRole]=useState<"host"|"find"|null>(null);
  const [session,setSession]=useState<Session|null>(null);
  const [error,setError]=useState("");
  const live=useRef(true), pending=useRef(false), version=useRef(0);
  const latest=useRef({start,blocked,plan});
  latest.current={start,blocked,plan};
  function clear(){
    version.current++; pending.current=false;
    void send("close","").catch(()=>{});
    setRole(null);setSession(null);
  }
  useEffect(()=>{
    live.current=true;
    return ()=>{live.current=false;void send("close","").catch(()=>{});};
  },[]);
  async function act(action:Action,id=""){
    if(pending.current || blocked || !live.current || !plan)return;
    const rev=version.current;
    pending.current=true;
    try{
      const next=await send(action,plan,id);
      if(!live.current || rev!==version.current || !next)return;
      if(latest.current.blocked || latest.current.plan!==plan)throw Error("Review changed. Open the group again.");
      setError("");
      if(action==="host" || action==="find")setRole(action);
      setSession(next);
      if(next.remaining_ms===0){
        clear();
        if(next.missing){setError("Some hosts did not acknowledge. This device skipped its run. Check the others.");return;}
        const host=next.chosen??next.code;
        if(![host,next.code].every(id=>/^[A-F0-9]{12}$/.test(id)) || !latest.current.plan){
          setError("Missing group identity. Review again.");return;
        }
        latest.current.start({host:parseInt(host,16),member:parseInt(next.code,16),launch_ms:Date.now()});
      }
    }catch(e){
      if(live.current && rev===version.current){clear();setError(String(e));}
    }finally{if(rev===version.current)pending.current=false;}
  }
  const tick=useEffectEvent(()=>void act("poll"));
  const countingDown=session?.remaining_ms!=null;
  useEffect(()=>{
    if(!role)return;
    if(blocked || !plan){clear();return;}
    const timer=window.setInterval(tick,countingDown ? 40 : 180);
    return ()=>window.clearInterval(timer);
  },[role,plan,blocked,countingDown]);
  return <>
    {error && <p role="alert">{error}</p>}
    {session && role ? <section style={{padding:"10px 0"}} aria-label="Group run">
      <strong>{role==="host"?"Host code":"This device"} · {label(session.code)}</strong>
      <p className="small">Match codes on both screens. Each device uses its own reviewed target. File preparation may write data. Check measurement windows after the run.</p>
      <div role="status" aria-live="polite">
        {session.remaining_ms!=null ? "Starting in "+Math.ceil(session.remaining_ms/1000)+" s"+(session.missing?" · waiting for "+session.missing+" acknowledgements":"") :
          role==="host" ? session.peers.length ? "Ready devices · "+session.peers.map(label).join(", ") : "Waiting for a device with the same profile…" :
          session.chosen ? "Armed for host "+label(session.chosen)+". The host can start this reviewed file read." :
          session.peers.length ? "Choose the code on the host." : "Finding hosts with the same profile on this local network…"}
      </div>
      <div className="br-row" style={{flexWrap:"wrap",marginTop:10}}>
        <button className="btn" onClick={clear}>Leave group</button>
        {session.remaining_ms==null && role==="host" && session.peers.length>0 &&
          <button className="btn primary" disabled={blocked} onClick={()=>void act("release",session.peers.join(","))}>Confirm and start together</button>}
        {role==="find" && !session.chosen && session.peers.map(id=>
          <button className="btn primary" key={id} onClick={()=>void act("join",id)}>Confirm and arm for {label(id)}{id===preferred ? " · selected in Cell" : ""}</button>)}
      </div>
      <p className="small dim">Leaving cancels only this device. Once the countdown starts, other devices may still run.</p>
    </section> : <>{children}<div className="br-row" style={{flexWrap:"wrap",marginTop:8}}>

      {plan && <><button className="btn" disabled={blocked} onClick={()=>void act("host")}>Host a group</button>
      <button className="btn" disabled={blocked} onClick={()=>void act("find")}>{preferred ? "Reconnect to "+label(preferred) : "Find a host"}</button></>}

    </div></>}
  </>;
}
