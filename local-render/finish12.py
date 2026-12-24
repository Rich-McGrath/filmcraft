from pathlib import Path
import json,subprocess,sys
app=Path(__file__).resolve().parent
w=app/'Wave12'
names=json.loads((w/'FirstBatch.json').read_text())
refresh=w/'Refresh'
refresh.mkdir(exist_ok=True)
pending=[]
for n in names:
    item=json.loads((w/'All'/n/'result.json').read_text())
    assert item['stopped']
    digest=Path(item['defaultMovie']).stem
    assert len(digest)==64 and digest.isalnum()
    if (refresh/digest).is_file():
        preview=app/'Preview'/(digest+'.mov')
        if preview.is_file():preview.rename(refresh/(digest+'-second-preview.mov'))
        pending.append(n)
names=pending
if not names:raise SystemExit(0)
flag=app/'premiere.ready'
with flag.open('x') as f:f.write('Wave12 refresh')
try:
    raise SystemExit(subprocess.call([sys.executable,'-u',app/'all12.py','Retest','FilmCraft12.exe',*names]))
finally:
    if flag.read_text()=='Wave12 refresh':flag.unlink()
