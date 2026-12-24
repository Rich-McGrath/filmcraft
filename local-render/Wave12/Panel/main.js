"use strict";
const p=require('premierepro'), fs=require('uxp').storage.localFileSystem;
const version='FilmCraft Render 1.1.1';
const status=s=>document.getElementById('status').textContent=s;
let root=null,busy=false;
const norm=s=>String(s).replace(/\\/g,'/').replace(/^file:\/+/i,'').replace(/^\/\/\?\//,'').replace(/\/+/g,'/').replace(/^\/([A-Za-z]:)/,'$1').replace(/\/$/,'').toLowerCase();
const fail=s=>{throw Error(s)};
const write=async(d,n,s)=>{let f=await d.createFile(n,{overwrite:true});await f.write(s)};
async function session(folder){
 const proj=await p.Project.getActiveProject();
 if(!proj)fail('No project selected');
 const want=norm(folder.nativePath)+'/filmcraftrender.prproj';
 const actual=norm(proj.path);
 if(actual!==want){
  if(folder.name==='Wave12')await write(folder,'connection-error.txt','Project '+actual+' expected '+want);
  fail('Active '+actual+' / expected '+want);
 }
 const seq=await proj.getActiveSequence();
 if(!seq||seq.name!=='FilmCraftRender')fail('Select FilmCraftRender sequence');
 return {proj,seq};
}
function getTextValue(k){
 if(k&&typeof k.getText==='function')return {text:k,value:k.getText()};
 let v=k&&k.value;
 if(v&&typeof v.getText==='function')return {text:v,value:v.getText()};
 if(v&&typeof v==='object'&&'value' in v)v=v.value;
 return {value:v};
}
async function apply(proj,clip,fields){
 const changes=fields.filter(c=>JSON.stringify(c.initial)!==JSON.stringify(c.value));
 if(!changes.length)return;
 const chain=await clip.getComponentChain(), params=[];
 for(let i=0,n=await chain.getComponentCount();i<n;i++){
  const comp=await chain.getComponentAtIndex(i);
  for(let j=0,m=await comp.getParamCount();j<m;j++){
   try{
    const param=await comp.getParam(j);
    let result={};
    try{result=getTextValue(await param.getStartValue())}catch(e){}
    if(typeof result.value!=='string')try{
      const sample=getTextValue(await param.getValueAtTime(p.TickTime.createWithSeconds(0)));
      if(typeof sample.value==='string')result=sample;
    }catch(e){}
     if(['number','string','boolean'].includes(typeof result.value))params.push({param,value:result.value,text:result.text});
   }catch(e){}
  }
 }
 for(const c of changes){
  let matches=params.filter(a=>a.value===c.initial);
  if(matches.length!==1||c.kind!=='text')matches=matches.filter(a=>a.param.displayName===c.name);
  if(matches.length!==1)fail('No unique writable '+c.kind+' parameter. Candidates '+matches.length+', readable strings '+params.filter(x=>typeof x.value==='string').length);
  const param=matches[0].param;
  if(await param.isTimeVarying())fail('Animated control cannot be replaced safely');
  const rich=matches[0].text;
  if(rich){
   if(!rich.isUniformStyling())fail('Multiple source text runs cannot be preserved');
   rich.setText(c.value);
  }
  const key=await param.createKeyframe(rich||c.value);
  proj.lockedAccess(()=>{const action=param.createSetValueAction(key,true);proj.executeTransaction(a=>a.addAction(action),'FilmCraft edit')});
  let verified=false;
  try{verified=getTextValue(await param.getStartValue()).value===c.value}catch(e){}
  if(!verified)verified=getTextValue(await param.getValueAtTime(p.TickTime.createWithSeconds(0))).value===c.value;
  if(!verified)fail('Edit did not persist');
 }
}
let phase='';
async function timeline(seq){
 const v=await seq.getVideoTrack(0);
 return await v.getTrackItems(p.Constants.TrackItemType.CLIP,false);
}
async function render(folder,d){
 phase='request';
 const req=JSON.parse(await (await d.getEntry('request.json')).read());
 const source=await d.getEntry('title.mogrt');
 let {proj,seq}=await session(folder);
 const editor=await p.SequenceEditor.getEditor(seq);
 if(Number((await seq.getEndTime()).seconds)>0)fail('Render sequence must be empty');
 phase='insert';status('Placing title');
 const clips=await editor.insertMogrtFromPath(source.nativePath,p.TickTime.createWithSeconds(0),0,0);
 phase='locate';
 ({proj,seq}=await session(folder));
 const items=await timeline(seq);
 if(items.length!==1)fail('Expected one Premiere graphic. Found '+items.length);
 let originalError='';
 try{
  phase='controls';status('Checking controls');
  await apply(proj,items[0],req.controls);phase='export';
  await session(folder);
  if(!(await folder.getEntries()).some(x=>x.name==='Alpha.epr')){
   if(!Number.isInteger(req.frames)||req.frames<1||req.frames>18000)fail('Invalid frame count');
   const dir=d.nativePath.replace(/\\/g,'/').replace(/\/+$/,'')+'/';
   let mode=-1;
   const total=Math.round(Number((await seq.getEndTime()).seconds)*30);
   if(total<1||Math.abs(total-req.frames)>2)fail('Duration mismatch '+total+' / '+req.frames);
   if(seq.isDoneAnalyzingForVideoEffects){
    for(let j=0;j<50&&!await seq.isDoneAnalyzingForVideoEffects();j++)await new Promise(resolve=>setTimeout(resolve,100));
   }
   await new Promise(resolve=>setTimeout(resolve,450));
   for(let step=0;step<req.frames+Math.min(4,req.frames);step++){
    const retry=step>=req.frames,i=step%req.frames;
    if(i%10===0){await session(folder);status('Rendering frame '+(i+1)+' of '+req.frames)}
    phase='PNG '+i;
    const base=(retry?'r':'f')+('00000'+i).slice(-5)+'.png';
    const formats=[[base,dir],[base,d.nativePath],[base,d.nativePath+'\\'],[dir+base,dir],[d.nativePath+'\\'+base,d.nativePath+'\\']];
    const errors=[];
    for(const j of mode<0?[1,0,2,3,4]:[mode]){
     try{
      const ok=await p.Exporter.exportSequenceFrame(seq,p.TickTime.createWithSeconds(Math.min(i,total-1)/30),formats[j][0],formats[j][1],1920,1080);
      if(!ok)fail('Refused');
      if(step===0){await d.getEntry(base);mode=j;await write(folder,'export-mode.txt',String(mode))}
      break;
     }catch(e){errors.push(String(e));if(mode>=0)throw e}
    }
    if(mode<0)fail(errors.join(', '));
   }
   return;
  }
  const preset=await folder.getEntry('Alpha.epr');
  const manager=await p.EncoderManager.getManager();
  status('Rendering with Premiere');
  const ok=await manager.exportSequence(seq,p.Constants.ExportType.IMMEDIATELY,d.nativePath+'\\output.mov',preset.nativePath,true);
  if(!ok)fail('Export refused');
  await d.getEntry('output.mov');
 }catch(e){originalError=phase+' '+String(e);throw e}
 finally{
  try{
   phase='cleanup';
   const current=await session(folder);
   const tail=await timeline(current.seq);
   if(tail.length!==1)fail('Unexpected timeline change');
   const ed=await p.SequenceEditor.getEditor(current.seq);
   current.proj.lockedAccess(()=>p.TrackItemSelection.createEmptySelection(sel=>{
    sel.addItem(tail[0],true);
    const action=ed.createRemoveItemsAction(sel,false,p.Constants.MediaType.ANY,false);
    current.proj.executeTransaction(a=>a.addAction(action),'Release FilmCraft title');
   }));
   if((await timeline(current.seq)).length)fail('Clip still present');
  }catch(e){throw Error(originalError+' cleanup '+e)}
  if(originalError)phase=originalError;
 }
}
// The producer removes completed jobs, including their frame files. A
// directory handle from the previous listing can therefore be stale.
async function pending(folder,d){
 const stillListed=async()=> (await folder.getEntries()).some(e=>e.isFolder&&e.name===d.name);
 try{
  const names=(await d.getEntries()).map(f=>f.name);
  if(names.includes('wake.txt')&&!names.includes('awake.txt')){
   try{await session(folder)}
   catch(e){status('Open the private FilmCraftRender project and select the FilmCraftRender sequence.');return false}
   if(folder!==root)return false;
   await write(d,'awake.txt',version);
   status('Premiere ready');
   return false;
  }
  if(!names.includes('request.json')||names.includes('started.txt')||folder!==root)return false;
  await write(d,'started.txt','accepted');
  return true;
 }catch(error){
  // A missing child in a live job or a broken grant is still an error.
  if(await stillListed())throw error;
  return false;
 }
}
let queueWarning=null;
async function tick(){
 if(!root||busy)return;
 busy=true;
 const folder=root;
 try{
  const jobs=await folder.getEntries();
  if(folder!==root)return;
  for(const d of jobs){
   if(!d.isFolder||!/^job-[a-z0-9_]+$/.test(d.name))continue;
   if(!await pending(folder,d))continue;
   queueWarning=null;
   try{
    await render(folder,d);
    await write(d,'done.txt','exported');
    status('Ready for next title');
   }catch(e){
    const msg=phase+' '+String(e).slice(0,260);
    status(msg);
    await write(folder,'last-error.txt',msg);
    await write(d,'failed.txt',msg);
   }
   break;
  }
  if(queueWarning){
   if(document.getElementById('status').textContent===queueWarning.message)status(queueWarning.previous);
   queueWarning=null;
  }
 }catch(e){
  if(folder===root){
   const previous=queueWarning?queueWarning.previous:document.getElementById('status').textContent;
   const message='Cannot access the render queue. Check Wave12 or use Connect folder. '+String(e).slice(0,180);
   queueWarning={previous,message};
   status(message);
  }
 }finally{
  busy=false;
  if(!root)status('Paused. Use Connect folder to resume.');
 }
}
const folderKey='filmcraft.renderFolder';
let epoch=0;
async function restore(){
 const generation=epoch;
 try{
  const token=localStorage.getItem(folderKey);
  if(!token)return;
  const f=await fs.getEntryForPersistentToken(token);
  if(epoch!==generation||!f||!f.isFolder)return;
  await f.getEntry('FilmCraftRender.prproj');
  if(epoch!==generation)return;
  root=f;
  status('Reconnected. Waiting for FilmCraft.');
 }catch(e){status('Folder unavailable. Reconnect to renew access.')}
}
document.getElementById('connect').onclick=async()=>{
 try{
  if(busy)return;
  const f=await fs.getFolder();
  if(!f)return;
  await session(f);
  ++epoch;
  const token=await fs.createPersistentToken(f);
  localStorage.setItem(folderKey,token);
  await write(f,'connected.txt',version);
  queueWarning=null;
  root=f;status('Connected. Waiting for FilmCraft.');
 }catch(e){status(String(e))}
};
document.getElementById('stop').onclick=()=>{
 ++epoch;root=null;queueWarning=null;
 status(busy?'Pausing after the current job.':'Paused. Use Connect folder to resume.');
};
restore();
setInterval(tick,500);
