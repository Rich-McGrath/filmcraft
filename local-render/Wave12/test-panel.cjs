const vm=require("vm"),assert=require("assert"),fs=require("fs");
const code=fs.readFileSync(__dirname+"/Panel/main.js","utf8");
async function check(opts){
 const log=[],files={},dom={connect:{},stop:{},status:{}};
 let tick,value="Hello";
 const param={displayName:'Caption',getStartValue:()=>({value}),isTimeVarying:()=>false,createKeyframe:v=>v,createSetValueAction:v=>()=>{value=v}};
 const clip={getComponentChain:()=>({getComponentCount:()=>1,getComponentAtIndex:()=>({getParamCount:()=>opts.missing?0:1,getParam:()=>param})})};
 const editor={insertMogrtFromPath:()=>{log.push("insert");return [clip]},createRemoveItemsAction:()=>()=>log.push("cleanup")};
 const proj={path:"Q:/Wave12/FilmCraftRender.prproj",lockedAccess:f=>f(),getActiveSequence:()=>({getVideoTrack:()=>({getTrackItems:()=>log.includes("cleanup")?[]:[clip]}),name:"FilmCraftRender",getEndTime:()=>({seconds:opts.full?1:log.includes("insert")?2/30:0})}),executeTransaction:f=>f({addAction:a=>a()})};
 const p={Project:{getActiveProject:()=>proj},SequenceEditor:{getEditor:()=>editor},Constants:{TrackItemType:{CLIP:1},MediaType:{ANY:0},ExportType:{IMMEDIATELY:0}},TickTime:{createWithSeconds:x=>x},TrackItemSelection:{createEmptySelection:f=>f({addItem(){}})},Exporter:{exportSequenceFrame:(seq,t,n)=>{log.push(n);return true}},EncoderManager:{getManager:()=>({exportSequence:()=>{log.push("movie");return true}})}};
 const createFile=async name=>({write:v=>files[name]=v});
 const job={isFolder:true,name:"job-probe",nativePath:"Q:/Wave12/job-probe",getEntries:()=>[{name:"request.json"}],getEntry:n=>({read:()=>JSON.stringify({controls:[{initial:"Hello",value:"Changed",kind:"text",name:"Caption"}],frames:2})}),createFile};
 const folder={isFolder:true,nativePath:"Q:/Wave12",getEntries:()=>opts.mov?[job,{name:"Alpha.epr"}]:[job],createFile,getEntry:()=>({nativePath:"preset"})};
 const store=opts.restore?{"filmcraft.renderFolder":"saved"}:{};if(opts.restore)job.getEntries=()=>[{name:"wake.txt"}];vm.runInNewContext(code,{localStorage:{getItem:k=>store[k],setItem:(k,v)=>store[k]=v},require:n=>n==="premierepro"?p:{storage:{localFileSystem:{getFolder:()=>folder,createPersistentToken:()=> "saved",getEntryForPersistentToken:async k=>{assert.equal(k,"saved");return folder}}}},setTimeout:f=>f(),setInterval:f=>tick=f,document:{getElementById:id=>dom[id]}});
 if(opts.restore){await new Promise(resolve=>setImmediate(resolve));await tick();assert(files["awake.txt"]);assert(!files["started.txt"]);return}
 await dom.connect.onclick();assert.equal(store['filmcraft.renderFolder'],'saved');
 if(opts.retired){
  let present=true;
  const removed=()=>{present=false;throw Error('no such file or directory')};
  const stale={...job,name:'job-retired',getEntries:()=>opts.retired==='read'?removed():[{name:opts.retired==='wake'?'wake.txt':'request.json'}],createFile:removed};
  folder.getEntries=()=>present?[stale,job]:[job];
 }
 if(opts.transient){
  const previous=dom.status.textContent;
  const source=opts.transient==='root'?folder:job;
  const real=source.getEntries;
  source.getEntries=()=>{throw Error('no such file or directory')};
  await tick();
  assert.match(dom.status.textContent,/Connect folder/);
  assert(!files['started.txt']);
  source.getEntries=()=>[];
  await tick();
  assert.equal(dom.status.textContent,previous);
  source.getEntries=real;
 }
 if(opts.pause){
  job.getEntries=()=>{dom.stop.onclick();return [{name:'request.json'}]};
  await tick();
  assert.match(dom.status.textContent,/Paused/);
  assert(!files['started.txt']);return;
 }
 if(opts.liveError){
  job.getEntry=()=>{throw Error('no such file or directory')};
  await tick();
  assert.match(files['failed.txt'],/no such file/);
  assert.equal(dom.status.textContent,files['failed.txt']);
  assert(!files['done.txt']);return;
 }
 await tick();
 if(opts.missing||opts.full){assert(files['failed.txt']);assert(!files['done.txt']);assert.equal(log.length,opts.full?0:2)}
 else {assert(files['done.txt']);assert.equal(value,"Changed");assert.equal(log.length,opts.mov?3:6)}
 if(!opts.full)assert.equal(log.at(-1),"cleanup")
}
(async()=>{
 const cases=[{restore:true},{},{mov:true},{missing:true},{full:true},
  {retired:'read'},{retired:'wake'},{retired:'claim'},{transient:'root'},{transient:'job'},{pause:true},{liveError:true}];
 for(const opts of cases)await check(opts);
 console.log(cases.length+" simulated UXP checks passed");
})()
