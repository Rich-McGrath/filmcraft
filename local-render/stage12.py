import json,socket,secrets,os,subprocess as sp,time,tempfile,shutil
from pathlib import Path
app=Path(__file__).resolve().parent
import sys
import csv
mode,binary=sys.argv[1:3]
root=app/'Wave12'/mode
root.mkdir(exist_ok=True)
with (app/'Wave11/Inventory.csv').open(encoding='utf-8-sig') as file:
    items=[item for item in csv.DictReader(file) if '[AE]' not in item['DirectoryName'] and item['BaseName']!='MGT Title 01']
def record(**fields):
    state.update(fields)
    (test/'result.json').write_text(json.dumps(state,indent=2))
    print(fields,flush=True)
import atexit
flag=app/'premiere.ready'
with flag.open('x') as f:f.write('isolated staging test')
atexit.register(lambda:flag.unlink() if flag.read_text()=='isolated staging test' else None)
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
        def evaluate():
            def exe(command,**params):return call('engine.execute',command=command,params=params)
            exe('file.newProject',name=test.name,force=True)
            exe('file.newSequence',width=1920,height=1080,fps=30,name=test.name)
            card=exe('graphics.template.install',path=str(source))
            record(installed=True,author=card['authorApp'],issues=card['issues'],canApply=card['canApply'])
            assert any(v['id']==card['id'] for v in exe('graphics.template.list',source='user'))
            record(library=True)
            if not card['canApply']:return
            live='PremiereRender' in card['issues']
            if not live: raise RuntimeError('Premiere worker unavailable. Text recovery excluded.')
            applied=exe('graphics.template.apply',template=card['id'],time=0,track=0)
            record(applied=applied.get('issues'),warnings=applied.get('warnings'))
            c=applied['clip']
            def placed():return exe('sequence.inspect')['video'][0]['items'][0]
            frames=placed()['durationFrames']
            def controls():return exe('graphics.template.controls',clip=c)['controls']
            def media():return Path(next((v['value'] for v in exe('metadata.get',item=placed()['item'])['fields'] if v['id']=='File Path'),None) or 'pending')
            initial_log=(app/'status.log').stat().st_size if (app/'status.log').exists() else 0
            before=media()
            initial=controls()
            record(placed=True,frames=frames,fields=len(initial))
            chosen=None
            for kind in ['text','color','checkbox','slider']:
                chosen=next((x for x in initial if x['kind']==kind),None)
                if chosen:break
            if chosen:
                x=chosen
                value={'text':'Victory','color':'#12da88','checkbox':not x['value']}.get(x['kind'])
                if x['kind']=='slider':value=(x.get('min') or 0) if x['value']!=(x.get('min') or 0) else (x.get('max') or 1)
                exe('graphics.template.set',clip=c,values={x['id']:value})
                assert next(z['value'] for z in controls() if z['id']==x['id'])==value
                record(edited=x['kind'])
            else:print('No supported field',flush=True)
            if not chosen:raise RuntimeError('No editable control')
            exe('file.saveAs',path=str(test/'Staged.fcproj'))
            record(saved=True,render='untested')
            exe('file.newProject',name='Idle',force=True)
        try:
            for item in sorted(items,key=lambda i:(i['BaseName']!='Basic Title',i['BaseName'])):
                test=root/item['BaseName']
                if len(sys.argv)>3 and test.name not in sys.argv[3:]:continue
                if len(sys.argv)==3 and (test/'result.json').exists():continue
                test.mkdir(exist_ok=True)
                state={}
                record(name=test.name,version=binary)
                source=Path(item['DirectoryName'])/(test.name+'.mogrt')
                try:
                    assert not source.stat().st_file_attributes & 0x1000
                    evaluate()
                except Exception as ex:
                    record(error=str(ex)[:300])

        finally:
            call('app.quit')
            proc.wait(timeout=15)
    finally:
        if proc.poll() is None:proc.terminate()