from pathlib import Path
import subprocess,sys
app=Path(__file__).resolve().parent
connection=app/'Wave12/connected.txt'
if not connection.exists(): raise RuntimeError('No Premiere panel connection')
flag=app/'premiere.ready'
with flag.open('x') as f:f.write('Wave12 pilot')
try:
    raise SystemExit(subprocess.call([sys.executable,'-u',app/'all12.py','All','FilmCraft12.exe']))
finally:
    if flag.read_text()=='Wave12 pilot':flag.unlink()
