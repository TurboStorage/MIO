import type { Profile } from "./benchProfile";

export function groupPlan(profile: Profile, engine = "") {
  if (!["", "iocp", "io_uring", "sync", "pread"].includes(engine)) return "";
  if (!profile?.rows?.length || profile.pts || profile.sweep || profile.sprandom || profile.start_control?.name ||
      (profile.verify && profile.verify !== "off") ||
      profile.trim_prealloc_opt_in || profile.drive_map_trim_opt_in || !profile.rows.every(r =>
    !r.pre && !r.trim_opt_in && !r.replay_trace && !r.trace_pending &&
    (!r.step_kind || r.step_kind==="workload") && r.read===100 && (!r.engine || r.engine==="win32"))) return "";
  // Row IDs are local editor keys generated at load time. Preserve row order and every workload field.
  const rows = profile.rows.map(row => ({ ...row, id: undefined }));
  return JSON.stringify({ ...profile, rows },(_key,value) => value && typeof value==="object" && !Array.isArray(value)
    ? Object.fromEntries(Object.keys(value).sort().map(k=>[k,value[k]])) : value);
}

export const hostQuestion = (s:string) => /^(?:cell[, ]+)?(?:please )?(?:find|discover|look for|show)(?: me)? (?:a |the |nearby |available )*(?:mapio )?hosts?[.!?]?$/i.test(s.trim());
export const groupChannel="mapio-cell-group-1";
let picked:{id:string;until:number}|undefined;
export function rememberPeer(id:unknown) {
  if(typeof id!=="string" || !/^[A-F0-9]{12}$/.test(id))return false;
  picked={id,until:Date.now()+120000};
  return true;
}
export function selectedPeer() {
  return picked && picked.until>Date.now() ? picked.id : "";
}
