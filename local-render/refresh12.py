from pathlib import Path
import json,subprocess,sys
app=Path(__file__).resolve().parent
w=app/'Wave12'
names=json.loads((w/'FirstBatch.json').read_text())
refresh=w/'Refresh'
refresh.mkdir(exist_ok=True)
for n in names:
    item=json.loads((w/'All'/n/'result.json').read_text())
    assert item['stopped']
    digest=Path(item['defaultMovie']).stem
    assert len(digest)==64 and digest.isalnum()
    preview=app/'Preview'/(digest+'.mov')
    if preview.is_file():preview.rename(refresh/(digest+'-early-preview.mov'))
    (refresh/digest).touch()
for f in (w/'All').glob('*/result.json'):
    entry=json.loads(f.read_text())
    if (not entry.get('changed') or entry.get('fields',0)>1) and entry['name'] not in names:names.append(entry['name'])
flag=app/'premiere.ready'
with flag.open('x') as f:f.write('Wave12 refresh')
try:
    raise SystemExit(subprocess.call([sys.executable,'-u',app/'all12.py','Retest','FilmCraft12.exe',*names]))
finally:
    if flag.read_text()=='Wave12 refresh':flag.unlink()
