import json,socket,secrets,os,subprocess as sp,time,tempfile,shutil
from pathlib import Path
app=Path(__file__).resolve().parent
import sys
import csv
root=app/'Wave12'/'Reopen'
root.mkdir(exist_ok=True)
binary='FilmCraft12.exe'
with socket.socket() as sock:
    sock.bind(('127.0.0.1',0))
    addr=sock.getsockname()
token=secrets.token_hex(32)
with (root/'app.log').open('wb') as log:
    proc=sp.Popen([app/binary,'--control',str(addr[1]),'--data-dir',root/'Profile','--no-recover'],env=dict(os.environ,FILMCRAFT_CONTROL_TOKEN=token),stdout=log,stderr=log)
    try:
        for _ in range(100):
            assert proc.poll() is None
            try:s=socket.create_connection(addr,timeout=2);break
            except OSError:time.sleep(.12)
        s.settimeout(100)
        f=s.makefile('rb')
        def call(method,**params):
            s.sendall((json.dumps(dict(id=1,method=method,params=params))+'\n').encode())
            r=json.loads(f.readline())
            assert r['ok'],(method,r.get('error'))
            return r['result']
        call('auth',token=token)
        time.sleep(.85)
        def exe(command,**params):return call('engine.execute',command=command,params=params)
        result={}
        try:
            for td in sorted((app/'Wave12'/'All').glob('*/result.json')):
                name=td.parent.name
                for sub in ('Retest','All'):
                    directory=app/'Wave12'/sub/name
                    path=directory/'result.json'
                    if path.exists() and json.loads(path.read_text()).get('changed'):break
                info=json.loads(path.read_text())
                try:
                    exe('file.open',path=str(directory/'Verification.fcproj'),force=True)
                    it=exe('sequence.inspect')['video'][0]['items'][0]
                    fields=exe('graphics.template.controls',clip=it['clip'])['controls']
                    file=Path(next(v['value'] for v in exe('metadata.get',item=it['item'])['fields'] if v['id']=='File Path'))
                    expected=['Victory']+['Studio '+str(i+1) for i in range(1,len(fields))]
                    checked=bool(fields) and [v['value'] for v in fields]==expected
                    result[name]=dict(values=checked,movie=file.name==info['movie'] and file.is_file(),count=len(fields),duration=it['durationFrames']==info['frames'])
                except Exception as ex:result[name]=dict(error=str(ex)[:150])
                (root/'results.json').write_text(json.dumps(result,indent=2))
            print('Reopened',len(result),'issues',[n for n,r in result.items() if 'error' in r or not all(r.values())])
        finally:
            call('app.quit')
            proc.wait(timeout=15)
    finally:
        if proc.poll() is None:proc.terminate()
