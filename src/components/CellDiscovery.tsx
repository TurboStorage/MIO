import { useState, useEffect, useEffectEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { groupChannel } from "../groupPlan";

export default function CellDiscovery({plan,request,blocked}:{plan:string;request:number;blocked:boolean}) {
  const [peers,setPeers]=useState<string[]>([]);
  const [notice,setNotice]=useState("");
  const [ticket,setTicket]=useState<{plan:string;blocked:boolean}|null>(null);
  const [busy,setBusy]=useState(false);
  const search=useEffectEvent(()=>setTicket({plan,blocked}));
  useEffect(()=>{if(request)search();},[request]);
  useEffect(()=>{
    if(!ticket)return;
    let active=true;

    if(!ticket.plan || ticket.blocked){setNotice("Choose a single-drive file read profile and finish any active run first.");return;}
    setPeers([]);setBusy(true);setNotice("Looking for matching MapIO hosts on this network…");
    void invoke<string[]>("cell_find",{plan:ticket.plan}).then(found=>{
      if(!active)return;
      setPeers(found);
      setNotice(found.length?"Match the code to the host screen. Choose it to review your own target.":"No matches. On the other device, choose the same profile, open Review and select Host a group. Both devices need local multicast and firewall access for UDP port 43867 (on Linux, allow inbound UDP replies from the host's port 43867).");
    }).catch(()=>{if(active)setNotice("Local discovery is unavailable. Check this app’s network access.");})
      .finally(()=>{if(active)setBusy(false);});
    return ()=>{active=false;};
  },[ticket]);
  useEffect(()=>{setTicket(null);setBusy(false);setPeers([]);setNotice("");},[plan,blocked]);
  function select(id:string){
    const channel=new BroadcastChannel(groupChannel);
    channel.postMessage(id);channel.close();
    setNotice("Choose your local file target in Benchmark. Open Review and confirm the matching host code. Nothing has started.");
    setPeers([]);
  }
  return <>
    <button type="button" disabled={busy||blocked} onClick={()=>setTicket({plan,blocked})}>Find a host</button>
    {notice && <span role="status" style={{flexBasis:"100%",lineHeight:1.45,whiteSpace:"normal"}}>{notice}</span>}
    {peers.map(id=><button type="button" key={id} onClick={()=>select(id)}>Review with {id.match(/.{4}/g)?.join(" ")}</button>)}
  </>;
}
