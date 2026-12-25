type Slice={v:number[];step:number;span:number};
export function slices<T extends {t:number}>(rows:T[],read:(s:T)=>number,method:"mean"|"peak"="peak",cap=240):Slice {
  if(!rows.length)return {v:[],step:1,span:0};
  const first=rows[0].t,span=rows[rows.length-1].t-first+1;
  if(!Number.isSafeInteger(span)||span<1||!Number.isSafeInteger(cap)||cap<1)return {v:[],step:1,span:0};
  const step=Math.ceil(span/cap);
  const v=new Array<number>(Math.ceil(span/step)).fill(NaN);
  const counts=new Uint32Array(v.length);
  for(const sample of rows){
    const i=Math.floor((sample.t-first)/step),value=read(sample);
    if(!Number.isInteger(i)||i<0||i>=v.length||!Number.isFinite(value)||value<0)continue;
    if(counts[i]===0)v[i]=value;
    else if(method==="mean")v[i]+=(value-v[i])/(counts[i]+1);
    else v[i]=Math.max(v[i],value);
    counts[i]++;
  }
  return {v,step,span};
}
export function sliceRows(a:Slice,b:Slice,left:string,right:string) {
  const value=(v:number)=>Number.isFinite(v)?v:null;
  return {headers:["Offset (s)","Slice (s)",left,right],rows:a.v.map((v,i)=>[
    i*a.step,Math.min(a.step,a.span-i*a.step),value(v),value(b.v[i])])};
}
