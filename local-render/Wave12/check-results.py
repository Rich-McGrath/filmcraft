from pathlib import Path
import csv,json
from collections import Counter
d=Path(__file__).resolve().parent
db=json.loads((d/'FrameChecks.json').read_text())
rs={}
for folder in ['All','Retest']:
 for f in sorted((d/folder).glob('*/result.json')):
  try:r=json.loads(f.read_text())
  except ValueError:continue
  if r.get('stopped') or r.get('error'):rs[r['name']]=(folder,r)
out=[]
with (d/'Staging.csv').open(encoding='utf-8-sig') as f:
 for record in csv.DictReader(f):
  name=record['Name']
  folder,r=rs.get(name,('',{}))
  m=r.get('movie')
  x=db.get(m,{})
  if not folder:continue
  edit='Changed' if r.get('changed') else 'No writable text' if 'readable strings 0' in r.get('editFailed','') else 'Unverified'
  state='Complete' if r.get('stopped') and r['shown']==r['frames'] and r['dropped']==0 else 'Review'
  if not x or x.get('frames')!=r.get('frames') or x.get('alphaMax',0)==0 or x.get('fps')!='30/1':state='Review'
  path=d/folder/name/'Verification.fcproj'
  out.append([name,folder,r.get('fields'),r.get('installed'),r.get('library'),r.get('placed'),r.get('edited'),edit,r.get('playbackSource'),r.get('frames'),r.get('shown'),r.get('dropped'),state,x.get('width'),x.get('height'),x.get('fps'),x.get('format'),x.get('first'),x.get('last'),x.get('distinct'),str(path.relative_to(d)) if path.exists() else '',m,r.get('error',''),r.get('testedFields',1 if r.get('edited') else 0),r.get('defaultMovie','')])
with (d/'Results.csv').open('w',newline='',encoding='utf-8-sig') as f:
 w=csv.writer(f)
 w.writerow(['Title','Run','Fields','Installed','Library','Placed','One FilmCraft edit','Premiere edit','Playback source','Expected','Shown','Dropped','Playback','Width','Height','FPS','Pixel format','First visible (zero-based)','Last visible (zero-based)','Distinct reduced frames','Project','Movie in Movies','Errors','Fields tested','Default movie'])
 w.writerows(out)
print(len(out),Counter(x[12] for x in out),Counter(x[7] for x in out),Counter(x[1] for x in out),sum(x[10] or 0 for x in out),sum(x[11] or 0 for x in out))
print('Saved projects',sum(bool(x[20]) for x in out),'One sampled appearance', [x[0] for x in out if x[19]==1])
print('Tested',sum(x[23] for x in out),'of',sum(x[2] for x in out))
print('Issues',[(x[0],x[22]) for x in out if x[12]!='Complete'])
