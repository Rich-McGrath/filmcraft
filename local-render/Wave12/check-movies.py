import json,csv,subprocess as sp,hashlib
from pathlib import Path
root=Path(__file__).resolve().parent
movies=root.parent/'Movies'
dest=root/'FrameChecks.json'
db=json.loads(dest.read_text()) if dest.exists() else {}
for r in sorted((root/'All').glob('*/result.json'))+sorted((root/'Retest').glob('*/result.json')):
 try:entry=json.loads(r.read_text())
 except ValueError:continue
 src=entry.get('movie')
 if not src or not entry.get('stopped') or (src in db and (r.parents[1].name!='Retest' or db[src].get('retest'))):continue
 file=movies/src
 assert file.parent==movies and file.suffix=='.mov'
 v=json.loads(sp.check_output(['ffprobe','-v','error','-select_streams','v:0','-show_streams','-of','json',file],timeout=45))['streams'][0]
 unit=160*90*4
 data=sp.check_output(['ffmpeg','-v','error','-threads','3','-i',file,'-vf','scale=160:90,format=rgba','-f','rawvideo','-'],timeout=120)
 frames=[data[x:x+unit] for x in range(0,len(data),unit)]
 n=len(set(hashlib.sha256(f).digest() for f in frames))
 visible=[i for i,f in enumerate(frames) if any(f[3::4])]
 db[src]=dict(retest=r.parents[1].name=='Retest',first=min(visible,default=-1),last=max(visible,default=-1),width=v['width'],height=v['height'],frames=len(frames),fps=v['avg_frame_rate'],format=v['pix_fmt'],distinct=n,alphaMin=min(data[3::4]),alphaMax=max(data[3::4]))
 dest.write_text(json.dumps(db,indent=2))
print('Validated',len(db),'with frame variation',sum(d['distinct']>1 for d in db.values()))